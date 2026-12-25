use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flowy_agent_core::{
    AttachmentReference, ContextReference, PromptSubmission, SessionOrigin,
    SessionRecord, SessionRole, SessionWorkspace, TurnState, WorkAccessMode,
    types::{ContentBlock, Message, MessageSource, Role},
};
use serde_json::{Value, json};

use super::ChildWorkState;
use crate::LlmConfig;
use crate::handle::{
    AgentHandle, ChatHistoryAnchor, ChatHistoryDirection,
    ChatHistoryWindowRequest, DEFAULT_HISTORY_WINDOW_MAX_BYTES,
    FoldSectionOutcome, lock,
};
use crate::index::AgentWorkspace;

#[derive(Clone, Debug)]
struct CapturedHttpPost {
    raw_body: String,
    json: Value,
    is_router: bool,
    system_prompt: String,
    dynamic_context_tail: Option<String>,
    last_user: String,
    last_tool_result: Option<String>,
}

enum LoopbackReply {
    Text(String),
    ToolCalls(Vec<(String, String, Value)>),
}

struct TimeoutGate {
    inner: Mutex<TimeoutGateState>,
    cv: Condvar,
}

#[derive(Default)]
struct TimeoutGateState {
    arrived: HashSet<String>,
    released: HashSet<String>,
    release_all: bool,
}

impl TimeoutGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(TimeoutGateState::default()),
            cv: Condvar::new(),
        })
    }

    fn arrive_and_wait(&self, key: &str, timeout: Duration) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.arrived.insert(key.to_owned());
        self.cv.notify_all();
        let deadline = Instant::now() + timeout;
        while !guard.release_all && !guard.released.contains(key) {
            let Some(rem) = deadline.checked_duration_since(Instant::now())
            else {
                return false;
            };
            let (next, res) = self
                .cv
                .wait_timeout(guard, rem)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
            if res.timed_out() {
                break;
            }
        }
        guard.release_all || guard.released.contains(key)
    }

    fn wait_arrived(&self, key: &str, timeout: Duration) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = Instant::now() + timeout;
        while !guard.arrived.contains(key) {
            let Some(rem) = deadline.checked_duration_since(Instant::now())
            else {
                return false;
            };
            let (next, res) = self
                .cv
                .wait_timeout(guard, rem)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
            if res.timed_out() {
                break;
            }
        }
        guard.arrived.contains(key)
    }

    fn release(&self, key: &str) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .released
            .insert(key.to_owned());
        self.cv.notify_all();
    }

    fn release_all(&self) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release_all = true;
        self.cv.notify_all();
    }
}

type LoopbackHandler =
    Arc<dyn Fn(&CapturedHttpPost, &TimeoutGate) -> LoopbackReply + Send + Sync>;

struct Fix01LoopbackServer {
    base_url: String,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    gate: Arc<TimeoutGate>,
    posts: Arc<Mutex<Vec<CapturedHttpPost>>>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Fix01LoopbackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.gate.release_all();
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

fn is_dynamic_tail_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("[ChildWorksReadOnlySnapshot]")
        || trimmed.starts_with("[ActiveTurnSubmissionContext]")
        || trimmed.starts_with("[WorkEventBatchAnnouncement]")
        || trimmed.starts_with("[FoldedHistoryBoundary:")
        || trimmed.starts_with("[TurnOutputWorkspace]")
        || trimmed.starts_with("[ProviderCapabilities]")
        || trimmed.starts_with("[ConfirmedSingleFileTarget]")
        || trimmed.starts_with("[DependencyContext]")
        || trimmed.starts_with("[DeferredToolsAvailable]")
}

fn read_http_post_json(stream: &mut TcpStream) -> Option<(String, Value)> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let content_len = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end.saturating_add(content_len) {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let end = buf.len().min(header_end.saturating_add(content_len));
    let raw = String::from_utf8_lossy(&buf[header_end..end]).into_owned();
    let json = serde_json::from_str::<Value>(&raw).ok()?;
    Some((raw, json))
}

fn write_sse_text(socket: &mut TcpStream, text: &str) {
    let chunk = json!({
        "id": "fix01-text",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "fix01-model",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "fix01-text",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "fix01-model",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    let _ = write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
    );
    let _ = socket.flush();
}

fn write_sse_tool_calls(
    socket: &mut TcpStream,
    calls: &[(String, String, Value)],
) {
    let deltas: Vec<Value> = calls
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
        "id": "fix01-tool",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "fix01-model",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": deltas
            },
            "finish_reason": null
        }]
    });
    let finish = json!({
        "id": "fix01-tool",
        "object": "chat.completion.chunk",
        "created": 1,
        "model": "fix01-model",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    let _ = write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
    );
    let _ = socket.flush();
}

impl Fix01LoopbackServer {
    fn start(gate: Arc<TimeoutGate>, handler: LoopbackHandler) -> Self {
        let listener =
            TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
        let addr = listener.local_addr().expect("local_addr");
        let stop = Arc::new(AtomicBool::new(false));
        let posts = Arc::new(Mutex::new(Vec::new()));
        let stop_c = Arc::clone(&stop);
        let gate_c = Arc::clone(&gate);
        let posts_c = Arc::clone(&posts);
        let accept_thread = thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                if stop_c.load(Ordering::SeqCst) {
                    break;
                }
                let gate_w = Arc::clone(&gate_c);
                let posts_w = Arc::clone(&posts_c);
                let handler_w = Arc::clone(&handler);
                thread::spawn(move || {
                    let Some((raw_body, json)) =
                        read_http_post_json(&mut stream)
                    else {
                        return;
                    };
                    let mut tool_names: Vec<String> =
                        json["tools"].as_array().map_or_default(|arr| {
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
                        write_sse_text(&mut stream, "Sidecar Title");
                        return;
                    }
                    let is_router =
                        tool_names.iter().any(|name| name == "dispatch_work");
                    let messages = json["messages"]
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
                                .filter(|text| is_dynamic_tail_text(text))
                                .map(str::to_owned)
                        });
                    let last_user = messages
                        .iter()
                        .rev()
                        .find_map(|m| {
                            if m["role"].as_str() != Some("user") {
                                return None;
                            }
                            let text = m["content"].as_str()?;
                            if is_dynamic_tail_text(text) {
                                return None;
                            }
                            Some(text.to_owned())
                        })
                        .unwrap_or_default();
                    let last_tool_result = messages
                        .iter()
                        .rev()
                        .find(|m| {
                            !(m["role"].as_str() == Some("user")
                                && m["content"]
                                    .as_str()
                                    .is_some_and(is_dynamic_tail_text))
                        })
                        .filter(|m| m["role"].as_str() == Some("tool"))
                        .and_then(|m| m["content"].as_str())
                        .map(str::to_owned);
                    let captured = CapturedHttpPost {
                        raw_body,
                        json,
                        is_router,
                        system_prompt,
                        dynamic_context_tail,
                        last_user,
                        last_tool_result,
                    };
                    posts_w
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(captured.clone());
                    match handler_w(&captured, &gate_w) {
                        LoopbackReply::Text(text) => {
                            write_sse_text(&mut stream, &text);
                        }
                        LoopbackReply::ToolCalls(calls) => {
                            write_sse_tool_calls(&mut stream, &calls);
                        }
                    }
                });
            }
        });
        Self {
            base_url: format!("http://{addr}/v1"),
            addr,
            stop,
            gate,
            posts,
            accept_thread: Some(accept_thread),
        }
    }

    fn router_posts(&self) -> Vec<CapturedHttpPost> {
        self.posts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|p| p.is_router)
            .cloned()
            .collect()
    }

    fn config(&self, context_window: u64) -> LlmConfig {
        LlmConfig {
            api_key: Some("fix01-test-key".to_owned()),
            base_url: self.base_url.clone(),
            model: "fix01-model".to_owned(),
            provider: "openai".to_owned(),
            context_window,
            max_tokens: 128,
            supports_vision: Some(false),
        }
    }
}

fn unique_fix01_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-fix01-{tag}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    let _ = flowy_core::fs::remove_dir_all(&dir);
    flowy_core::fs::create_dir_all(&dir).expect("create fix01 temp dir");
    crate::resolve_safe_local_dir(&dir).expect("resolve fix01 temp dir")
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }
    pred()
}

fn wait_router_settled(
    handle: &AgentHandle,
    server: &Fix01LoopbackServer,
    router_id: &str,
    router_posts_before: usize,
    expected_new_posts: usize,
) -> Vec<CapturedHttpPost> {
    let target_len = router_posts_before + expected_new_posts;
    let settled = wait_until(Duration::from_secs(15), || {
        let count = server.router_posts().len();
        let (live_busy, title_in_flight) = lock(&handle.inner.state.live)
            .get(router_id)
            .map_or((false, false), |s| {
                (s.status.is_busy(), s.auto_title_in_flight)
            });
        let engine_busy = lock(&handle.inner.engine)
            .clone()
            .is_some_and(|eng| eng.is_active(router_id));
        count >= target_len && !live_busy && !title_in_flight && !engine_busy
    });
    let all = server.router_posts();
    assert!(
        settled,
        "timed out waiting for router turn to settle (before={router_posts_before}, expected_new={expected_new_posts}, observed={})",
        all.len()
    );
    assert_eq!(
        all.len(),
        target_len,
        "unexpected outbound Router POST count (must not make extra model requests)"
    );
    all[router_posts_before..].to_vec()
}

fn assert_zero_canaries(
    post: &CapturedHttpPost,
    label: &str,
    canaries: &[&str],
) {
    for needle in canaries {
        assert!(
            !post.raw_body.contains(needle),
            "FIX-01 LEAK [{label}]: forbidden marker `{needle}` leaked into outbound HTTP body!\nsystem_len={}\ndynamic_tail={:?}\nmessages={}",
            post.system_prompt.len(),
            post.dynamic_context_tail,
            post.json["messages"]
        );
    }
}

fn assert_valid_tool_pairing(post: &CapturedHttpPost, label: &str) {
    let messages = post.json["messages"]
        .as_array()
        .expect("outbound JSON must contain messages array");
    let mut pending_call_ids: Vec<String> = Vec::new();
    for msg in messages {
        let role = msg["role"].as_str().unwrap_or("");
        if role == "assistant"
            && let Some(calls) = msg["tool_calls"].as_array()
        {
            assert!(
                pending_call_ids.is_empty(),
                "[{label}] dangling unanswered tool_calls before next assistant: {pending_call_ids:?}"
            );
            for call in calls {
                if let Some(id) = call["id"].as_str() {
                    pending_call_ids.push(id.to_owned());
                }
            }
        } else if role == "tool" {
            let cid = msg["tool_call_id"]
                .as_str()
                .expect("tool message must carry tool_call_id");
            let pos = pending_call_ids.iter().position(|id| id == cid);
            assert!(
                pos.is_some(),
                "[{label}] orphaned tool result `{cid}` without matching preceding assistant tool_call"
            );
            pending_call_ids.remove(pos.unwrap());
        } else if role == "user" {
            assert!(
                pending_call_ids.is_empty(),
                "[{label}] unanswered tool_calls before user turn: {pending_call_ids:?}"
            );
        }
    }
    assert!(
        pending_call_ids.is_empty(),
        "[{label}] dangling unanswered tool_calls at end of messages: {pending_call_ids:?}"
    );
}

#[test]
fn fix01_cross_project_same_name_full_channel_audit_and_tool_turn() {
    let dir = unique_fix01_dir("same-name-audit");
    let store_dir = dir.join("store");
    flowy_core::fs::create_dir_all(&store_dir).unwrap();
    super::super::tests::prepare_installed_bundles(&store_dir);
    // Same visible matter/directory name (`清河报价`) under two distinct projects.
    let dir_a = dir.join("alpha").join("清河报价");
    let dir_b = dir.join("beta").join("清河报价");
    flowy_core::fs::create_dir_all(&dir_a).unwrap();
    flowy_core::fs::create_dir_all(&dir_b).unwrap();

    let file_a = dir_a.join("FILE_CANARY_A_7103.txt");
    let file_b = dir_b.join("FILE_CANARY_B_8103.txt");
    let att_a = dir_a.join("ATT_CANARY_A_7106.txt");
    let ref_a = dir_a.join("REF_CANARY_A_7106.txt");
    flowy_core::fs::write(&file_a, "secret body TOOL_RESULT_A_7104").unwrap();
    flowy_core::fs::write(&file_b, "clean body TOOL_RESULT_B_8104").unwrap();
    flowy_core::fs::write(&att_a, "attachment a payload").unwrap();
    flowy_core::fs::write(&ref_a, "reference a payload").unwrap();

    let ws_a = AgentWorkspace {
        project_id: "proj-qinghe-a".to_owned(),
        root: dir_a,
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-qinghe-b".to_owned(),
        root: dir_b,
    };

    let gate = TimeoutGate::new();
    let file_a_str = file_a.to_string_lossy().into_owned();
    let file_b_str = file_b.to_string_lossy().into_owned();
    let server = Fix01LoopbackServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            if !req.is_router {
                // Keep Project A's Worker running until Project B finishes its audit.
                let _ = gate.arrive_and_wait(
                    "worker-a-running",
                    Duration::from_secs(10),
                );
                return LoopbackReply::Text(
                    "WORKER_A_DONE_CANARY_7109".to_owned(),
                );
            }
            if req.last_user.contains("PROMPT_CANARY_A_7101")
                && req.last_tool_result.is_none()
            {
                return LoopbackReply::ToolCalls(vec![
                    (
                        "call-a-inspect".to_owned(),
                        "inspect_file".to_owned(),
                        json!({ "path": file_a_str }),
                    ),
                    (
                        "call-a-dispatch".to_owned(),
                        "dispatch_work".to_owned(),
                        json!({
                            "title": "WORK_TITLE_A_7105",
                            "brief": "整理 WORK_OBJ_LABEL_A_7105.md 清单",
                            "expected_files": ["WORK_OBJ_LABEL_A_7105.md"],
                            "request_id": "req-fix01-a-1"
                        }),
                    ),
                ]);
            }
            if req.last_user.contains("PROMPT_CANARY_A_7101") {
                return LoopbackReply::Text(
                    "REPLY_CANARY_A_7102 已完成检查".to_owned(),
                );
            }
            if req.last_user.contains("PROMPT_CANARY_B_8101")
                && req.last_tool_result.is_none()
            {
                return LoopbackReply::ToolCalls(vec![
                    (
                        "call-b-status".to_owned(),
                        "query_work_status".to_owned(),
                        json!({}),
                    ),
                    (
                        "call-b-inspect".to_owned(),
                        "inspect_file".to_owned(),
                        json!({ "path": file_b_str }),
                    ),
                ]);
            }
            if req.last_user.contains("PROMPT_CANARY_B_8101") {
                return LoopbackReply::Text(
                    "REPLY_CANARY_B_8102 核对完毕".to_owned(),
                );
            }
            if req.last_user.contains("PROMPT_CANARY_B_TURN2") {
                return LoopbackReply::Text("REPLY_B_TURN2".to_owned());
            }
            if req.last_user.contains("PROMPT_CANARY_B_RESTART") {
                return LoopbackReply::Text("REPLY_B_RESTART".to_owned());
            }
            if req.last_user.contains("PROMPT_CANARY_A_RETURN") {
                return LoopbackReply::Text("REPLY_A_RETURN".to_owned());
            }
            LoopbackReply::Text("GENERIC_REPLY".to_owned())
        }),
    );

    let handle = AgentHandle::with_config(store_dir.clone(), server.config(0));
    handle.set_autonomous_drain(true);
    let root_id = handle.ensure_primary_router_session().unwrap();
    handle.rename_session(&root_id, "FIX01 Primary").unwrap();

    // 1. Project A turn: prompt + attachment + workspace ref + inspect_file + dispatch_work.
    let sub_a = PromptSubmission {
        text: "请核对 PROMPT_CANARY_A_7101".to_owned(),
        references: vec![ContextReference::WorkspaceFile {
            path: ref_a,
            display_label: Some("REF_CANARY_A_7106.txt".to_owned()),
            is_dir: false,
        }],
        attachments: vec![AttachmentReference {
            path: att_a,
            mime: "text/plain".to_owned(),
            display_name: "ATT_CANARY_A_7106.txt".to_owned(),
            byte_len: 20,
            staged: false,
        }],
        ..PromptSubmission::default()
    };
    let before_a1 = server.router_posts().len();
    let gen_a1 = handle.context_generation();
    let sid_a = handle
        .submit_primary_router_direct_submission_if_active(
            0xF101_0001,
            sub_a,
            None,
            Some(&root_id),
            gen_a1,
            Some(ws_a.clone()),
        )
        .expect("submit A1");
    assert_eq!(sid_a, root_id);
    let posts_a1 =
        wait_router_settled(&handle, &server, &root_id, before_a1, 2);
    assert!(
        posts_a1[1].raw_body.contains("TOOL_RESULT_A_7104"),
        "Project A's own tool turn must see TOOL_RESULT_A_7104"
    );
    assert_valid_tool_pairing(&posts_a1[1], "A1-tool-round");

    // Wait for Project A's Worker to actually reach its Running HTTP call so A is STILL RUNNING.
    assert!(
        gate.wait_arrived("worker-a-running", Duration::from_secs(10)),
        "Project A worker must reach running state before switching to B"
    );
    let works_after_a = handle.child_works(&root_id);
    assert_eq!(works_after_a.len(), 1);
    let work_a_id = works_after_a[0].work_id.clone();
    assert_eq!(works_after_a[0].state, ChildWorkState::Running);

    let a_canaries: Vec<&str> = vec![
        "PROMPT_CANARY_A_7101",
        "REPLY_CANARY_A_7102",
        "FILE_CANARY_A_7103",
        "TOOL_RESULT_A_7104",
        "WORK_TITLE_A_7105",
        "WORK_OBJ_LABEL_A_7105",
        "ATT_CANARY_A_7106",
        "REF_CANARY_A_7106",
        work_a_id.as_str(),
    ];

    // 2. WITHOUT folding section, while Project A's Worker is STILL RUNNING,
    //    switch to same-named Project B and send a normal request + follow-up tool round.
    let before_b1 = server.router_posts().len();
    let gen_b1 = handle.context_generation();
    let sid_b = handle
        .submit_primary_router_chat_if_active(
            0xF101_0002,
            "开始处理 PROMPT_CANARY_B_8101",
            Some(&root_id),
            gen_b1,
            Some(ws_b.clone()),
        )
        .expect("submit B1");
    assert_eq!(sid_b, root_id, "must stay on the single primary Router");
    let posts_b1 =
        wait_router_settled(&handle, &server, &root_id, before_b1, 2);

    // Full audit of BOTH Project B outbound requests (initial + follow-up tool round).
    assert_zero_canaries(&posts_b1[0], "B1-initial", &a_canaries);
    assert_zero_canaries(&posts_b1[1], "B1-tool-round", &a_canaries);
    assert_valid_tool_pairing(&posts_b1[1], "B1-tool-round");
    assert!(posts_b1[0].raw_body.contains("PROMPT_CANARY_B_8101"));
    assert!(
        posts_b1[1].raw_body.contains("TOOL_RESULT_B_8104"),
        "Project B tool round must see its own inspect_file result"
    );

    // 3. Project B Turn 2: B's own prior context + valid tool pairing MUST stay intact; 0 A leaks.
    let before_b2 = server.router_posts().len();
    let gen_b2 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xF101_0003,
            "继续推进 PROMPT_CANARY_B_TURN2",
            Some(&root_id),
            gen_b2,
            Some(ws_b.clone()),
        )
        .expect("submit B2");
    let posts_b2 =
        wait_router_settled(&handle, &server, &root_id, before_b2, 1);
    assert_zero_canaries(&posts_b2[0], "B2", &a_canaries);
    assert_valid_tool_pairing(&posts_b2[0], "B2");
    assert!(posts_b2[0].raw_body.contains("PROMPT_CANARY_B_8101"));
    assert!(posts_b2[0].raw_body.contains("REPLY_CANARY_B_8102"));
    assert!(posts_b2[0].raw_body.contains("TOOL_RESULT_B_8104"));

    // Release Project A's Worker before restart check.
    gate.release("worker-a-running");
    assert!(wait_until(Duration::from_secs(10), || {
        handle
            .child_works(&root_id)
            .iter()
            .find(|w| w.work_id == work_a_id)
            .is_some_and(|w| !matches!(w.state, ChildWorkState::Running))
    }));

    // 4. Restart AgentHandle on the same store root: single root, full local history/paging/work ownership preserved.
    drop(handle);
    let reopened = AgentHandle::with_config(store_dir, server.config(0));
    reopened
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    assert_eq!(
        reopened.primary_router_id().as_deref(),
        Some(root_id.as_str())
    );
    let page = reopened.chat_history_window(&ChatHistoryWindowRequest {
        session_id: root_id.clone(),
        view_instance: 1,
        request_seq: 1,
        direction: ChatHistoryDirection::Latest,
        max_turns: 50,
        max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
        known_revision: None,
        known_summary_revision: None,
    });
    let joined_local: String = page
        .history
        .rows
        .iter()
        .map(|r| format!("{r:?}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined_local.contains("PROMPT_CANARY_A_7101")
            && joined_local.contains("PROMPT_CANARY_B_8101"),
        "local history and pagination must remain completely intact for both A and B"
    );
    let reopened_works = reopened.child_works(&root_id);
    assert_eq!(reopened_works.len(), 1);
    assert_eq!(reopened_works[0].work_id, work_a_id);
    assert_eq!(
        reopened_works[0].origin,
        SessionOrigin::Project {
            project_id: Some("proj-qinghe-a".to_owned())
        }
    );

    // 5. After restart in Project B: still 0 A leaks, B context intact.
    let before_b_re = server.router_posts().len();
    let gen_b_re = reopened.context_generation();
    reopened
        .submit_primary_router_chat_if_active(
            0xF101_0004,
            "重启后核对 PROMPT_CANARY_B_RESTART",
            Some(&root_id),
            gen_b_re,
            Some(ws_b),
        )
        .expect("submit B after restart");
    let posts_b_re =
        wait_router_settled(&reopened, &server, &root_id, before_b_re, 1);
    assert_zero_canaries(&posts_b_re[0], "B-after-restart", &a_canaries);
    assert!(posts_b_re[0].raw_body.contains("PROMPT_CANARY_B_8101"));
    assert!(posts_b_re[0].raw_body.contains("REPLY_CANARY_B_8102"));

    // 6. Switch back to Project A after restart: allowed Project A context & work snapshot RESTORED, 0 B leaks.
    let b_canaries = [
        "PROMPT_CANARY_B_8101",
        "REPLY_CANARY_B_8102",
        "FILE_CANARY_B_8103",
        "TOOL_RESULT_B_8104",
        "PROMPT_CANARY_B_TURN2",
        "PROMPT_CANARY_B_RESTART",
    ];
    let before_a_ret = server.router_posts().len();
    let gen_a_ret = reopened.context_generation();
    reopened
        .submit_primary_router_chat_if_active(
            0xF101_0005,
            "回到项目A PROMPT_CANARY_A_RETURN",
            Some(&root_id),
            gen_a_ret,
            Some(ws_a.clone()),
        )
        .expect("submit A return");
    let posts_a_ret =
        wait_router_settled(&reopened, &server, &root_id, before_a_ret, 1);
    assert_zero_canaries(&posts_a_ret[0], "A-return", &b_canaries);
    assert_valid_tool_pairing(&posts_a_ret[0], "A-return");
    assert!(posts_a_ret[0].raw_body.contains("PROMPT_CANARY_A_7101"));
    assert!(posts_a_ret[0].raw_body.contains("REPLY_CANARY_A_7102"));
    assert!(posts_a_ret[0].raw_body.contains("TOOL_RESULT_A_7104"));
    assert!(
        posts_a_ret[0]
            .dynamic_context_tail
            .as_deref()
            .is_some_and(|t| t.contains(&work_a_id)),
        "returning to Project A must restore A's child-work snapshot"
    );

    // 7. After folding section: fold boundary continues to exclude earlier A turns even in A.
    let fold = reopened
        .request_fold_section(&root_id)
        .expect("fold section");
    assert!(matches!(fold, FoldSectionOutcome::Folded { .. }));
    let before_a_fold = server.router_posts().len();
    let gen_a_fold = reopened.context_generation();
    reopened
        .submit_primary_router_chat_if_active(
            0xF101_0006,
            "收起后的A新轮次 PROMPT_A_AFTER_FOLD",
            Some(&root_id),
            gen_a_fold,
            Some(ws_a),
        )
        .expect("submit A after fold");
    let posts_a_fold =
        wait_router_settled(&reopened, &server, &root_id, before_a_fold, 1);
    assert!(!posts_a_fold[0].raw_body.contains("PROMPT_CANARY_A_7101"));
    assert!(!posts_a_fold[0].raw_body.contains("PROMPT_CANARY_A_RETURN"));
    assert_zero_canaries(&posts_a_fold[0], "A-after-fold", &b_canaries);
    // Anchor lookup on older A turn remains intact in local pagination.
    let around = reopened.chat_history_window(&ChatHistoryWindowRequest {
        session_id: root_id,
        view_instance: 1,
        request_seq: 2,
        direction: ChatHistoryDirection::Around(ChatHistoryAnchor::TurnIndex(
            0,
        )),
        max_turns: 20,
        max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
        known_revision: None,
        known_summary_revision: None,
    });
    assert!(
        around
            .history
            .rows
            .iter()
            .any(|r| format!("{r:?}").contains("PROMPT_CANARY_A_7101"))
    );

    drop(reopened);
    drop(server);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix01_compaction_isolates_before_checkpoint_and_never_leaks_a_summary_into_b()
 {
    // Leave room for the router tool schemas and a checkpoint alongside
    // the active turn. Three quarters of 5,400 stays below the 4,096-token
    // trigger floor, so the same padded history still forces compaction.
    const CONTEXT_WINDOW: u64 = 5_400;

    let dir = unique_fix01_dir("compaction");
    let store_dir = dir.join("store");
    flowy_core::fs::create_dir_all(&store_dir).unwrap();
    super::super::tests::prepare_installed_bundles(&store_dir);
    let dir_a = dir.join("alpha").join("清河报价");
    let dir_b = dir.join("beta").join("清河报价");
    flowy_core::fs::create_dir_all(&dir_a).unwrap();
    flowy_core::fs::create_dir_all(&dir_b).unwrap();
    let ws_a = AgentWorkspace {
        project_id: "proj-compact-a".to_owned(),
        root: dir_a,
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-compact-b".to_owned(),
        root: dir_b,
    };

    let filler = "alpha_padding_segment_0123456789 ".repeat(110);
    let gate = TimeoutGate::new();
    let server = Fix01LoopbackServer::start(
        Arc::clone(&gate),
        Arc::new(|req, _gate| {
            if req.last_user.contains("COMPACT_A_TURN_1") {
                LoopbackReply::Text("COMPACT_REPLY_A_1_9104".to_owned())
            } else if req.last_user.contains("COMPACT_A_TURN_2") {
                LoopbackReply::Text("COMPACT_REPLY_A_2_9105".to_owned())
            } else if req.last_user.contains("COMPACT_A_TURN_3") {
                LoopbackReply::Text("COMPACT_REPLY_A_3_9106".to_owned())
            } else if req.last_user.contains("COMPACT_B_TURN_1") {
                LoopbackReply::Text("COMPACT_REPLY_B_1_9204".to_owned())
            } else if req.last_user.contains("COMPACT_B_TURN_2") {
                LoopbackReply::Text("COMPACT_REPLY_B_2_9205".to_owned())
            } else {
                LoopbackReply::Text("COMPACT_REPLY_FINAL".to_owned())
            }
        }),
    );

    let handle = AgentHandle::with_config(
        store_dir.clone(),
        server.config(CONTEXT_WINDOW),
    );
    handle
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    let root_id = handle.ensure_primary_router_session().unwrap();
    handle.rename_session(&root_id, "FIX01 Compaction").unwrap();

    // Build up Project A history until `<conversation-checkpoint>` genuinely triggers in A.
    let a_prompts = [
        format!(
            "COMPACT_A_TURN_1 必须严格遵守 COMPACT_CONSTRAINT_A_9102 目标 COMPACT_GOAL_A_9101 {filler}"
        ),
        format!("COMPACT_A_TURN_2 补充要求 COMPACT_FILE_A_9103.txt {filler}"),
        format!("COMPACT_A_TURN_3 再次确认约束 {filler}"),
        format!("COMPACT_A_TURN_4 总结状态 {filler}"),
    ];
    let mut saw_a_checkpoint = false;
    for (idx, prompt) in a_prompts.iter().enumerate() {
        let before = server.router_posts().len();
        let ctx_gen = handle.context_generation();
        handle
            .submit_primary_router_chat_if_active(
                0xF102_0001 + idx as u128,
                prompt,
                Some(&root_id),
                ctx_gen,
                Some(ws_a.clone()),
            )
            .expect("submit A compact turn");
        let posts = wait_router_settled(&handle, &server, &root_id, before, 1);
        if posts[0].raw_body.contains("<conversation-checkpoint>") {
            saw_a_checkpoint = true;
            assert!(
                posts[0].raw_body.contains("COMPACT_GOAL_A_9101")
                    || posts[0].raw_body.contains("COMPACT_CONSTRAINT_A_9102"),
                "Project A's checkpoint must actually capture A's canary markers"
            );
        }
    }
    assert!(
        saw_a_checkpoint,
        "test setup must genuinely trigger <conversation-checkpoint> compaction in Project A"
    );

    let a_canaries = [
        "COMPACT_GOAL_A_9101",
        "COMPACT_CONSTRAINT_A_9102",
        "COMPACT_FILE_A_9103",
        "COMPACT_REPLY_A_1_9104",
        "COMPACT_REPLY_A_2_9105",
        "COMPACT_REPLY_A_3_9106",
        "COMPACT_A_TURN_1",
    ];

    // Switch to Project B WITHOUT folding. Even across multiple turns that trigger
    // B's own `<conversation-checkpoint>`, A's content & checkpoint summary MUST NOT appear.
    let b_prompts = [
        format!(
            "COMPACT_B_TURN_1 必须严格遵守 COMPACT_CONSTRAINT_B_9202 目标 COMPACT_GOAL_B_9201 {filler}"
        ),
        format!("COMPACT_B_TURN_2 核对目录 {filler}"),
        format!("COMPACT_B_TURN_3 继续处理 {filler}"),
        format!("COMPACT_B_TURN_4 触发B自身压缩 {filler}"),
    ];
    let mut saw_b_checkpoint = false;
    for (idx, prompt) in b_prompts.iter().enumerate() {
        let before = server.router_posts().len();
        let ctx_gen = handle.context_generation();
        handle
            .submit_primary_router_chat_if_active(
                0xF102_0101 + idx as u128,
                prompt,
                Some(&root_id),
                ctx_gen,
                Some(ws_b.clone()),
            )
            .expect("submit B compact turn");
        let posts = wait_router_settled(&handle, &server, &root_id, before, 1);
        assert_zero_canaries(
            &posts[0],
            &format!("B-compact-turn-{}", idx + 1),
            &a_canaries,
        );
        if idx == 0 {
            // Isolation BEFORE compaction: B's first turn has 0 prior B history,
            // so it must NOT trigger a checkpoint at all!
            assert!(
                !posts[0].raw_body.contains("<conversation-checkpoint>"),
                "isolate-before-compact: B's very first turn must not inherit or trigger compaction from A's history"
            );
        }
        if posts[0].raw_body.contains("<conversation-checkpoint>") {
            saw_b_checkpoint = true;
            assert!(
                posts[0].raw_body.contains("COMPACT_GOAL_B_9201")
                    || posts[0].raw_body.contains("COMPACT_CONSTRAINT_B_9202"),
                "Project B's own checkpoint must preserve B's markers"
            );
        }
    }
    assert!(
        saw_b_checkpoint,
        "Project B must eventually compact its own history cleanly"
    );

    // Switch back to Project A: A recovers its own compacted context with 0 B leaks.
    let b_canaries = [
        "COMPACT_GOAL_B_9201",
        "COMPACT_CONSTRAINT_B_9202",
        "COMPACT_REPLY_B_1_9204",
        "COMPACT_B_TURN_1",
    ];
    handle.seed_delayed_automation_for_scope_test(
        &root_id,
        &flowy_agent_core::TurnScope::project(
            Some(ws_a.project_id.clone()),
            ws_a.root.clone(),
        ),
    );
    drop(handle);
    let handle =
        AgentHandle::with_config(store_dir, server.config(CONTEXT_WINDOW));
    handle.set_autonomous_drain(false);
    assert_eq!(handle.ensure_primary_router_session().unwrap(), root_id);
    for (id, workspace, prompt) in [
        (0xF102_0181, Some(ws_b), "B cold check"),
        (0xF102_0182, None, "Home cold check"),
    ] {
        let before = server.router_posts().len();
        handle
            .submit_primary_router_chat_if_active(
                id,
                prompt,
                Some(&root_id),
                handle.context_generation(),
                workspace,
            )
            .unwrap();
        let posts = wait_router_settled(&handle, &server, &root_id, before, 1);
        for post in &posts {
            assert_zero_canaries(
                post,
                prompt,
                &[
                    "REPORT_ALPHA_9510",
                    "alpha/quote.xlsx",
                    "REMINDER_ALPHA_9511",
                    "COMPACT_GOAL_A_9101",
                ],
            );
        }
    }

    let before_a_back = server.router_posts().len();
    let gen_a_back = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xF102_0201,
            "回到项目A继续核对",
            Some(&root_id),
            gen_a_back,
            Some(ws_a),
        )
        .expect("submit A back");
    let posts_a_back =
        wait_router_settled(&handle, &server, &root_id, before_a_back, 1);
    assert!(posts_a_back[0].raw_body.contains("REPORT_ALPHA_9510"));
    assert!(!posts_a_back[0].raw_body.contains("REMINDER_ALPHA_9511"));
    assert_zero_canaries(
        &posts_a_back[0],
        "A-return-after-compact",
        &b_canaries,
    );
    assert!(
        posts_a_back[0].raw_body.contains("COMPACT_GOAL_A_9101")
            || posts_a_back[0]
                .raw_body
                .contains("COMPACT_CONSTRAINT_A_9102")
            || posts_a_back[0].raw_body.contains("COMPACT_A_TURN_4"),
        "returning to Project A must restore A's own allowed context"
    );

    drop(handle);
    drop(server);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix01_delayed_worker_announcement_stays_scoped_and_never_leaks_to_b() {
    let dir = unique_fix01_dir("delayed-announcement");
    let store_dir = dir.join("store");
    flowy_core::fs::create_dir_all(&store_dir).unwrap();
    super::super::tests::prepare_installed_bundles(&store_dir);
    let dir_a = dir.join("alpha").join("清河报价");
    let dir_b = dir.join("beta").join("清河报价");
    flowy_core::fs::create_dir_all(&dir_a).unwrap();
    flowy_core::fs::create_dir_all(&dir_b).unwrap();
    let ws_a = AgentWorkspace {
        project_id: "proj-delay-a".to_owned(),
        root: dir_a,
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-delay-b".to_owned(),
        root: dir_b,
    };

    let gate = TimeoutGate::new();
    let server = Fix01LoopbackServer::start(
        Arc::clone(&gate),
        Arc::new(|req, gate| {
            if !req.is_router {
                let key = if req.last_user.contains("DELAY_BRIEF_A_1") {
                    "delay-worker-a1"
                } else {
                    "delay-worker-a2"
                };
                let _ = gate.arrive_and_wait(key, Duration::from_secs(10));
                return LoopbackReply::Text(format!(
                    "DELAYED_WORKER_RESULT_A_9301 ({key})"
                ));
            }
            if req.last_user.contains("DELAY_PROMPT_A_9300")
                && req.last_tool_result.is_none()
            {
                // Dispatch 2 workers under Project A so completion triggers a genuine
                // `[WorkEventBatch]` stage-synthesis Router announcement turn (`complex=true`).
                return LoopbackReply::ToolCalls(vec![
                    (
                        "call-da-1".to_owned(),
                        "dispatch_work".to_owned(),
                        json!({
                            "title": "DELAY_WORK_A1",
                            "brief": "执行 DELAY_BRIEF_A_1",
                            "request_id": "req-da-1"
                        }),
                    ),
                    (
                        "call-da-2".to_owned(),
                        "dispatch_work".to_owned(),
                        json!({
                            "title": "DELAY_WORK_A2",
                            "brief": "执行 DELAY_BRIEF_A_2",
                            "request_id": "req-da-2"
                        }),
                    ),
                ]);
            }
            if req.last_user.contains("DELAY_PROMPT_A_9300") {
                return LoopbackReply::Text("A_DISPATCHED_ACK".to_owned());
            }
            if req.last_user.starts_with("[WorkEventBatch]") {
                return LoopbackReply::Text(
                    "ANNOUNCEMENT_REPLY_A_9302 汇总完成".to_owned(),
                );
            }
            if req.last_user.contains("DELAY_PROMPT_B_1") {
                return LoopbackReply::Text("DELAY_REPLY_B_1".to_owned());
            }
            if req.last_user.contains("DELAY_PROMPT_B_2") {
                return LoopbackReply::Text("DELAY_REPLY_B_2".to_owned());
            }
            LoopbackReply::Text("DELAY_REPLY_A_RETURN".to_owned())
        }),
    );

    let handle = AgentHandle::with_config(store_dir, server.config(0));
    handle.set_autonomous_drain(true);
    let root_id = handle.ensure_primary_router_session().unwrap();
    handle.rename_session(&root_id, "FIX01 Delayed").unwrap();

    // A visible legacy question can survive without a recorded turn scope.
    // Its missing Worker must not synthesize evidence or block the next batch.
    {
        use crate::handle::work_events::{
            WorkEvent, WorkEventKind, origin_resolves_to_visible_user_turn,
            push_work_event, schedule_router_inbox_flush,
        };
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut router = engine.session(&root_id).unwrap();
        let origin = "visible-no-scope";
        router.messages.push(Message {
            id: origin.to_owned(),
            role: Role::User,
            content: vec![ContentBlock::text("UNSCOPED_ANNOUNCEMENT_9303")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        assert!(origin_resolves_to_visible_user_turn(&router, Some(origin)));
        assert!(router.turn_context_scopes.is_empty());
        assert_eq!(router.question_results.len(), 0);
        assert!(engine.session("missing-worker").is_none());
        engine.insert_session(router).unwrap();
        let posts_before = server.router_posts().len();
        push_work_event(
            &handle.inner.state,
            &root_id,
            WorkEvent {
                worker_id: "missing-worker".to_owned(),
                submission_id: None,
                contract_revision: None,
                origin_message_id: Some(origin.to_owned()),
                result_key: None,
                kind: WorkEventKind::WaitingForUser,
                observed_at_ms: 1,
            },
        );
        schedule_router_inbox_flush(&handle.inner, &root_id);
        assert!(wait_until(Duration::from_secs(5), || {
            lock(&handle.inner.state.router_inboxes)
                .get(&root_id)
                .is_some_and(|inbox| {
                    inbox.events.is_empty()
                        && inbox.in_flight.is_empty()
                        && !inbox.announcement_in_flight
                        && !inbox.flush_scheduled
                })
        }));
        assert_eq!(server.router_posts().len(), posts_before);
        let saved = engine.session(&root_id).unwrap();
        assert_eq!(saved.question_results.len(), 0);
        assert_eq!(saved.messages.len(), 1);
    }

    // 1. Project A dispatches 2 background Workers that stay blocked at TimeoutGate.
    let before_a = server.router_posts().len();
    let gen_a = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xF103_0001,
            "发起 DELAY_PROMPT_A_9300",
            Some(&root_id),
            gen_a,
            Some(ws_a.clone()),
        )
        .expect("submit A delayed");
    let _ = wait_router_settled(&handle, &server, &root_id, before_a, 2);
    // Two ReadWrite workers in `dir_a` serialize on the workspace lock: `a1` is
    // actively Running while `a2` stays queued until `a1` releases.
    assert!(gate.wait_arrived("delay-worker-a1", Duration::from_secs(10)));

    // 2. While A's Workers are still running, switch to Project B and send Turn 1.
    let before_b1 = server.router_posts().len();
    let gen_b1 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xF103_0002,
            "项目B提问 DELAY_PROMPT_B_1",
            Some(&root_id),
            gen_b1,
            Some(ws_b.clone()),
        )
        .expect("submit B1 while A running");
    let posts_b1 =
        wait_router_settled(&handle, &server, &root_id, before_b1, 1);
    assert_zero_canaries(
        &posts_b1[0],
        "B1-while-A-running",
        &[
            "DELAY_PROMPT_A_9300",
            "DELAY_WORK_A1",
            "DELAY_WORK_A2",
            "A_DISPATCHED_ACK",
        ],
    );

    // 3. Release Project A's Workers -> delayed `[WorkEventBatch]` announcement fires!
    let before_ann = server.router_posts().len();
    gate.release("delay-worker-a1");
    gate.release("delay-worker-a2");
    assert!(gate.wait_arrived("delay-worker-a2", Duration::from_secs(10)));
    assert!(
        wait_until(Duration::from_secs(15), || {
            let posts = server.router_posts();
            let saw_ann = posts[before_ann..]
                .iter()
                .any(|p| p.last_user.starts_with("[WorkEventBatch]"));
            let all_workers_done =
                handle.child_works(&root_id).iter().all(|w| {
                    !matches!(
                        w.state,
                        ChildWorkState::Running
                            | ChildWorkState::Queued
                            | ChildWorkState::Verifying
                            | ChildWorkState::Retrying
                            | ChildWorkState::Stopping
                    )
                });
            let inbox_drained = lock(&handle.inner.state.router_inboxes)
                .get(&root_id)
                .is_none_or(|inbox| {
                    inbox.events.is_empty() && !inbox.announcement_in_flight
                });
            let idle = lock(&handle.inner.state.live)
                .get(&root_id)
                .is_some_and(|s| !s.status.is_busy())
                && !lock(&handle.inner.engine)
                    .clone()
                    .is_some_and(|eng| eng.is_active(&root_id));
            saw_ann && all_workers_done && inbox_drained && idle
        }),
        "delayed Project A workers must trigger and settle all [WorkEventBatch] announcement turns"
    );
    let ann_posts: Vec<CapturedHttpPost> = server.router_posts()[before_ann..]
        .iter()
        .filter(|p| p.last_user.starts_with("[WorkEventBatch]"))
        .cloned()
        .collect();
    assert!(!ann_posts.is_empty());
    // The delayed Project A announcement itself must NOT pull in Project B's context!
    for ann in &ann_posts {
        assert_zero_canaries(
            ann,
            "delayed-A-announcement",
            &[
                "DELAY_PROMPT_B_1",
                "DELAY_REPLY_B_1",
                "UNSCOPED_ANNOUNCEMENT_9303",
            ],
        );
    }

    // 4. Now send Project B Turn 2: neither A's original turn NOR A's delayed announcement may leak!
    let before_b2 = server.router_posts().len();
    let gen_b2 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xF103_0003,
            "项目B追问 DELAY_PROMPT_B_2",
            Some(&root_id),
            gen_b2,
            Some(ws_b),
        )
        .expect("submit B2 after delayed announcement");
    let posts_b2 =
        wait_router_settled(&handle, &server, &root_id, before_b2, 1);
    assert_zero_canaries(
        &posts_b2[0],
        "B2-after-delayed-A-announcement",
        &[
            "DELAY_PROMPT_A_9300",
            "A_DISPATCHED_ACK",
            "DELAYED_WORKER_RESULT_A_9301",
            "ANNOUNCEMENT_REPLY_A_9302",
            "DELAY_WORK_A1",
            "DELAY_WORK_A2",
        ],
    );
    assert!(posts_b2[0].raw_body.contains("DELAY_PROMPT_B_1"));
    assert!(posts_b2[0].raw_body.contains("DELAY_REPLY_B_1"));

    // 5. Switch back to Project A: A sees its delayed announcement reply, 0 B leaks.
    let before_a_ret = server.router_posts().len();
    let gen_a_ret = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xF103_0004,
            "回到项目A复盘",
            Some(&root_id),
            gen_a_ret,
            Some(ws_a),
        )
        .expect("submit A return");
    let posts_a_ret =
        wait_router_settled(&handle, &server, &root_id, before_a_ret, 1);
    assert_zero_canaries(
        &posts_a_ret[0],
        "A-return-after-delayed",
        &["DELAY_PROMPT_B_1", "DELAY_REPLY_B_1", "DELAY_PROMPT_B_2"],
    );
    assert!(
        posts_a_ret[0]
            .raw_body
            .contains("ANNOUNCEMENT_REPLY_A_9302")
    );

    drop(handle);
    drop(server);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix01_explicit_authorized_references_and_unknown_legacy_scope_protection() {
    let dir = unique_fix01_dir("refs-and-legacy");
    let store_dir = dir.join("store");
    flowy_core::fs::create_dir_all(&store_dir).unwrap();
    super::super::tests::prepare_installed_bundles(&store_dir);
    let dir_a = dir.join("alpha").join("清河报价");
    let dir_b = dir.join("beta").join("清河报价");
    flowy_core::fs::create_dir_all(&dir_a).unwrap();
    flowy_core::fs::create_dir_all(&dir_b).unwrap();

    let secret_a_file = dir_a.join("CROSS_PROJECT_SECRET_A_9499.txt");
    let ref_b_file = dir_b.join("REF_ALLOWED_B_9402.txt");
    let att_b_file = dir_b.join("ATT_ALLOWED_B_9403.txt");
    flowy_core::fs::write(&secret_a_file, "SECRET_FROM_PROJECT_A_BODY_9499")
        .unwrap();
    flowy_core::fs::write(&ref_b_file, "allowed ref b").unwrap();
    flowy_core::fs::write(&att_b_file, "allowed att b").unwrap();

    let ws_a = AgentWorkspace {
        project_id: "proj-ref-a".to_owned(),
        root: dir_a.clone(),
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-ref-b".to_owned(),
        root: dir_b,
    };

    let gate = TimeoutGate::new();
    let secret_a_path = secret_a_file.to_string_lossy().into_owned();
    let server = Fix01LoopbackServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _gate| {
            if req.last_user.contains("PROBE_CROSS_INSPECT_B")
                && req.last_tool_result.is_none()
            {
                return LoopbackReply::ToolCalls(vec![
                    (
                        "call-cross-inspect".to_owned(),
                        "inspect_file".to_owned(),
                        json!({ "path": secret_a_path }),
                    ),
                    (
                        "call-cross-query".to_owned(),
                        "query_work_status".to_owned(),
                        json!({ "work_id": "w-proj-a-existing" }),
                    ),
                    (
                        "call-cross-control".to_owned(),
                        "control_work".to_owned(),
                        json!({
                            "work_id": "w-proj-a-existing",
                            "action": "cancel"
                        }),
                    ),
                ]);
            }
            LoopbackReply::Text("REF_AND_LEGACY_OK".to_owned())
        }),
    );

    let handle = AgentHandle::with_config(store_dir.clone(), server.config(0));
    handle
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    let root_id = handle.ensure_primary_router_session().unwrap();
    handle
        .rename_session(&root_id, "FIX01 Refs Legacy")
        .unwrap();

    // Seed an unknown-scope legacy user/assistant exchange AND an unknown-scope
    // legacy child Worker directly into persisted session storage, simulating
    // pre-FIX-01 data whose origin/scope cannot be verified.
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut root_rec = engine.session(&root_id).unwrap();
        root_rec.messages.push(Message {
            id: "legacy-u-unknown".to_owned(),
            role: Role::User,
            content: vec![ContentBlock::text(
                "LEGACY_UNKNOWN_SECRET_9501 未标记归属的旧问题",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        root_rec.messages.push(Message {
            id: "legacy-a-unknown".to_owned(),
            role: Role::Assistant,
            content: vec![ContentBlock::text(
                "LEGACY_UNKNOWN_REPLY_9502 旧回答",
            )],
            source: MessageSource::Model {
                provider: "openai".to_owned(),
                model: "fix01-model".to_owned(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        engine.insert_session(root_rec).unwrap();

        // Also seed a Project A worker (so Project A's directory is a known sibling scope)
        // and an Unknown-origin legacy worker with persisted messages so boot keeps them.
        engine
            .insert_session(SessionRecord {
                id: "w-legacy-unknown-9503".to_owned(),
                title: "LEGACY_UNKNOWN_WORK_9503".to_owned(),
                updated_at: 10,
                origin: SessionOrigin::Unknown,
                workspace: None,
                role: SessionRole::Worker,
                root_session_id: Some(root_id.clone()),
                access_mode: WorkAccessMode::ReadWrite,
                status: TurnState::Completed,
                messages: vec![Message {
                    id: "w-legacy-msg-1".to_owned(),
                    role: Role::User,
                    content: vec![ContentBlock::text(
                        "LEGACY_UNKNOWN_WORK_9503 task",
                    )],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                }],
                ..SessionRecord::default()
            })
            .unwrap();
        engine
            .insert_session(SessionRecord {
                id: "w-proj-a-existing".to_owned(),
                title: "WORK_A_EXISTING_9498".to_owned(),
                updated_at: 11,
                origin: SessionOrigin::Project {
                    project_id: Some("proj-ref-a".to_owned()),
                },
                workspace: Some(SessionWorkspace { root: dir_a }),
                role: SessionRole::Worker,
                root_session_id: Some(root_id.clone()),
                access_mode: WorkAccessMode::ReadWrite,
                status: TurnState::Completed,
                messages: vec![Message {
                    id: "w-proj-a-msg-1".to_owned(),
                    role: Role::User,
                    content: vec![ContentBlock::text(
                        "WORK_A_EXISTING_9498 task",
                    )],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                }],
                ..SessionRecord::default()
            })
            .unwrap();
    }

    // Reopen cleanly from disk to verify persistence & cold reload behavior.
    drop(handle);
    let reopened = AgentHandle::with_config(store_dir, server.config(0));
    reopened
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    assert_eq!(
        reopened.child_works(&root_id).len(),
        2,
        "both seeded workers must remain durably present after restart"
    );
    let mut knowledge = HashMap::new();
    knowledge.insert(
        "k-allowed-b".to_owned(),
        "EXPLICIT_KNOWLEDGE_ALLOWED_9401".to_owned(),
    );
    reopened.set_knowledge_bodies(Arc::new(knowledge));

    let legacy_canaries = [
        "LEGACY_UNKNOWN_SECRET_9501",
        "LEGACY_UNKNOWN_REPLY_9502",
        "w-legacy-unknown-9503",
        "LEGACY_UNKNOWN_WORK_9503",
        "w-proj-a-existing",
        "WORK_A_EXISTING_9498",
    ];

    // 1. Project B turn with explicit authorized KnowledgeEntry + WorkspaceFile + Attachment:
    //    must see its explicit references AND exclude unknown legacy data & Project A worker.
    let sub_b = PromptSubmission {
        text: "请用显式引用回答 B_EXPLICIT_REF_TURN".to_owned(),
        references: vec![
            ContextReference::KnowledgeEntry {
                entry_id: "k-allowed-b".to_owned(),
                source_kind: Some("profile_local".to_owned()),
                name: Some("AllowedTone".to_owned()),
                usage: None,
                excerpt: None,
            },
            ContextReference::WorkspaceFile {
                path: ref_b_file,
                display_label: Some("REF_ALLOWED_B_9402.txt".to_owned()),
                is_dir: false,
            },
        ],
        attachments: vec![AttachmentReference {
            path: att_b_file,
            mime: "text/plain".to_owned(),
            display_name: "ATT_ALLOWED_B_9403.txt".to_owned(),
            byte_len: 13,
            staged: false,
        }],
        ..PromptSubmission::default()
    };
    let before_b = server.router_posts().len();
    let gen_b = reopened.context_generation();
    reopened
        .submit_primary_router_direct_submission_if_active(
            0xF104_0001,
            sub_b,
            None,
            Some(&root_id),
            gen_b,
            Some(ws_b.clone()),
        )
        .expect("submit B explicit refs");
    let posts_b =
        wait_router_settled(&reopened, &server, &root_id, before_b, 1);
    assert!(
        posts_b[0]
            .raw_body
            .contains("EXPLICIT_KNOWLEDGE_ALLOWED_9401")
    );
    assert!(posts_b[0].raw_body.contains("REF_ALLOWED_B_9402.txt"));
    assert!(posts_b[0].raw_body.contains("ATT_ALLOWED_B_9403.txt"));
    assert_zero_canaries(&posts_b[0], "B-legacy-protection", &legacy_canaries);

    // 2. Deleted KnowledgeEntry fails closed with 0 outbound HTTP requests.
    let before_del = server.router_posts().len();
    let gen_del = reopened.context_generation();
    let err = reopened.submit_primary_router_direct_submission_if_active(
        0xF104_0002,
        PromptSubmission {
            text: "引用已删除知识".to_owned(),
            references: vec![ContextReference::KnowledgeEntry {
                entry_id: "k-deleted-missing".to_owned(),
                source_kind: None,
                name: Some("Deleted".to_owned()),
                usage: None,
                excerpt: Some("STALE_EXCERPT_MUST_NOT_SEND".to_owned()),
            }],
            ..PromptSubmission::default()
        },
        None,
        Some(&root_id),
        gen_del,
        Some(ws_b.clone()),
    );
    assert_eq!(err, Err("notice.knowledge_not_found"));
    assert_eq!(server.router_posts().len(), before_del);

    // 3. Project B tool round attempting `inspect_file` on Project A's directory
    //    without explicit authorization must be denied (0 secret body leaked).
    let before_probe = server.router_posts().len();
    let gen_probe = reopened.context_generation();
    reopened
        .submit_primary_router_chat_if_active(
            0xF104_0003,
            "PROBE_CROSS_INSPECT_B",
            Some(&root_id),
            gen_probe,
            Some(ws_b),
        )
        .expect("submit cross-inspect probe");
    let posts_probe =
        wait_router_settled(&reopened, &server, &root_id, before_probe, 2);
    assert!(
        posts_probe[1].raw_body.contains("FAST_READ_DENIED")
            && posts_probe[1].raw_body.matches("WORK_SCOPE_DENIED").count()
                >= 2,
        "cross-scope inspect_file / query_work_status / control_work must fail closed: {}",
        posts_probe[1].raw_body
    );
    assert!(
        !posts_probe[1]
            .raw_body
            .contains("SECRET_FROM_PROJECT_A_BODY_9499")
            && !posts_probe[1].raw_body.contains("WORK_A_EXISTING_9498"),
        "Project B tool calls must not read unauthorized Project A files or worker summaries"
    );

    // 4. Switch to Project A (without re-referencing B's refs): B's explicit refs
    //    must NOT bleed into A; unknown legacy data stays excluded.
    let before_a = server.router_posts().len();
    let gen_a = reopened.context_generation();
    reopened
        .submit_primary_router_chat_if_active(
            0xF104_0004,
            "项目A普通消息",
            Some(&root_id),
            gen_a,
            Some(ws_a),
        )
        .expect("submit A");
    let posts_a =
        wait_router_settled(&reopened, &server, &root_id, before_a, 1);
    assert_zero_canaries(
        &posts_a[0],
        "A-after-B-explicit-refs",
        &[
            "EXPLICIT_KNOWLEDGE_ALLOWED_9401",
            "REF_ALLOWED_B_9402.txt",
            "ATT_ALLOWED_B_9403.txt",
            "LEGACY_UNKNOWN_SECRET_9501",
            "LEGACY_UNKNOWN_REPLY_9502",
            "w-legacy-unknown-9503",
        ],
    );

    // 5. Switch to Home (`expected_workspace = None`): unknown legacy data MUST NOT
    //    be guessed as belonging to Home, while local history still preserves it intact!
    let before_home = server.router_posts().len();
    let gen_home = reopened.context_generation();
    reopened
        .submit_primary_router_chat_if_active(
            0xF104_0005,
            "主页普通消息",
            Some(&root_id),
            gen_home,
            None,
        )
        .expect("submit Home");
    let posts_home =
        wait_router_settled(&reopened, &server, &root_id, before_home, 1);
    assert_zero_canaries(
        &posts_home[0],
        "Home-legacy-protection",
        &legacy_canaries,
    );
    let local_disk_has_legacy = lock(&reopened.inner.engine)
        .clone()
        .and_then(|eng| {
            eng.with_session(&root_id, |rec| {
                rec.messages
                    .iter()
                    .any(|m| m.text().contains("LEGACY_UNKNOWN_SECRET_9501"))
            })
        })
        .unwrap_or(false);
    assert!(
        local_disk_has_legacy,
        "legacy unknown-scope messages must remain preserved intact on disk"
    );

    drop(reopened);
    drop(server);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}
