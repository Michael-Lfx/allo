//! Shared deterministic mock provider and timing harness for `flowy-agent`
//! router/worker integration tests (also reused by white-box `router_tests.rs`).

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    reason = "shared test module compiled across unit (#[cfg(test)]) and integration targets with differing lint fulfillment"
)]

pub mod deck;
pub mod office_fixture;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flowy_agent::{AgentHandle, LlmConfig};
use serde_json::{Value, json};

/// Match the three-slide S1/S2/S3 fixture so the first turn can be revised.
/// A failed verification would leave the worker blocked pending review.
pub fn verified_deck_args(path: &str, title: &str) -> Value {
    json!({ "path": path, "slides": 3, "anchors": [
        {"anchor": "S0-title", "value": title},
        {"anchor": "S0-body", "value": "S1"},
        {"anchor": "S1-title", "value": format!("{title} · 2")},
        {"anchor": "S1-body", "value": "S2"},
        {"anchor": "S2-title", "value": format!("{title} · 3")},
        {"anchor": "S2-body", "value": "S3"}
    ] })
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn next_stamp() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}-{seq}", std::process::id(), now_ms())
}

pub struct PromptGate {
    pub inner: Mutex<GateState>,
    cv: Condvar,
}

/// Floors `PromptGate` and `wait_until` wait deadlines on Windows and CI
/// runners where 4-vCPU `-O0` concurrent test scheduling can stall SQLite/FS
/// `fsync` beyond 5–8s, while keeping genuine deadlocks fail-closed at 20s.
pub fn effective_wait_timeout(timeout: Duration) -> Duration {
    flowy_core::test_wait_timeout(timeout)
}

/// A shell turn includes real PowerShell startup and the next
/// model turn. Shared Windows runners can take longer than a normal gate.
pub fn shell_turn_timeout(base: Duration) -> Duration {
    if cfg!(windows) {
        base.max(Duration::from_secs(90))
    } else {
        base
    }
}

/// Hard upper bound for `PromptGate::enter_and_wait` so a stalled test thread
/// on contended 4-vCPU `-O0` CI never silently releases parked mock workers
/// mid-setup, while `RouterMockServer::drop` still wakes waiters immediately
/// when a test exits or panics.
const MAX_GATE_HOLD_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub struct GateState {
    pub arrived: Vec<String>,
    pub released: HashSet<String>,
    pub release_all: bool,
    pub timed_out_keys: Vec<String>,
}

impl PromptGate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(GateState::default()),
            cv: Condvar::new(),
        })
    }

    pub fn enter_and_wait(&self, key: &str) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.arrived.push(key.to_owned());
        self.cv.notify_all();
        let deadline = Instant::now() + MAX_GATE_HOLD_TIMEOUT;
        while !guard.release_all && !guard.released.contains(key) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                guard.timed_out_keys.push(key.to_owned());
                eprintln!(
                    "[PromptGate] enter_and_wait hit {MAX_GATE_HOLD_TIMEOUT:?} safety bound for key `{key}` without explicit release"
                );
                break;
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        drop(guard);
    }

    pub fn record_arrival(&self, key: &str) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .arrived
            .push(key.to_owned());
        self.cv.notify_all();
    }

    pub fn wait_for_key(&self, key: &str, timeout: Duration) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = Instant::now() + effective_wait_timeout(timeout);
        while !guard.arrived.iter().any(|k| k == key) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let arrived = guard.arrived.clone();
                drop(guard);
                panic!(
                    "timed out waiting for gate key `{key}`; saw {arrived:?}"
                );
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        drop(guard);
    }

    pub fn wait_for_arrivals(&self, expected: usize, timeout: Duration) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = Instant::now() + effective_wait_timeout(timeout);
        while guard.arrived.len() < expected {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let arrived = guard.arrived.clone();
                drop(guard);
                panic!(
                    "timed out waiting for {expected} prompt arrivals; saw {arrived:?}"
                );
            }
            let (next, _) = self
                .cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        drop(guard);
    }

    pub fn arrived_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .arrived
            .len()
    }

    pub fn release(&self, key: &str) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .released
            .insert(key.to_owned());
        self.cv.notify_all();
    }

    pub fn release_all(&self) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release_all = true;
        self.cv.notify_all();
    }
}

#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub tool_names: Vec<String>,
    pub system_prompt: String,
    pub dynamic_context_tail: Option<String>,
    pub last_user: String,
    pub last_user_image_urls: Vec<String>,
    pub last_tool_result: Option<String>,
}

impl RecordedRequest {
    pub fn turn_output_dir(&self) -> Option<&str> {
        let source = self
            .dynamic_context_tail
            .as_deref()
            .filter(|t| t.contains("current turn output directory: "))
            .unwrap_or(self.system_prompt.as_str());
        source
            .split("current turn output directory: ")
            .nth(1)
            .and_then(|s| s.lines().next())
            .and_then(|s| s.split(". Use write_file").next())
            .map(|s| s.trim().trim_end_matches('.'))
            .filter(|s| !s.is_empty())
    }
}

fn is_dynamic_context_tail_message(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("[ChildWorksReadOnlySnapshot]")
        || trimmed.starts_with("[ActiveTurnSubmissionContext]")
        || trimmed.starts_with("[WorkEventBatchAnnouncement]")
        || trimmed.starts_with("[TurnOutputWorkspace]")
        || trimmed.starts_with("[ProviderCapabilities]")
        || trimmed.starts_with("[ConfirmedSingleFileTarget]")
        || trimmed.starts_with("[DependencyContext]")
        || trimmed.starts_with("[DeferredToolsAvailable]")
        || trimmed.starts_with("[FoldedHistoryBoundary:")
}

pub enum MockReply {
    MeteredToolCalls(Vec<(String, String, Value)>, u64, u64),
    Text(String),
    ToolCalls(Vec<(String, String, Value)>),
    TextThenToolCalls(String, Vec<(String, String, Value)>),
    GatedTextThenToolCalls {
        preamble: String,
        gate_key: String,
        rest_text: String,
        calls: Vec<(String, String, Value)>,
    },
    Error(String),
    HttpStatus(u16, String),
}

pub type HandlerFn =
    Arc<dyn Fn(&RecordedRequest, &PromptGate) -> MockReply + Send + Sync>;

pub struct RouterMockServer {
    pub address: SocketAddr,
    stopped: Arc<AtomicBool>,
    gate: Arc<PromptGate>,
    pub recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    pub title_prompts: Arc<Mutex<Vec<String>>>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl RouterMockServer {
    pub fn start(gate: Arc<PromptGate>, handler: HandlerFn) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let title_prompts = Arc::new(Mutex::new(Vec::new()));

        let stopped_c = Arc::clone(&stopped);
        let gate_c = Arc::clone(&gate);
        let recorded_c = Arc::clone(&recorded);
        let title_c = Arc::clone(&title_prompts);
        let accept_thread = thread::spawn(move || {
            while !stopped_c.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        if stopped_c.load(Ordering::SeqCst) {
                            break;
                        }
                        let _ = socket.set_nonblocking(false);
                        let gate_w = Arc::clone(&gate_c);
                        let rec_w = Arc::clone(&recorded_c);
                        let title_w = Arc::clone(&title_c);
                        let handler_w = Arc::clone(&handler);
                        thread::spawn(move || {
                            let Some(req) = read_http_json(&mut socket) else {
                                return;
                            };
                            let mut tool_names: Vec<String> =
                                req["tools"].as_array().map_or_default(|arr| {
                                    arr.iter()
                                        .filter_map(|t| {
                                            t["function"]["name"]
                                                .as_str()
                                                .map(str::to_owned)
                                        })
                                        .collect()
                                });
                            tool_names.sort();
                            if tool_names.is_empty() {
                                if let Some(user_prompt) =
                                    req["messages"].as_array().and_then(|arr| {
                                        arr.iter().rev().find_map(|m| {
                                            (m["role"].as_str() == Some("user"))
                                                .then(|| m["content"].as_str())
                                                .flatten()
                                                .map(str::to_owned)
                                        })
                                    })
                                {
                                    title_w
                                        .lock()
                                        .unwrap_or_else(
                                            std::sync::PoisonError::into_inner,
                                        )
                                        .push(user_prompt);
                                }
                                let _ = write_sse_text(
                                    &mut socket,
                                    "Sidecar title",
                                );
                                return;
                            }
                            let messages = req["messages"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default();
                            let system_prompt = messages
                                .iter()
                                .find_map(|m| {
                                    (m["role"].as_str() == Some("system"))
                                        .then(|| m["content"].as_str())
                                        .flatten()
                                        .map(str::to_owned)
                                })
                                .unwrap_or_default();
                            let dynamic_context_tail =
                                messages.iter().rev().find_map(|m| {
                                    (m["role"].as_str() == Some("user"))
                                        .then(|| m["content"].as_str())
                                        .flatten()
                                        .filter(|text| {
                                            is_dynamic_context_tail_message(
                                                text,
                                            )
                                        })
                                        .map(str::to_owned)
                                });
                            let (last_user, last_user_image_urls) = messages
                                .iter()
                                .rev()
                                .find_map(|m| {
                                    if m["role"].as_str() != Some("user") {
                                        return None;
                                    }
                                    let (text, image_urls) =
                                        if let Some(s) = m["content"].as_str() {
                                            (s.to_owned(), Vec::new())
                                        } else {
                                            let arr =
                                                m["content"].as_array()?;
                                            let mut texts = Vec::new();
                                            let mut urls = Vec::new();
                                            for part in arr {
                                                match part["type"].as_str() {
                                                    Some("text") => {
                                                        if let Some(t) =
                                                            part["text"].as_str()
                                                        {
                                                            texts.push(t);
                                                        }
                                                    }
                                                    Some("image_url") => {
                                                        if let Some(u) =
                                                            part["image_url"]
                                                                ["url"]
                                                                .as_str()
                                                        {
                                                            urls.push(
                                                                u.to_owned(),
                                                            );
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                            (texts.join("\n"), urls)
                                        };
                                    // Core steering and trailing dynamic context
                                    // blocks are provider-facing control inputs;
                                    // keep router-test routing keyed to the user turn.
                                    if text.starts_with(
                                        "Turn 20 reached. Stop broad discovery.",
                                    ) || text.starts_with("Final turn: ")
                                        || is_dynamic_context_tail_message(
                                            &text,
                                        )
                                    {
                                        return None;
                                    }
                                    Some((text, image_urls))
                                })
                                .unwrap_or_default();
                            let last_tool_result = messages
                                .iter()
                                .rev()
                                .find(|m| {
                                    !(m["role"].as_str() == Some("user")
                                        && m["content"].as_str().is_some_and(
                                            is_dynamic_context_tail_message,
                                        ))
                                })
                                .filter(|m| m["role"].as_str() == Some("tool"))
                                .and_then(|m| m["content"].as_str())
                                .map(str::to_owned);
                            let info = RecordedRequest {
                                tool_names,
                                system_prompt,
                                dynamic_context_tail,
                                last_user,
                                last_user_image_urls,
                                last_tool_result,
                            };
                            rec_w.lock().unwrap().push(info.clone());
                            let reply = handler_w(&info, &gate_w);
                            match reply {
                                MockReply::Text(text) => {
                                    let _ = write_sse_text(&mut socket, &text);
                                }
                                MockReply::MeteredToolCalls(
                                    calls,
                                    input,
                                    output,
                                ) => {
                                    let _ = write_sse_tool_calls(
                                        &mut socket,
                                        &calls,
                                        Some((input, output)),
                                    );
                                }
                                MockReply::ToolCalls(calls) => {
                                    let _ = write_sse_tool_calls(
                                        &mut socket,
                                        &calls,
                                        None,
                                    );
                                }
                                MockReply::TextThenToolCalls(text, calls) => {
                                    let _ = write_sse_text_then_tool_calls(
                                        &mut socket,
                                        &text,
                                        &calls,
                                    );
                                }
                                MockReply::GatedTextThenToolCalls {
                                    preamble,
                                    gate_key,
                                    rest_text,
                                    calls,
                                } => {
                                    let _ =
                                        write_sse_gated_text_then_tool_calls(
                                            &mut socket,
                                            &preamble,
                                            &gate_w,
                                            &gate_key,
                                            &rest_text,
                                            &calls,
                                        );
                                }
                                MockReply::Error(msg) => {
                                    let _ = write_http_error(&mut socket, &msg);
                                }
                                MockReply::HttpStatus(status, msg) => {
                                    let _ = write_http_status_error(
                                        &mut socket,
                                        status,
                                        &msg,
                                    );
                                }
                            }
                        });
                    }
                    Err(err)
                        if err.kind() == std::io::ErrorKind::WouldBlock =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            address,
            stopped,
            gate,
            recorded,
            title_prompts,
            accept_thread: Some(accept_thread),
        }
    }

    pub fn title_prompts(&self) -> Vec<String> {
        self.title_prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn config(&self) -> LlmConfig {
        LlmConfig {
            api_key: Some("router-kernel-test-token".into()),
            provider: "openai".into(),
            model: "router-test-model".into(),
            base_url: format!("http://{}/v1", self.address),
            ..LlmConfig::default()
        }
    }

    pub fn recorded(&self) -> Vec<RecordedRequest> {
        self.recorded.lock().unwrap().clone()
    }
}

impl Drop for RouterMockServer {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.gate.release_all();
        let _ = TcpStream::connect(self.address);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
        if !std::thread::panicking() {
            let timed_out = self
                .gate
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .timed_out_keys
                .clone();
            assert!(
                timed_out.is_empty(),
                "PromptGate::enter_and_wait timed out unexpectedly without explicit release: {timed_out:?}"
            );
        }
    }
}

fn read_http_json(socket: &mut TcpStream) -> Option<Value> {
    socket
        .set_read_timeout(Some(effective_wait_timeout(Duration::from_secs(5))))
        .ok()?;
    let mut bytes = Vec::new();
    let header_end = loop {
        if let Some(idx) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break idx + 4;
        }
        let mut buf = [0_u8; 4096];
        let n = socket.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
    };
    let headers = std::str::from_utf8(&bytes[..header_end]).ok()?;
    let content_len = headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())
            .flatten()
    })?;
    while bytes.len() < header_end + content_len {
        let mut buf = [0_u8; 4096];
        let n = socket.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    serde_json::from_slice(&bytes[header_end..header_end + content_len]).ok()
}

fn write_sse_text(socket: &mut TcpStream, text: &str) -> std::io::Result<()> {
    let chunk = json!({
        "id": "r-chunk",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "r-chunk",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
    )?;
    socket.flush()
}

fn write_sse_tool_calls(
    socket: &mut TcpStream,
    calls: &[(String, String, Value)],
    usage: Option<(u64, u64)>,
) -> std::io::Result<()> {
    let tool_deltas: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(idx, (id, name, args))| {
            json!({
                "index": idx,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(args).unwrap()
                }
            })
        })
        .collect();
    let chunk = json!({
        "id": "r-tool-chunk",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": tool_deltas
            },
            "finish_reason": null
        }]
    });
    let mut finish = json!({
        "id": "r-tool-chunk",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    if let Some((input, output)) = usage {
        finish["usage"] = json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":input+output});
    }
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
    )?;
    socket.flush()
}

fn write_sse_text_then_tool_calls(
    socket: &mut TcpStream,
    text: &str,
    calls: &[(String, String, Value)],
) -> std::io::Result<()> {
    let text_chunk = json!({
        "id": "r-mix-1",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": null
        }]
    });
    let tool_deltas: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(idx, (id, name, args))| {
            json!({
                "index": idx,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(args).unwrap()
                }
            })
        })
        .collect();
    let tool_chunk = json!({
        "id": "r-mix-2",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": { "tool_calls": tool_deltas },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "r-mix-3",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {text_chunk}\n\ndata: {tool_chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
    )?;
    socket.flush()
}

fn write_sse_gated_text_then_tool_calls(
    socket: &mut TcpStream,
    preamble: &str,
    gate: &PromptGate,
    gate_key: &str,
    rest_text: &str,
    calls: &[(String, String, Value)],
) -> std::io::Result<()> {
    let pre_chunk = json!({
        "id": "r-gate-1",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": preamble },
            "finish_reason": null
        }]
    });
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {pre_chunk}\n\n"
    )?;
    socket.flush()?;
    gate.enter_and_wait(gate_key);

    let rest_chunk = json!({
        "id": "r-gate-2",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": { "content": rest_text },
            "finish_reason": null
        }]
    });
    let tool_deltas: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(idx, (id, name, args))| {
            json!({
                "index": idx,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": serde_json::to_string(args).unwrap()
                }
            })
        })
        .collect();
    let tool_chunk = json!({
        "id": "r-gate-3",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": { "tool_calls": tool_deltas },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "r-gate-4",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "router-test-model",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    write!(
        socket,
        "data: {rest_chunk}\n\ndata: {tool_chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
    )?;
    socket.flush()
}

fn write_http_error(
    socket: &mut TcpStream,
    message: &str,
) -> std::io::Result<()> {
    write_http_status_error(socket, 500, message)
}

fn write_http_status_error(
    socket: &mut TcpStream,
    status: u16,
    message: &str,
) -> std::io::Result<()> {
    let reason = match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let body =
        json!({ "error": { "message": message, "type": "server_error" } })
            .to_string();
    write!(
        socket,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    socket.flush()
}

pub fn wait_until(
    timeout: Duration,
    mut cond: impl FnMut() -> bool,
    msg: &str,
) {
    let effective = effective_wait_timeout(timeout);
    let deadline = Instant::now() + effective;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for: {msg} (after {effective:?})");
}

pub fn wait_idle(handle: &AgentHandle, sid: &str, msg: &str) {
    wait_until(
        Duration::from_secs(20),
        || !handle.session_status(sid).is_busy(),
        msg,
    );
}

pub struct ScratchDir(pub PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = std::path::Path;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn temp_dir(tag: &str) -> ScratchDir {
    let root = std::env::temp_dir()
        .join(format!("flowy-router-{tag}-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    ScratchDir(root)
}

pub fn is_router_req(req: &RecordedRequest) -> bool {
    req.tool_names.iter().any(|t| t == "query_work_status")
}
