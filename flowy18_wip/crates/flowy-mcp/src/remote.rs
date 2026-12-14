//! Minimal remote MCP client over Streamable HTTP (POST only).
//!
//! Built for the built-in web tools, not for mounting arbitrary servers. A
//! remote server's raw tools are never exposed to the model. Scope is
//! `tools/list` and `tools/call`.
//!
//! * **Profile**: [`Handshake::None`] sends bare JSON-RPC requests (measured
//!   against Parallel on 2026-12-02: no `initialize`, no session needed).
//!   [`Handshake::Initialize`] is the legacy flow (`initialize`, then
//!   `notifications/initialized`, then `Mcp-Session-Id` on every request) and
//!   is only used for endpoints that still require it.
//! * **Responses**: `application/json` and `text/event-stream` are both
//!   accepted. An SSE stream is closed as soon as the matching response
//!   arrives.
//! * **Cancellation**: dropping the request future aborts the request or
//!   closes the response stream. No `notifications/cancelled` is sent.
//! * **Limits**: the total body is capped while streaming. reqwest is built
//!   without gzip here and sends no `Accept-Encoding`, so the cap applies to
//!   decoded bytes.
//! * **Errors** carry static categories and HTTP status codes only, never the
//!   URL, the query, or server-provided text.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use reqwest::header::{ACCEPT, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use flowy_agent_core::types::CancelToken;

const HEADER_SESSION_ID: &str = "mcp-session-id";
const HEADER_PROTOCOL_VERSION: &str = "mcp-protocol-version";

/// Protocol version offered by the legacy `initialize` flow.
pub const LEGACY_PROTOCOL_VERSION: &str = "2025-06-18";
/// Default cap for one response body (decoded bytes).
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How an endpoint wants to be talked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Handshake {
    /// Bare requests, no session state.
    #[default]
    None,
    /// Legacy `initialize` + `notifications/initialized` + `Mcp-Session-Id`.
    Initialize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProfile {
    pub handshake: Handshake,
    pub max_response_bytes: usize,
}

impl Default for RemoteProfile {
    fn default() -> Self {
        Self {
            handshake: Handshake::None,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

impl RemoteProfile {
    /// Profile for endpoints that need the legacy session flow.
    #[must_use]
    pub const fn legacy_session() -> Self {
        Self {
            handshake: Handshake::Initialize,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

/// Transport-level failure. Every variant is free of user data.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("remote MCP request timed out")]
    Timeout,
    #[error("remote MCP request cancelled")]
    Cancelled,
    #[error("remote MCP rate limited")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("remote MCP HTTP status {0}")]
    HttpStatus(u16),
    /// The server forgot our session (HTTP 404 with a session id). Handled
    /// internally by rebuilding once; surfaces as `HttpStatus(404)` if the
    /// retry fails the same way.
    #[error("remote MCP session expired")]
    SessionExpired,
    #[error("remote MCP protocol error: {0}")]
    Protocol(&'static str),
    /// JSON-RPC error object; only the numeric code is kept.
    #[error("remote MCP JSON-RPC error {code}")]
    Rpc { code: i64 },
    #[error("remote MCP response not parseable: {0}")]
    Parse(&'static str),
    #[error("remote MCP response exceeds the size limit")]
    TooLarge,
    #[error("remote MCP transport error: {0}")]
    Transport(&'static str),
}

impl RemoteError {
    /// Stable low-cardinality label for logs and metrics.
    #[must_use]
    pub const fn category(&self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::RateLimited { .. } => "rate_limited",
            Self::HttpStatus(_) | Self::SessionExpired => "http_status",
            Self::Protocol(_) | Self::Rpc { .. } => "protocol",
            Self::Parse(_) => "parse",
            Self::TooLarge => "too_large",
            Self::Transport(_) => "transport",
        }
    }
}

/// One entry of `tools/list`.
#[derive(Debug, Clone, Deserialize)]
pub struct RemoteTool {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "inputSchema")]
    pub input_schema: Value,
}

/// Decoded `tools/call` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallToolOutput {
    pub is_error: bool,
    /// `structuredContent`, when the server sent it.
    pub structured: Option<Value>,
    /// Every `text` content block, in order.
    pub text: Vec<String>,
}

impl CallToolOutput {
    fn from_result(result: &Value) -> Result<Self, RemoteError> {
        if !result.is_object() {
            return Err(RemoteError::Protocol(
                "tools/call result is not an object",
            ));
        }
        let text = result.get("content").and_then(Value::as_array).map_or_else(
            Vec::new,
            |blocks| {
                blocks
                    .iter()
                    .filter(|block| {
                        block.get("type").and_then(Value::as_str)
                            == Some("text")
                    })
                    .filter_map(|block| {
                        block.get("text").and_then(Value::as_str)
                    })
                    .map(str::to_owned)
                    .collect()
            },
        );
        Ok(Self {
            is_error: result
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            structured: result
                .get("structuredContent")
                .filter(|value| !value.is_null())
                .cloned(),
            text,
        })
    }
}

#[derive(Debug, Default)]
struct SessionState {
    initialized: bool,
    session_id: Option<String>,
    protocol_version: Option<String>,
}

impl SessionState {
    fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            session_id: self.session_id.clone(),
            protocol_version: self.protocol_version.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SessionSnapshot {
    session_id: Option<String>,
    protocol_version: Option<String>,
}

struct Posted {
    message: Option<Value>,
    session_id: Option<String>,
}

#[derive(Debug)]
pub struct RemoteMcpClient {
    http: Client,
    url: String,
    profile: RemoteProfile,
    next_id: AtomicU64,
    session: Mutex<SessionState>,
}

impl RemoteMcpClient {
    /// Client using the shared Flowy proxy detection. Redirects are never
    /// followed: an MCP endpoint that redirects is treated as an error.
    pub fn new(
        url: impl Into<String>,
        profile: RemoteProfile,
    ) -> Result<Self, RemoteError> {
        let builder = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("flowy-mcp/", env!("CARGO_PKG_VERSION")));
        let http = flowy_net::configure_async(builder)
            .build()
            .map_err(|_| RemoteError::Transport("client_build"))?;
        Ok(Self::with_http_client(http, url, profile))
    }

    /// Use a caller-built client (tests bypass system proxies this way).
    pub fn with_http_client(
        http: Client,
        url: impl Into<String>,
        profile: RemoteProfile,
    ) -> Self {
        Self {
            http,
            url: url.into(),
            profile,
            next_id: AtomicU64::new(1),
            session: Mutex::new(SessionState::default()),
        }
    }

    /// `tools/list` (first page only; the search endpoints do not paginate).
    pub async fn list_tools(
        &self,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Vec<RemoteTool>, RemoteError> {
        let result = self
            .request("tools/list", &json!({}), deadline, cancel)
            .await?;
        let tools = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or(RemoteError::Protocol("tools/list result has no tools"))?;
        tools
            .iter()
            .map(|tool| {
                serde_json::from_value::<RemoteTool>(tool.clone())
                    .map_err(|_| RemoteError::Protocol("malformed tool entry"))
            })
            .collect()
    }

    /// `tools/call`. `deadline` bounds the whole call including any
    /// handshake and one session rebuild.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<CallToolOutput, RemoteError> {
        let params = json!({ "name": name, "arguments": arguments });
        let result = self
            .request("tools/call", &params, deadline, cancel)
            .await?;
        CallToolOutput::from_result(&result)
    }

    async fn request(
        &self,
        method: &str,
        params: &Value,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Value, RemoteError> {
        let started = Instant::now();
        let safe_url = flowy_net::sanitize_url_for_log(&self.url);
        let outcome = if cancel.is_cancelled() {
            Err(RemoteError::Cancelled)
        } else {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                Err(RemoteError::Timeout)
            } else {
                tokio::select! {
                    () = cancel.cancelled() => Err(RemoteError::Cancelled),
                    outcome = tokio::time::timeout(
                        remaining,
                        self.request_with_rebuild(method, params),
                    ) => outcome.unwrap_or(Err(RemoteError::Timeout)),
                }
            }
        };
        let duration_ms =
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match &outcome {
            Ok(_) => {
                tracing::debug!(
                    target: "flowy.mcp",
                    method,
                    url = %safe_url,
                    duration_ms,
                    "remote MCP request completed"
                );
            }
            Err(RemoteError::Cancelled) => {
                tracing::debug!(
                    target: "flowy.mcp",
                    method,
                    url = %safe_url,
                    duration_ms,
                    "remote MCP request cancelled"
                );
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.mcp",
                    method,
                    url = %safe_url,
                    duration_ms,
                    error = %error,
                    "remote MCP request failed"
                );
            }
        }
        outcome
    }

    /// One attempt, plus exactly one retry after the server drops our session.
    async fn request_with_rebuild(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<Value, RemoteError> {
        match self.request_once(method, params).await {
            Err(RemoteError::SessionExpired) => {
                tracing::info!(
                    target: "flowy.mcp",
                    method,
                    url = %flowy_net::sanitize_url_for_log(&self.url),
                    "remote MCP session expired; rebuilding session and retrying once"
                );
                *self.session.lock().await = SessionState::default();
                match self.request_once(method, params).await {
                    Err(RemoteError::SessionExpired) => {
                        Err(RemoteError::HttpStatus(404))
                    }
                    other => other,
                }
            }
            other => other,
        }
    }

    async fn request_once(
        &self,
        method: &str,
        params: &Value,
    ) -> Result<Value, RemoteError> {
        let snapshot = if self.profile.handshake == Handshake::Initialize {
            self.ensure_initialized().await?
        } else {
            SessionSnapshot::default()
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let message = self
            .post(&body, Some(id), &snapshot)
            .await?
            .message
            .ok_or(RemoteError::Protocol("empty response"))?;
        extract_result(message)
    }

    /// Run the legacy handshake once; returns the session to use.
    async fn ensure_initialized(&self) -> Result<SessionSnapshot, RemoteError> {
        let mut state = self.session.lock().await;
        if state.initialized {
            return Ok(state.snapshot());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": LEGACY_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {
                    "name": "flowy",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            },
        });
        let posted = self
            .post(&body, Some(id), &SessionSnapshot::default())
            .await?;
        let result = extract_result(
            posted
                .message
                .ok_or(RemoteError::Protocol("empty initialize response"))?,
        )?;
        state.protocol_version = Some(
            result
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(LEGACY_PROTOCOL_VERSION)
                .to_owned(),
        );
        state.session_id = posted.session_id;
        let notice = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
        });
        self.post(&notice, None, &state.snapshot()).await?;
        state.initialized = true;
        Ok(state.snapshot())
    }

    /// POST one JSON-RPC message. With `expect_id`, wait for the matching
    /// response; without it the message is a notification.
    async fn post(
        &self,
        body: &Value,
        expect_id: Option<u64>,
        session: &SessionSnapshot,
    ) -> Result<Posted, RemoteError> {
        let mut request = self
            .http
            .post(&self.url)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(body.to_string());
        if let Some(version) = &session.protocol_version {
            request = request.header(HEADER_PROTOCOL_VERSION, version);
        }
        if let Some(id) = &session.session_id {
            request = request.header(HEADER_SESSION_ID, id);
        }
        let started = Instant::now();
        let mut response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                let duration_ms = u64::try_from(started.elapsed().as_millis())
                    .unwrap_or(u64::MAX);
                tracing::warn!(
                    target: "flowy.mcp",
                    url = %flowy_net::sanitize_url_for_log(&self.url),
                    duration_ms,
                    is_timeout = error.is_timeout(),
                    is_connect = error.is_connect(),
                    error = %error,
                    "remote MCP HTTP transport error"
                );
                return Err(classify(&error));
            }
        };
        let status = response.status();
        // Stateless endpoints hand out a fresh, unused session id on every
        // reply (Parallel does); only the legacy profile keeps it.
        let session_id = if self.profile.handshake == Handshake::Initialize {
            response
                .headers()
                .get(HEADER_SESSION_ID)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        } else {
            None
        };
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after_secs = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok());
            return Err(RemoteError::RateLimited { retry_after_secs });
        }
        if status == StatusCode::NOT_FOUND && session.session_id.is_some() {
            return Err(RemoteError::SessionExpired);
        }
        if !status.is_success() {
            return Err(RemoteError::HttpStatus(status.as_u16()));
        }
        let Some(expect_id) = expect_id else {
            return Ok(Posted {
                message: None,
                session_id,
            });
        };
        if status == StatusCode::ACCEPTED {
            return Err(RemoteError::Protocol("accepted without a response"));
        }
        let max = self.profile.max_response_bytes;
        if response
            .content_length()
            .is_some_and(|len| usize::try_from(len).unwrap_or(usize::MAX) > max)
        {
            return Err(RemoteError::TooLarge);
        }
        let is_sse = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value.to_ascii_lowercase().contains("text/event-stream")
            });
        let message = if is_sse {
            read_sse(&mut response, expect_id, max).await?
        } else {
            read_json(&mut response, expect_id, max).await?
        };
        Ok(Posted {
            message: Some(message),
            session_id,
        })
    }
}

fn classify(error: &reqwest::Error) -> RemoteError {
    if error.is_timeout() {
        RemoteError::Timeout
    } else if error.is_connect() {
        RemoteError::Transport("connect")
    } else if error.is_body() || error.is_decode() {
        RemoteError::Transport("body")
    } else if error.is_request() {
        RemoteError::Transport("request")
    } else {
        RemoteError::Transport("other")
    }
}

async fn read_json(
    response: &mut Response,
    expect_id: u64,
    max: usize,
) -> Result<Value, RemoteError> {
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) =
        response.chunk().await.map_err(|error| classify(&error))?
    {
        if buf.len().saturating_add(chunk.len()) > max {
            return Err(RemoteError::TooLarge);
        }
        buf.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&buf)
        .map_err(|_| RemoteError::Parse("invalid JSON body"))?;
    pick_response(value, expect_id)
        .ok_or(RemoteError::Protocol("no response for request id"))
}

/// Read an SSE stream until the response for `expect_id` shows up, then
/// return; dropping the response closes the stream.
async fn read_sse(
    response: &mut Response,
    expect_id: u64,
    max: usize,
) -> Result<Value, RemoteError> {
    let mut parser = SseParser::default();
    let mut total = 0_usize;
    let mut saw_unparsable = false;
    while let Some(chunk) =
        response.chunk().await.map_err(|error| classify(&error))?
    {
        total = total.saturating_add(chunk.len());
        if total > max {
            return Err(RemoteError::TooLarge);
        }
        for data in parser.push(&chunk) {
            let Ok(value) = serde_json::from_str::<Value>(&data) else {
                saw_unparsable = true;
                continue;
            };
            if let Some(message) = pick_response(value, expect_id) {
                return Ok(message);
            }
        }
    }
    Err(if saw_unparsable {
        RemoteError::Parse("invalid SSE event")
    } else {
        RemoteError::Protocol("stream ended without a response")
    })
}

fn is_response_for(value: &Value, id: u64) -> bool {
    value.get("id").and_then(Value::as_u64) == Some(id)
        && (value.get("result").is_some() || value.get("error").is_some())
}

/// The JSON-RPC response for `id`, from a single message or a batch.
fn pick_response(value: Value, id: u64) -> Option<Value> {
    match value {
        Value::Array(items) => {
            items.into_iter().find(|item| is_response_for(item, id))
        }
        other if is_response_for(&other, id) => Some(other),
        _ => None,
    }
}

fn extract_result(mut message: Value) -> Result<Value, RemoteError> {
    if let Some(error) = message.get("error") {
        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
        return Err(RemoteError::Rpc { code });
    }
    message
        .get_mut("result")
        .map(Value::take)
        .ok_or(RemoteError::Protocol("response has no result"))
}

/// Incremental `text/event-stream` parser; yields the `data` payload of each
/// complete event. Chunk boundaries may fall anywhere, including inside a
/// UTF-8 sequence.
#[derive(Debug, Default)]
struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some((end, delimiter)) = find_event_end(&self.buf) {
            let raw: Vec<u8> =
                self.buf.drain(..end + delimiter).take(end).collect();
            if let Some(data) = event_data(&String::from_utf8_lossy(&raw)) {
                out.push(data);
            }
        }
        out
    }
}

/// Offset of the first blank line and the length of its delimiter.
fn find_event_end(buf: &[u8]) -> Option<(usize, usize)> {
    (0..buf.len()).find_map(|index| {
        let rest = &buf[index..];
        if rest.starts_with(b"\r\n\r\n") {
            Some((index, 4))
        } else if rest.starts_with(b"\n\n") {
            Some((index, 2))
        } else {
            None
        }
    })
}

fn event_data(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|rest| rest.strip_prefix(' ').unwrap_or(rest))
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex as StdMutex};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    const TOOLS_LIST_FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../flowy-agent/tests/fixtures/web_tools/parallel/tools_list.json"
    ));

    struct Req {
        headers: Vec<(String, String)>,
        body: String,
    }

    impl Req {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        }

        fn json(&self) -> Value {
            serde_json::from_str(&self.body).unwrap_or(Value::Null)
        }
    }

    enum Reply {
        Raw(String),
        /// Send these bytes, then keep the connection open.
        RawThenStall(String),
    }

    fn http(status: &str, headers: &[(&str, &str)], body: &str) -> String {
        let extra =
            headers.iter().fold(String::new(), |mut acc, (key, value)| {
                acc.push_str(key);
                acc.push_str(": ");
                acc.push_str(value);
                acc.push_str("\r\n");
                acc
            });
        format!(
            "HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn json_reply(value: &Value) -> Reply {
        Reply::Raw(http(
            "200 OK",
            &[("Content-Type", "application/json")],
            &value.to_string(),
        ))
    }

    const SSE_HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

    fn sse_event(value: &Value) -> String {
        format!("event: message\ndata: {value}\n\n")
    }

    fn rpc_ok(id: &Value, result: &Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    async fn read_request(stream: &mut TcpStream) -> Option<Req> {
        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0_u8; 4096];
        let header_end = loop {
            if let Some(pos) =
                buf.windows(4).position(|window| window == b"\r\n\r\n")
            {
                break pos;
            }
            let read = stream.read(&mut tmp).await.ok()?;
            if read == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..read]);
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let headers: Vec<(String, String)> = head
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| {
                (key.trim().to_ascii_lowercase(), value.trim().to_owned())
            })
            .collect();
        let length = headers
            .iter()
            .find(|(key, _)| key == "content-length")
            .and_then(|(_, value)| value.parse::<usize>().ok())
            .unwrap_or(0);
        let body_start = header_end + 4;
        while buf.len() < body_start + length {
            let read = stream.read(&mut tmp).await.ok()?;
            if read == 0 {
                return None;
            }
            buf.extend_from_slice(&tmp[..read]);
        }
        let body =
            String::from_utf8_lossy(&buf[body_start..body_start + length])
                .into_owned();
        Some(Req { headers, body })
    }

    async fn spawn_server(
        handler: impl Fn(&Req) -> Reply + Send + Sync + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let Some(req) = read_request(&mut stream).await else {
                        return;
                    };
                    match handler(&req) {
                        Reply::Raw(raw) => {
                            let _ = stream.write_all(raw.as_bytes()).await;
                            let _ = stream.shutdown().await;
                        }
                        Reply::RawThenStall(raw) => {
                            let _ = stream.write_all(raw.as_bytes()).await;
                            let _ = stream.flush().await;
                            tokio::time::sleep(Duration::from_secs(30)).await;
                        }
                    }
                });
            }
        });
        format!("http://{addr}/mcp")
    }

    fn client(url: &str, profile: RemoteProfile) -> RemoteMcpClient {
        let http = Client::builder().no_proxy().build().unwrap();
        RemoteMcpClient::with_http_client(http, url, profile)
    }

    fn deadline(millis: u64) -> Instant {
        Instant::now() + Duration::from_millis(millis)
    }

    fn search_args() -> Value {
        json!({ "objective": "o", "search_queries": ["SECRET-MARKER"] })
    }

    #[tokio::test]
    async fn lists_tools_from_sse_without_handshake() {
        let fixture = TOOLS_LIST_FIXTURE.trim_start_matches('\u{feff}').trim();
        let seen = Arc::new(StdMutex::new(Vec::<(String, bool)>::new()));
        let log = Arc::clone(&seen);
        let reply = format!("{SSE_HEAD}event: message\ndata: {fixture}\n\n");
        let url = spawn_server(move |req| {
            let method = req.json()["method"].as_str().unwrap_or("").to_owned();
            let has_session = req.header(HEADER_SESSION_ID).is_some();
            log.lock().unwrap().push((method, has_session));
            Reply::Raw(reply.clone())
        })
        .await;
        let tools = client(&url, RemoteProfile::default())
            .list_tools(deadline(5_000), &CancelToken::new())
            .await
            .unwrap();
        let search = tools.iter().find(|tool| tool.name == "web_search");
        let required = search
            .and_then(|tool| tool.input_schema.get("required"))
            .and_then(Value::as_array)
            .map(|items| {
                items.iter().filter_map(Value::as_str).collect::<Vec<_>>()
            });
        assert_eq!(required, Some(vec!["objective", "search_queries"]));
        // Bare request: exactly one POST, no handshake, no session header.
        assert_eq!(
            *seen.lock().unwrap(),
            vec![("tools/list".to_owned(), false)]
        );
    }

    #[tokio::test]
    async fn call_tool_decodes_json_response() {
        let url = spawn_server(|req| {
            let body = req.json();
            assert_eq!(body["method"], "tools/call");
            assert_eq!(body["params"]["name"], "web_search");
            json_reply(&rpc_ok(
                &body["id"],
                &json!({
                    "content": [{ "type": "text", "text": "{}" }],
                    "structuredContent": { "results": [] },
                    "isError": false,
                }),
            ))
        })
        .await;
        let out = client(&url, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap();
        assert!(!out.is_error);
        assert_eq!(out.structured, Some(json!({ "results": [] })));
        assert_eq!(out.text, vec!["{}".to_owned()]);
    }

    #[tokio::test]
    async fn call_tool_reports_text_only_error_results() {
        let url = spawn_server(|req| {
            json_reply(&rpc_ok(
                &req.json()["id"],
                &json!({ "content": [{ "type": "text", "text": "boom" }], "isError": true }),
            ))
        })
        .await;
        let out = client(&url, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap();
        assert!(out.is_error);
        assert_eq!(out.structured, None);
        assert_eq!(out.text, vec!["boom".to_owned()]);
    }

    #[tokio::test]
    async fn sse_skips_notifications_and_returns_before_stream_closes() {
        let url = spawn_server(|req| {
            let id = req.json()["id"].clone();
            let progress = json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": {} });
            Reply::RawThenStall(format!(
                "{SSE_HEAD}{}{}",
                sse_event(&progress),
                sse_event(&rpc_ok(&id, &json!({ "content": [] })))
            ))
        })
        .await;
        let started = Instant::now();
        let out = client(&url, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(10_000),
                &CancelToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(out.text, Vec::<String>::new());
        // The server keeps the stream open for 30s; we must not wait for it.
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn times_out_when_server_stalls() {
        let url = spawn_server(|_| Reply::RawThenStall(String::new())).await;
        let err = client(&url, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(200),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::Timeout);
    }

    #[tokio::test]
    async fn expired_deadline_fails_without_a_request() {
        let err = client("http://127.0.0.1:1/mcp", RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                Instant::now(),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::Timeout);
    }

    #[tokio::test]
    async fn cancel_closes_an_open_stream() {
        let url = spawn_server(|_| {
            let progress = json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": {} });
            Reply::RawThenStall(format!("{SSE_HEAD}{}", sse_event(&progress)))
        })
        .await;
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            trigger.cancel();
        });
        let started = Instant::now();
        let err = client(&url, RemoteProfile::default())
            .call_tool("web_search", search_args(), deadline(10_000), &cancel)
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::Cancelled);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn already_cancelled_token_short_circuits() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let err = client("http://127.0.0.1:1/mcp", RemoteProfile::default())
            .call_tool("web_search", search_args(), deadline(5_000), &cancel)
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::Cancelled);
    }

    #[tokio::test]
    async fn maps_429_with_retry_after_and_5xx() {
        let limited = spawn_server(|_| {
            Reply::Raw(http(
                "429 Too Many Requests",
                &[("Retry-After", "7")],
                "",
            ))
        })
        .await;
        let err = client(&limited, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            err,
            RemoteError::RateLimited {
                retry_after_secs: Some(7)
            }
        );

        let broken = spawn_server(|_| {
            Reply::Raw(http(
                "503 Service Unavailable",
                &[],
                "upstream says SECRET-MARKER",
            ))
        })
        .await;
        let err = client(&broken, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::HttpStatus(503));
    }

    #[tokio::test]
    async fn rejects_oversized_json_and_sse_bodies() {
        let profile = RemoteProfile {
            max_response_bytes: 1024,
            ..RemoteProfile::default()
        };
        let big = "x".repeat(4096);
        let json_url = spawn_server({
            let big = big.clone();
            move |_| {
                Reply::Raw(http(
                    "200 OK",
                    &[("Content-Type", "application/json")],
                    &big,
                ))
            }
        })
        .await;
        let err = client(&json_url, profile.clone())
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::TooLarge);

        // No Content-Length: the cap must hold while streaming.
        let sse_url = spawn_server(move |_| {
            Reply::Raw(format!("{SSE_HEAD}event: message\ndata: {big}\n\n"))
        })
        .await;
        let err = client(&sse_url, profile)
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::TooLarge);
    }

    #[tokio::test]
    async fn reports_parse_and_rpc_errors() {
        let garbage = spawn_server(|_| {
            Reply::Raw(http(
                "200 OK",
                &[("Content-Type", "application/json")],
                "not json{",
            ))
        })
        .await;
        let err = client(&garbage, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RemoteError::Parse(_)));

        let rpc = spawn_server(|req| {
            json_reply(&json!({
                "jsonrpc": "2.0",
                "id": req.json()["id"],
                "error": { "code": -32602, "message": "bad SECRET-MARKER" },
            }))
        })
        .await;
        let err = client(&rpc, RemoteProfile::default())
            .call_tool(
                "web_search",
                search_args(),
                deadline(5_000),
                &CancelToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(err, RemoteError::Rpc { code: -32602 });
    }

    #[tokio::test]
    async fn legacy_profile_handshakes_and_rebuilds_an_expired_session() {
        use std::sync::atomic::{AtomicBool, AtomicU32};
        // Number of `initialize` calls, and whether the 404 was already served.
        let inits = Arc::new(AtomicU32::new(0));
        let server_inits = Arc::clone(&inits);
        let expired = AtomicBool::new(false);
        let url = spawn_server(move |req| {
            let body = req.json();
            let method = body["method"].as_str().unwrap_or("").to_owned();
            match method.as_str() {
                "initialize" => {
                    let count = server_inits.fetch_add(1, Ordering::SeqCst) + 1;
                    let session = format!("s{count}");
                    Reply::Raw(http(
                        "200 OK",
                        &[
                            ("Content-Type", "application/json"),
                            ("Mcp-Session-Id", &session),
                        ],
                        &rpc_ok(
                            &body["id"],
                            &json!({ "protocolVersion": "2025-06-18" }),
                        )
                        .to_string(),
                    ))
                }
                "notifications/initialized" => {
                    Reply::Raw(http("202 Accepted", &[], ""))
                }
                "tools/list" => {
                    let session =
                        req.header(HEADER_SESSION_ID).unwrap_or("").to_owned();
                    if session == "s1" && !expired.swap(true, Ordering::SeqCst)
                    {
                        return Reply::Raw(http("404 Not Found", &[], ""));
                    }
                    if session
                        != format!("s{}", server_inits.load(Ordering::SeqCst))
                        || req.header(HEADER_PROTOCOL_VERSION)
                            != Some("2025-06-18")
                    {
                        return Reply::Raw(http("400 Bad Request", &[], ""));
                    }
                    json_reply(&rpc_ok(
                        &body["id"],
                        &json!({ "tools": [{ "name": "web_search" }] }),
                    ))
                }
                _ => Reply::Raw(http("400 Bad Request", &[], "")),
            }
        })
        .await;
        let tools = client(&url, RemoteProfile::legacy_session())
            .list_tools(deadline(5_000), &CancelToken::new())
            .await
            .unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "web_search");
        assert_eq!(
            inits.load(Ordering::SeqCst),
            2,
            "expired session must trigger exactly one re-initialize"
        );
    }

    #[tokio::test]
    async fn errors_never_carry_query_or_url() {
        let refused = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            drop(listener);
            format!("http://{addr}/mcp")
        };
        let broken = spawn_server(|_| {
            Reply::Raw(http("503 Service Unavailable", &[], "SECRET-MARKER"))
        })
        .await;
        for url in [refused, broken] {
            let err = client(&url, RemoteProfile::default())
                .call_tool(
                    "web_search",
                    search_args(),
                    deadline(5_000),
                    &CancelToken::new(),
                )
                .await
                .unwrap_err();
            let text = format!("{err} {err:?}");
            assert!(!text.contains("SECRET-MARKER"), "{text}");
            assert!(!text.contains("127.0.0.1"), "{text}");
        }
    }

    #[test]
    fn sse_parser_handles_split_chunks_crlf_and_multibyte() {
        let mut parser = SseParser::default();
        let event =
            "event: message\r\ndata: {\"a\":\"你好\"}\r\n\r\n".as_bytes();
        let (first, second) = event.split_at(event.len() - 9);
        assert_eq!(parser.push(first), Vec::<String>::new());
        assert_eq!(parser.push(second), vec!["{\"a\":\"你好\"}".to_owned()]);
        // Comments and events without data yield nothing; two events in one chunk.
        let out = parser.push(b": keep-alive\n\ndata: 1\n\ndata:2\n\n");
        assert_eq!(out, vec!["1".to_owned(), "2".to_owned()]);
    }
}
