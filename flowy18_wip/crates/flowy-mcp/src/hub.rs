//! [`McpHub`]: runs one supervised connection per enabled server and keeps
//! the host's provider registry in sync with each server's tool list.

use std::sync::{Arc, Mutex, PoisonError};

use flowy_agent_core::tools::ToolProvider;
use tokio_util::sync::CancellationToken;

use crate::config::{McpConfig, McpServerConfig, McpTransport};
use crate::connection::{
    Connector, McpServerStatus, ServerConnection, StatusChanged,
    ToolListSnapshot, ToolsChanged, spawn_supervisor,
};
use crate::provider::McpServerProvider;
use crate::stdio::stdio_connector;

/// Host side of provider registration (implemented by `flowy-agent`).
pub trait ProviderSink: Send + Sync {
    fn register(&self, provider: Arc<dyn ToolProvider>);
    fn unregister(&self, provider_id: &str);

    fn status_changed(&self, _server: &str, _status: &McpServerStatus) {}
}

/// Builds a [`Connector`] for a server config. Tests substitute in-process
/// transports.
pub type ConnectorFactory =
    Arc<dyn Fn(&McpServerConfig) -> Connector + Send + Sync>;

struct RunningServer {
    config: McpServerConfig,
    connection: Arc<ServerConnection>,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

pub struct McpHub {
    runtime: tokio::runtime::Handle,
    sink: Arc<dyn ProviderSink>,
    connectors: ConnectorFactory,
    servers: Mutex<Vec<RunningServer>>,
}

impl std::fmt::Debug for McpHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpHub")
            .field("servers", &self.statuses())
            .finish_non_exhaustive()
    }
}

/// Production connector selection.
#[must_use]
pub fn default_connectors() -> ConnectorFactory {
    Arc::new(|config: &McpServerConfig| match &config.transport {
        McpTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => stdio_connector(
            command.clone(),
            args.clone(),
            env.clone(),
            cwd.clone(),
        ),
    })
}

impl McpHub {
    #[must_use]
    pub fn new(
        runtime: tokio::runtime::Handle,
        sink: Arc<dyn ProviderSink>,
        connectors: ConnectorFactory,
    ) -> Self {
        Self {
            runtime,
            sink,
            connectors,
            servers: Mutex::new(Vec::new()),
        }
    }

    /// Replace the running set with `config`'s enabled servers. Servers whose
    /// config is unchanged keep their connection.
    pub fn apply(&self, config: &McpConfig) {
        let wanted: Vec<McpServerConfig> =
            config.enabled_servers().cloned().collect();
        let mut servers =
            self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        let mut kept = Vec::new();
        for running in servers.drain(..) {
            if wanted.contains(&running.config) {
                kept.push(running);
            } else {
                self.stop_server(running);
            }
        }
        for server in wanted {
            if kept.iter().any(|r| r.config.name == server.name) {
                continue;
            }
            kept.push(self.start_server(server));
        }
        *servers = kept;
    }

    /// Stop every server and unregister its provider.
    pub fn shutdown(&self) {
        let drained: Vec<RunningServer> = self
            .servers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
            .collect();
        for running in drained {
            self.stop_server(running);
        }
    }

    #[must_use]
    pub fn statuses(&self) -> Vec<(String, McpServerStatus)> {
        self.servers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|r| (r.config.name.clone(), r.connection.status()))
            .collect()
    }

    fn start_server(&self, config: McpServerConfig) -> RunningServer {
        let connection = ServerConnection::new(config.name.clone());
        let cancel = CancellationToken::new();
        let sink = Arc::clone(&self.sink);
        let provider_config = config.clone();
        let provider_connection = Arc::clone(&connection);
        let guard = cancel.clone();
        let on_tools: ToolsChanged =
            Arc::new(move |snapshot: ToolListSnapshot| {
                if guard.is_cancelled() {
                    return;
                }
                let provider = McpServerProvider::new(
                    &provider_config,
                    Arc::clone(&provider_connection),
                    &snapshot,
                );
                sink.register(Arc::new(provider));
            });
        let connector = (self.connectors)(&config);
        let status_sink = Arc::clone(&self.sink);
        let status_server = config.name.clone();
        let on_status: StatusChanged = Arc::new(move |status| {
            status_sink.status_changed(&status_server, &status);
        });
        let task = spawn_supervisor(
            &self.runtime,
            Arc::clone(&connection),
            connector,
            on_tools,
            on_status,
            cancel.clone(),
        );
        RunningServer {
            config,
            connection,
            cancel,
            task,
        }
    }

    fn stop_server(&self, running: RunningServer) {
        running.cancel.cancel();
        self.sink.unregister(&running.config.provider_id());
        // The supervisor shuts the session down itself; dropping the handle
        // detaches it so `apply` never blocks the caller.
        drop(running.task);
    }
}

impl Drop for McpHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}
