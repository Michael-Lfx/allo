//! One supervised MCP client connection per configured server.
//!
//! The supervisor task owns the rmcp session: it connects, lists tools,
//! refreshes on `tools/list_changed`, and reconnects with exponential backoff.
//! Tool calls borrow the current [`Peer`] and never block on reconnection.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, Implementation,
    ProtocolVersion, ServerNotification, SubscriptionFilter, Tool,
};
use rmcp::service::{NotificationContext, RunningService};
use rmcp::{ClientHandler, Peer, RoleClient, ServiceError};
use serde_json::Value;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use flowy_agent_core::ToolExecutionResult;
use flowy_agent_core::tools::BoxFuture;
use flowy_agent_core::types::CancelToken;

use crate::mapping::{
    CODE_INVALID_ARGS, CODE_PROTOCOL, CODE_TIMEOUT, CODE_UNAVAILABLE,
    call_arguments, map_call_result, tool_list_hash,
};

const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
const LIST_TIMEOUT: Duration = Duration::from_secs(30);
const STDERR_TAIL_LINES: usize = 20;

/// User-visible lifecycle of one server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpServerStatus {
    Connecting,
    Ready { tool_count: usize },
    Failed { message: String },
    Stopped,
}

/// The tool list most recently published by a server.
#[derive(Clone, Debug)]
pub struct ToolListSnapshot {
    pub tools: Vec<Tool>,
    pub hash: String,
}

/// Receives stderr lines from a stdio server.
pub type StderrSink = Arc<dyn Fn(String) + Send + Sync>;

/// Opens one rmcp client session. Stdio is the production connector; tests
/// plug in an in-process duplex pair.
pub type Connector = Arc<
    dyn Fn(
            McpClientHandler,
            StderrSink,
        ) -> BoxFuture<
            Result<RunningService<RoleClient, McpClientHandler>, String>,
        > + Send
        + Sync,
>;

/// Called each time the published tool list changes (by hash).
pub type ToolsChanged = Arc<dyn Fn(ToolListSnapshot) + Send + Sync>;

/// Called whenever the supervised connection changes lifecycle state.
pub type StatusChanged = Arc<dyn Fn(McpServerStatus) + Send + Sync>;

/// Client-side rmcp handler: advertises Flowy and turns `list_changed`
/// notifications into a refresh signal for the supervisor.
#[derive(Clone, Debug)]
pub struct McpClientHandler {
    refresh: Arc<Notify>,
}

impl ClientHandler for McpClientHandler {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("flowy", env!("CARGO_PKG_VERSION")),
        )
    }

    async fn on_tool_list_changed(
        &self,
        _context: NotificationContext<RoleClient>,
    ) {
        self.refresh.notify_one();
    }
}

/// Shared state of one server connection.
pub struct ServerConnection {
    server: String,
    peer: RwLock<Option<Peer<RoleClient>>>,
    status: Mutex<McpServerStatus>,
    stderr_tail: Mutex<VecDeque<String>>,
    published_hash: Mutex<Option<String>>,
}

impl std::fmt::Debug for ServerConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerConnection")
            .field("server", &self.server)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ServerConnection {
    #[must_use]
    pub fn new(server: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            server: server.into(),
            peer: RwLock::new(None),
            status: Mutex::new(McpServerStatus::Connecting),
            stderr_tail: Mutex::new(VecDeque::new()),
            published_hash: Mutex::new(None),
        })
    }

    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    #[must_use]
    pub fn status(&self) -> McpServerStatus {
        lock(&self.status).clone()
    }

    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.peer
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn peer(&self) -> Option<Peer<RoleClient>> {
        self.peer
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_peer(&self, peer: Option<Peer<RoleClient>>) {
        *self.peer.write().unwrap_or_else(PoisonError::into_inner) = peer;
    }

    fn set_status(&self, status: McpServerStatus) {
        *lock(&self.status) = status;
    }

    fn push_stderr(&self, line: String) {
        let mut tail = lock(&self.stderr_tail);
        if tail.len() == STDERR_TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(line);
    }

    fn clear_stderr(&self) {
        lock(&self.stderr_tail).clear();
    }

    fn last_stderr_line(&self) -> Option<String> {
        lock(&self.stderr_tail)
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty())
            .cloned()
    }

    /// Invoke `tools/call` on the live session.
    ///
    /// Dropping the rmcp request future (on cancel or timeout) makes rmcp send
    /// `notifications/cancelled` to the server.
    pub async fn call_tool(
        &self,
        tool: &str,
        arguments: &Value,
        timeout: Duration,
        signal: CancelToken,
    ) -> ToolExecutionResult {
        let Some(peer) = self.peer() else {
            return ToolExecutionResult::error(
                CODE_UNAVAILABLE,
                format!("MCP server \"{}\" is not connected", self.server),
            );
        };
        let arguments = match call_arguments(arguments) {
            Ok(arguments) => arguments,
            Err(message) => {
                return ToolExecutionResult::error(CODE_INVALID_ARGS, message);
            }
        };
        let mut params = CallToolRequestParams::new(tool.to_owned());
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        tokio::select! {
            () = signal.cancelled() => ToolExecutionResult::error(
                "CANCELLED",
                "MCP tool call cancelled",
            ),
            outcome = tokio::time::timeout(timeout, peer.call_tool(params)) => {
                match outcome {
                    Err(_) => ToolExecutionResult::error(
                        CODE_TIMEOUT,
                        format!(
                            "MCP tool \"{tool}\" on \"{}\" timed out after {}s",
                            self.server,
                            timeout.as_secs()
                        ),
                    ),
                    Ok(Ok(result)) => map_call_result(result),
                    Ok(Err(error)) => self.map_service_error(&error),
                }
            }
        }
    }

    fn map_service_error(&self, error: &ServiceError) -> ToolExecutionResult {
        match error {
            ServiceError::TransportClosed | ServiceError::TransportSend(_) => {
                ToolExecutionResult::error(
                    CODE_UNAVAILABLE,
                    format!("MCP server \"{}\" disconnected", self.server),
                )
            }
            ServiceError::Timeout { .. } => {
                ToolExecutionResult::error(CODE_TIMEOUT, error.to_string())
            }
            ServiceError::Cancelled { .. } => {
                ToolExecutionResult::error("CANCELLED", error.to_string())
            }
            ServiceError::McpError(data) => ToolExecutionResult::error(
                CODE_PROTOCOL,
                format!("MCP error {}: {}", data.code.0, data.message),
            ),
            other => {
                ToolExecutionResult::error(CODE_PROTOCOL, other.to_string())
            }
        }
    }

    fn publish(&self, tools: Vec<Tool>, on_tools: &ToolsChanged) {
        let hash = tool_list_hash(&tools);
        self.set_status(McpServerStatus::Ready {
            tool_count: tools.len(),
        });
        {
            let mut published = lock(&self.published_hash);
            if published.as_deref() == Some(hash.as_str()) {
                return;
            }
            *published = Some(hash.clone());
        }
        on_tools(ToolListSnapshot { tools, hash });
    }
}

/// Spawn the supervisor for one server on the current Tokio runtime.
pub fn spawn_supervisor(
    runtime: &tokio::runtime::Handle,
    connection: Arc<ServerConnection>,
    connector: Connector,
    on_tools: ToolsChanged,
    on_status: StatusChanged,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    runtime.spawn(supervise(
        connection, connector, on_tools, on_status, cancel,
    ))
}

enum SessionEnd {
    Cancelled,
    Failed { message: String, was_ready: bool },
}

async fn supervise(
    connection: Arc<ServerConnection>,
    connector: Connector,
    on_tools: ToolsChanged,
    on_status: StatusChanged,
    cancel: CancellationToken,
) {
    let mut backoff = INITIAL_BACKOFF;
    while !cancel.is_cancelled() {
        let status = McpServerStatus::Connecting;
        connection.set_status(status.clone());
        on_status(status);
        let end = run_session(
            &connection,
            &connector,
            &on_tools,
            &on_status,
            &cancel,
        )
        .await;
        connection.set_peer(None);
        let SessionEnd::Failed { message, was_ready } = end else {
            break;
        };
        if was_ready {
            backoff = INITIAL_BACKOFF;
        }
        let message = match connection.last_stderr_line() {
            Some(line) => format!("{message} (stderr: {line})"),
            None => message,
        };
        tracing::warn!(
            target: "flowy.mcp",
            server = %connection.server,
            retry_in_secs = backoff.as_secs(),
            "{message}"
        );
        let status = McpServerStatus::Failed { message };
        connection.set_status(status.clone());
        on_status(status);
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
    connection.set_peer(None);
    let status = McpServerStatus::Stopped;
    connection.set_status(status.clone());
    on_status(status);
}

struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

async fn run_session(
    connection: &Arc<ServerConnection>,
    connector: &Connector,
    on_tools: &ToolsChanged,
    on_status: &StatusChanged,
    cancel: &CancellationToken,
) -> SessionEnd {
    // Keep diagnostics scoped to this connection attempt. Otherwise a later
    // failure with no stderr would incorrectly repeat an old line.
    connection.clear_stderr();
    let refresh = Arc::new(Notify::new());
    let handler = McpClientHandler {
        refresh: Arc::clone(&refresh),
    };
    let sink_target = Arc::clone(connection);
    let sink: StderrSink = Arc::new(move |line: String| {
        tracing::debug!(
            target: "flowy.mcp.stderr",
            server = %sink_target.server,
            "{line}"
        );
        sink_target.push_stderr(line);
    });
    let running = tokio::select! {
        () = cancel.cancelled() => return SessionEnd::Cancelled,
        result = connector(handler, sink) => match result {
            Ok(running) => running,
            Err(message) => {
                return SessionEnd::Failed { message, was_ready: false };
            }
        },
    };
    let peer = running.peer().clone();
    let service_cancel = running.cancellation_token();
    let _listener = AbortOnDrop(spawn_list_changed_listener(&peer, &refresh));
    let wait = running.waiting();
    tokio::pin!(wait);

    let initial = tokio::select! {
        () = cancel.cancelled() => {
            service_cancel.cancel();
            let _ = wait.await;
            return SessionEnd::Cancelled;
        }
        _ = &mut wait => {
            return SessionEnd::Failed {
                message: "MCP server closed the connection during startup".into(),
                was_ready: false,
            };
        }
        listed = tokio::time::timeout(LIST_TIMEOUT, peer.list_all_tools()) => listed,
    };
    let tools = match initial {
        Ok(Ok(tools)) => tools,
        Ok(Err(error)) => {
            service_cancel.cancel();
            let _ = wait.await;
            return SessionEnd::Failed {
                message: format!("tools/list failed: {error}"),
                was_ready: false,
            };
        }
        Err(_) => {
            service_cancel.cancel();
            let _ = wait.await;
            return SessionEnd::Failed {
                message: "tools/list timed out".into(),
                was_ready: false,
            };
        }
    };
    connection.set_peer(Some(peer.clone()));
    let tool_count = tools.len();
    connection.publish(tools, on_tools);
    on_status(McpServerStatus::Ready { tool_count });
    tracing::info!(
        target: "flowy.mcp",
        server = %connection.server,
        "MCP server connected"
    );

    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                service_cancel.cancel();
                let _ = wait.await;
                return SessionEnd::Cancelled;
            }
            _ = &mut wait => {
                return SessionEnd::Failed {
                    message: "MCP server closed the connection".into(),
                    was_ready: true,
                };
            }
            () = refresh.notified() => {
                match tokio::time::timeout(LIST_TIMEOUT, peer.list_all_tools()).await {
                    Ok(Ok(tools)) => {
                        let tool_count = tools.len();
                        connection.publish(tools, on_tools);
                        on_status(McpServerStatus::Ready { tool_count });
                    }
                    Ok(Err(error)) => tracing::warn!(
                        target: "flowy.mcp",
                        server = %connection.server,
                        "tools/list refresh failed: {error}"
                    ),
                    Err(_) => tracing::warn!(
                        target: "flowy.mcp",
                        server = %connection.server,
                        "tools/list refresh timed out"
                    ),
                }
            }
        }
    }
}

/// On `2026-07-28` sessions, list-changed notifications only arrive on a
/// `subscriptions/listen` stream; older sessions use the handler callback.
fn spawn_list_changed_listener(
    peer: &Peer<RoleClient>,
    refresh: &Arc<Notify>,
) -> Option<tokio::task::JoinHandle<()>> {
    let info = peer.peer_info()?;
    let wants_listen = info.protocol_version == ProtocolVersion::V_2026_07_28
        && info
            .capabilities
            .tools
            .as_ref()
            .and_then(|tools| tools.list_changed)
            == Some(true);
    if !wants_listen {
        return None;
    }
    let peer = peer.clone();
    let refresh = Arc::clone(refresh);
    Some(tokio::spawn(async move {
        let filter = SubscriptionFilter::builder().tools_list_changed().build();
        let mut subscription = match peer.listen(filter).await {
            Ok(subscription) => subscription,
            Err(error) => {
                tracing::debug!(
                    target: "flowy.mcp",
                    "subscriptions/listen unavailable: {error}"
                );
                return;
            }
        };
        while let Ok(Some(notification)) = subscription.next().await {
            if matches!(
                notification,
                ServerNotification::ToolListChangedNotification(_)
            ) {
                refresh.notify_one();
            }
        }
    }))
}
