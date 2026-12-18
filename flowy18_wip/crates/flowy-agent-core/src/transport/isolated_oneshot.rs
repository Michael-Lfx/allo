//! Strictly single-shot, zero-retry, zero-redirect OpenAI-compatible HTTP
//! delivery used by PR-6 isolated memory Q&A.
//!
//! All URL validation, header normalization (reusing [`super::apply_flowy_tracing_headers`]),
//! `reqwest::Client` construction (`.pool_max_idle_per_host(0)` + `redirect::Policy::none()`),
//! and JSON body serialization complete **before** calling the caller's synchronous
//! `commit_gate`. Immediately after `commit_gate` returns `Ok`, this module invokes
//! `client.execute(request)` directly with zero `tokio::spawn` hop, zero retry loop,
//! zero tools, zero images, and zero session-history writes.
//!
//! Any failure, disconnect, timeout, or cancellation after `commit_gate` succeeds
//! returns an uncertain/post-dispatch error — never a "not sent" claim.

use std::fmt;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue};
use serde_json::{Map, Value, json};

use super::{LLM_CONNECT_TIMEOUT, apply_flowy_tracing_headers};
use crate::loop_runner::ModelRoute;
use crate::types::CancelToken;

/// Maximum response payload read from a single isolated Q&A reply (4 MiB).
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Single-shot text-only OpenAI-compatible `/chat/completions` request.
///
/// Redacts credentials and prompt contents from `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct IsolatedOneShotRequest {
    pub route: ModelRoute,
    pub api_key: Option<String>,
    pub system_prompt: String,
    pub user_prompt: String,
    pub max_tokens: Option<u64>,
    pub timeout: Duration,
}

impl fmt::Debug for IsolatedOneShotRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IsolatedOneShotRequest")
            .field("provider", &self.route.provider)
            .field("model", &self.route.model)
            .field("has_api_key", &self.api_key.is_some())
            .field("system_prompt_len", &self.system_prompt.len())
            .field("user_prompt_len", &self.user_prompt.len())
            .field("max_tokens", &self.max_tokens)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// Complete, verified assistant reply from one isolated Q&A request.
///
/// Redacts reply text from `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct IsolatedOneShotReply {
    pub content: String,
}

impl fmt::Debug for IsolatedOneShotReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IsolatedOneShotReply")
            .field("content_len", &self.content.len())
            .finish()
    }
}

/// Explicit pre-dispatch vs post-dispatch error classification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IsolatedOneShotError<E> {
    /// Failed while validating URL, headers, client, or JSON before `commit_gate`.
    /// Guaranteed 0 bytes sent.
    BuildFailed(&'static str),
    /// Cancelled before `commit_gate` was entered. Guaranteed 0 bytes sent.
    CancelledBeforeGate,
    /// Rejected synchronously by `commit_gate`. Guaranteed 0 bytes sent.
    GateRejected(E),
    /// Server returned an explicit non-200 HTTP status (`3xx`/`4xx`/`5xx`).
    Rejected { status: u16 },
    /// Transport error, disconnect, timeout, or truncated/invalid body after `commit_gate`.
    /// Must be recorded as `unknown` — never `not_sent` and never retried.
    Uncertain(&'static str),
    /// Cancelled after `commit_gate` succeeded. At most 1 POST may have reached the peer;
    /// must remain `unknown` and never claim retraction.
    CancelledAfterDispatch,
}

fn completions_url(base_url: &str) -> Result<reqwest::Url, &'static str> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("empty_base_url");
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|_| "invalid_base_url")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("disallowed_base_url");
    }
    let full = format!("{trimmed}/chat/completions");
    reqwest::Url::parse(&full).map_err(|_| "invalid_completions_url")
}

fn build_prepared_client_and_request(
    req: &IsolatedOneShotRequest,
    configured_api_base: Option<&str>,
) -> Result<(reqwest::Client, reqwest::Request), &'static str> {
    if req.route.model.trim().is_empty() {
        return Err("empty_model");
    }
    if req.timeout.is_zero() {
        return Err("zero_timeout");
    }
    let url = completions_url(&req.route.base_url)?;

    let mut payload = Map::new();
    payload.insert("model".to_owned(), Value::String(req.route.model.clone()));
    payload.insert("stream".to_owned(), Value::Bool(false));
    payload.insert(
        "messages".to_owned(),
        json!([
            { "role": "system", "content": req.system_prompt },
            { "role": "user", "content": req.user_prompt },
        ]),
    );
    if let Some(max_tokens) = req.max_tokens.filter(|&v| v > 0) {
        payload.insert("max_tokens".to_owned(), Value::from(max_tokens));
    }
    let body_bytes = serde_json::to_vec(&Value::Object(payload))
        .map_err(|_| "serialize_payload_failed")?;

    let mut model = req.route.rpi_model();
    apply_flowy_tracing_headers(&mut model, &req.route, configured_api_base);

    // Dedicated zero-idle-pool, zero-redirect client so hyper cannot retry a
    // stale keep-alive socket and 307/308 cannot forward memory or headers.
    let connect_timeout = LLM_CONNECT_TIMEOUT.min(req.timeout);
    let client = flowy_net::configure_async(
        reqwest::Client::builder()
            .connect_timeout(connect_timeout)
            .timeout(req.timeout),
    )
    .pool_max_idle_per_host(0)
    .http1_only()
    .retry(reqwest::retry::never())
    .redirect(reqwest::redirect::Policy::none())
    .build()
    .map_err(|_| "build_client_failed")?;

    let mut builder = client
        .post(url)
        .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
        .body(body_bytes);

    if let Some(headers) = model.headers {
        for (name, value) in headers {
            let header_name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| "invalid_header_name")?;
            let header_value = HeaderValue::from_str(&value)
                .map_err(|_| "invalid_header_value")?;
            builder = builder.header(header_name, header_value);
        }
    }

    if let Some(key) = req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let auth = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| "invalid_api_key_header")?;
        builder = builder.header(AUTHORIZATION, auth);
    }

    let request = builder.build().map_err(|_| "build_request_failed")?;
    Ok((client, request))
}

fn parse_sse_reply(bytes: &[u8]) -> Result<String, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "invalid_utf8_sse")?;
    let mut accumulated = String::new();
    let mut saw_done = false;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let payload = data.trim();
        if payload == "[DONE]" {
            saw_done = true;
            break;
        }
        if payload.is_empty() {
            continue;
        }
        let parsed: Value =
            serde_json::from_str(payload).map_err(|_| "invalid_sse_json")?;
        if let Some(delta) = parsed
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|choice| choice.get("delta"))
            .and_then(|delta| delta.get("content"))
            .and_then(Value::as_str)
        {
            accumulated.push_str(delta);
        }
    }
    if !saw_done {
        return Err("incomplete_sse_stream");
    }
    if accumulated.trim().is_empty() {
        return Err("empty_sse_reply");
    }
    Ok(accumulated)
}

fn parse_json_reply(bytes: &[u8]) -> Result<String, &'static str> {
    let parsed: Value =
        serde_json::from_slice(bytes).map_err(|_| "invalid_json_reply")?;
    let content = parsed
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|msg| msg.get("content"))
        .and_then(Value::as_str)
        .ok_or("missing_reply_content")?;
    if content.trim().is_empty() {
        return Err("empty_json_reply");
    }
    Ok(content.to_owned())
}

async fn read_bounded_body(
    mut response: reqwest::Response,
) -> Result<Vec<u8>, &'static str> {
    if let Some(len) = response.content_length()
        && len > MAX_RESPONSE_BYTES as u64
    {
        return Err("response_too_large");
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        if err.is_timeout() {
            "timeout"
        } else {
            "response_body_read_failed"
        }
    })? {
        if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err("response_too_large");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Sends a single OpenAI-compatible `/chat/completions` POST with zero retries
/// and zero redirects.
///
/// The irreversible handoff boundary is immediately after `commit_gate()` returns
/// `Ok(())`, where `client.execute(request)` is constructed directly with no
/// intervening `.await` or `tokio::spawn`.
pub async fn send_isolated_oneshot<E, G>(
    req: &IsolatedOneShotRequest,
    cancel: &CancelToken,
    commit_gate: G,
) -> Result<IsolatedOneShotReply, IsolatedOneShotError<E>>
where
    G: FnOnce() -> Result<(), E>,
{
    send_isolated_oneshot_with_post_gate_hook(req, cancel, commit_gate, || {})
        .await
}

/// Variant exposing a synchronous `after_gate` hook executed strictly in
/// post-gate state (used by deterministic 4-barrier race tests).
pub async fn send_isolated_oneshot_with_post_gate_hook<E, G, H>(
    req: &IsolatedOneShotRequest,
    cancel: &CancelToken,
    commit_gate: G,
    after_gate: H,
) -> Result<IsolatedOneShotReply, IsolatedOneShotError<E>>
where
    G: FnOnce() -> Result<(), E>,
    H: FnOnce(),
{
    if cancel.is_cancelled() {
        return Err(IsolatedOneShotError::CancelledBeforeGate);
    }
    let configured_api_base = std::env::var("FLOWY_API_BASE_URL").ok();
    let (client, request) =
        build_prepared_client_and_request(req, configured_api_base.as_deref())
            .map_err(IsolatedOneShotError::BuildFailed)?;

    if cancel.is_cancelled() {
        return Err(IsolatedOneShotError::CancelledBeforeGate);
    }

    // Synchronous final delivery gate: once this returns `Ok(())`, every
    // subsequent failure/cancel must be treated as post-dispatch (`unknown`
    // or explicit HTTP `rejected`), never `not_sent`.
    commit_gate().map_err(IsolatedOneShotError::GateRejected)?;
    after_gate();

    // Irreversible transport handoff: direct `client.execute` with no
    // intermediate `.await`, `tokio::spawn`, pool reuse, redirect, or retry.
    let send_fut = client.execute(request);
    let timeout_duration = req.timeout;
    let outcome = tokio::time::timeout(timeout_duration, async {
        let Some(resp_res) = cancel.race(send_fut).await else {
            return Err(IsolatedOneShotError::CancelledAfterDispatch);
        };
        let response = resp_res.map_err(|err| {
            IsolatedOneShotError::Uncertain(if err.is_timeout() {
                "timeout"
            } else {
                "transport"
            })
        })?;
        let status = response.status();
        if status.is_redirection()
            || status.is_client_error()
            || status.is_server_error()
        {
            return Err(IsolatedOneShotError::Rejected {
                status: status.as_u16(),
            });
        }
        if status.as_u16() != 200 {
            return Err(IsolatedOneShotError::Uncertain("unexpected_status"));
        }
        let is_sse = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| {
                ct.to_ascii_lowercase().contains("text/event-stream")
            });
        let Some(body_res) = cancel.race(read_bounded_body(response)).await
        else {
            return Err(IsolatedOneShotError::CancelledAfterDispatch);
        };
        let bytes = body_res.map_err(IsolatedOneShotError::Uncertain)?;
        let content = if is_sse {
            parse_sse_reply(&bytes)
        } else {
            parse_json_reply(&bytes)
        }
        .map_err(IsolatedOneShotError::Uncertain)?;
        // Both I/O and cancellation can be ready on the same poll. A late
        // answer must not settle usage as successful after cancellation.
        if cancel.is_cancelled() {
            return Err(IsolatedOneShotError::CancelledAfterDispatch);
        }
        Ok(IsolatedOneShotReply { content })
    })
    .await;

    match outcome {
        Ok(res) => res,
        Err(_) => Err(IsolatedOneShotError::Uncertain("timeout")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    #[derive(Clone)]
    struct RecordedRequest {
        head: String,
        body: String,
    }

    fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        let mut buf = Vec::new();
        let mut tmp = [0_u8; 4096];
        let header_end;
        loop {
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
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
            let n = stream.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body_end = buf.len().min(header_end.saturating_add(content_len));
        let body =
            String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
        Some(RecordedRequest { head, body })
    }

    enum ServerAction {
        Raw(Vec<u8>),
        Hang(Duration),
        HeadersThenDrop(Vec<u8>),
    }

    struct MockServer {
        base_url: String,
        count: Arc<AtomicUsize>,
        recorded: Arc<Mutex<Vec<RecordedRequest>>>,
        stop: Arc<AtomicBool>,
        addr: SocketAddr,
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(self.addr);
        }
    }

    fn spawn_mock_server(actions: Vec<ServerAction>) -> MockServer {
        let listener =
            TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let addr = listener.local_addr().expect("local addr");
        let count = Arc::new(AtomicUsize::new(0));
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let count_c = Arc::clone(&count);
        let recorded_c = Arc::clone(&recorded);
        let stop_c = Arc::clone(&stop);
        let mut queue = VecDeque::from(actions);
        thread::spawn(move || {
            loop {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                if stop_c.load(Ordering::SeqCst) {
                    break;
                }
                let Some(req) = read_http_request(&mut stream) else {
                    continue;
                };
                count_c.fetch_add(1, Ordering::SeqCst);
                recorded_c.lock().expect("lock recorded").push(req);
                match queue.pop_front() {
                    Some(ServerAction::Raw(bytes)) => {
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                    }
                    Some(ServerAction::Hang(dur)) => {
                        thread::sleep(dur);
                    }
                    Some(ServerAction::HeadersThenDrop(bytes)) => {
                        let _ = stream.write_all(&bytes);
                        let _ = stream.flush();
                        drop(stream);
                    }
                    None => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 500 Unexpected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                    }
                }
            }
        });
        MockServer {
            base_url: format!("http://{addr}/v1"),
            count,
            recorded,
            stop,
            addr,
        }
    }

    fn sample_req(base_url: String) -> IsolatedOneShotRequest {
        IsolatedOneShotRequest {
            route: ModelRoute {
                provider: "openai".to_owned(),
                model: "test-model".to_owned(),
                base_url,
                ..ModelRoute::default()
            },
            api_key: Some("secret-token-xyz".to_owned()),
            system_prompt: "STATIC_SYS_PREFIX".to_owned(),
            user_prompt: "USER_SECRET_PROMPT".to_owned(),
            max_tokens: Some(128),
            timeout: Duration::from_secs(3),
        }
    }

    #[tokio::test]
    async fn oneshot_200_json_and_sse_exact_bytes_no_tools_and_redacted_debug()
    {
        let json_body =
            r#"{"choices":[{"message":{"content":"FINAL_REPLY_42"}}]}"#;
        let json_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            json_body.len(),
            json_body
        );
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"HELLO \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"SSE\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let sse_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            sse_body.len(),
            sse_body
        );
        let server = spawn_mock_server(vec![
            ServerAction::Raw(json_resp.into_bytes()),
            ServerAction::Raw(sse_resp.into_bytes()),
        ]);

        let req = sample_req(server.base_url.clone());
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("secret-token-xyz"));
        assert!(!dbg.contains("STATIC_SYS_PREFIX"));
        assert!(!dbg.contains("USER_SECRET_PROMPT"));

        let cancel = CancelToken::new();
        let reply = send_isolated_oneshot(&req, &cancel, || Ok::<(), ()>(()))
            .await
            .expect("json 200");
        assert_eq!(reply.content, "FINAL_REPLY_42");
        assert!(!format!("{reply:?}").contains("FINAL_REPLY_42"));

        let sse_reply =
            send_isolated_oneshot(&req, &cancel, || Ok::<(), ()>(()))
                .await
                .expect("sse 200");
        assert_eq!(sse_reply.content, "HELLO SSE");

        assert_eq!(server.count.load(Ordering::SeqCst), 2);
        let first = server.recorded.lock().expect("lock")[0].clone();
        assert!(first.head.starts_with("POST /v1/chat/completions HTTP/1.1"));
        assert!(
            first
                .head
                .to_ascii_lowercase()
                .contains("authorization: bearer secret-token-xyz")
        );
        let parsed: Value = serde_json::from_str(&first.body).expect("json");
        assert!(parsed.get("tools").is_none());
        assert!(parsed.get("tool_choice").is_none());
        assert_eq!(parsed["stream"], false);
        assert_eq!(parsed["messages"][0]["content"], "STATIC_SYS_PREFIX");
        assert_eq!(parsed["messages"][1]["content"], "USER_SECRET_PROMPT");
    }

    #[tokio::test]
    async fn oneshot_429_500_400_and_redirects_never_retry_or_follow() {
        let second = spawn_mock_server(vec![]);
        let second_target = format!("{}/chat/completions", second.base_url);
        let make_status = |code: u16, extra: &str| {
            format!(
                "HTTP/1.1 {code} ERR\r\n{extra}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .into_bytes()
        };
        let first = spawn_mock_server(vec![
            ServerAction::Raw(make_status(429, "Retry-After: 0\r\n")),
            ServerAction::Raw(make_status(500, "")),
            ServerAction::Raw(make_status(400, "")),
            ServerAction::Raw(make_status(
                307,
                &format!("Location: {second_target}\r\n"),
            )),
            ServerAction::Raw(make_status(
                308,
                &format!("Location: {second_target}\r\n"),
            )),
        ]);

        let req = sample_req(first.base_url.clone());
        let cancel = CancelToken::new();
        for expected_status in [429, 500, 400, 307, 308] {
            let err = send_isolated_oneshot(&req, &cancel, || Ok::<(), ()>(()))
                .await
                .expect_err("non-200 must reject");
            assert_eq!(
                err,
                IsolatedOneShotError::Rejected {
                    status: expected_status
                }
            );
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(first.count.load(Ordering::SeqCst), 5);
        assert_eq!(
            second.count.load(Ordering::SeqCst),
            0,
            "redirect target must receive 0 POSTs"
        );
        // Counter-proof: unscripted persistent listener stays alive and counts two direct POSTs as 2.
        let second_req = sample_req(second.base_url.clone());
        let _ =
            send_isolated_oneshot(&second_req, &cancel, || Ok::<(), ()>(()))
                .await;
        let _ =
            send_isolated_oneshot(&second_req, &cancel, || Ok::<(), ()>(()))
                .await;
        assert_eq!(
            second.count.load(Ordering::SeqCst),
            2,
            "persistent listener must catch extra unscripted POSTs"
        );
    }

    #[tokio::test]
    async fn oneshot_disconnect_incomplete_sse_timeout_and_precancel() {
        let partial_sse_body =
            "data: {\"choices\":[{\"delta\":{\"content\":\"HALF\"}}]}\n\n";
        let partial_sse = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            partial_sse_body.len(),
            partial_sse_body
        )
        .into_bytes();
        let headers_drop = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"partial".to_vec();
        let server = spawn_mock_server(vec![
            ServerAction::Raw(partial_sse),
            ServerAction::HeadersThenDrop(headers_drop),
            ServerAction::Hang(Duration::from_millis(600)),
        ]);

        let mut req = sample_req(server.base_url.clone());
        req.timeout = Duration::from_millis(200);

        // Pre-cancelled before gate -> 0 POST.
        let precancel = CancelToken::new();
        precancel.cancel();
        let err = send_isolated_oneshot(&req, &precancel, || Ok::<(), ()>(()))
            .await
            .expect_err("precancel");
        assert_eq!(err, IsolatedOneShotError::CancelledBeforeGate);
        assert_eq!(server.count.load(Ordering::SeqCst), 0);

        // Gate rejected -> 0 POST.
        let cancel = CancelToken::new();
        let err = send_isolated_oneshot(&req, &cancel, || Err("stale_epoch"))
            .await
            .expect_err("gate rejected");
        assert_eq!(err, IsolatedOneShotError::GateRejected("stale_epoch"));
        assert_eq!(server.count.load(Ordering::SeqCst), 0);

        // Incomplete SSE without [DONE] -> Uncertain.
        let err = send_isolated_oneshot(&req, &cancel, || Ok::<(), ()>(()))
            .await
            .expect_err("incomplete sse");
        assert!(matches!(err, IsolatedOneShotError::Uncertain(_)), "{err:?}");

        // Headers then TCP drop -> Uncertain.
        let err = send_isolated_oneshot(&req, &cancel, || Ok::<(), ()>(()))
            .await
            .expect_err("headers drop");
        assert!(matches!(err, IsolatedOneShotError::Uncertain(_)), "{err:?}");

        // Timeout -> Uncertain, 0 retry.
        let err = send_isolated_oneshot(&req, &cancel, || Ok::<(), ()>(()))
            .await
            .expect_err("timeout");
        assert_eq!(err, IsolatedOneShotError::Uncertain("timeout"));

        assert_eq!(server.count.load(Ordering::SeqCst), 3);
    }
}
