//! MCP wiring: loads `<store_root>/mcp.json` and keeps one provider per
//! connected MCP server registered on the harness.

use std::path::PathBuf;
use std::sync::{Arc, Weak};

use flowy_agent_core::ToolProvider;
use flowy_mcp::{McpConfig, McpHub, McpServerStatus, ProviderSink};

use super::{AgentHandle, Harness};

/// Holds the harness weakly so background MCP supervisors never keep the
/// agent (and its runtime) alive.
struct HarnessSink(Weak<Harness>);

impl ProviderSink for HarnessSink {
    fn register(&self, provider: Arc<dyn ToolProvider>) {
        if let Some(harness) = self.0.upgrade() {
            harness.register_tool_provider(provider);
        }
    }

    fn unregister(&self, provider_id: &str) {
        if let Some(harness) = self.0.upgrade() {
            let _ = harness.unregister_tool_provider(provider_id);
        }
    }

    fn status_changed(&self, server: &str, status: &McpServerStatus) {
        if let Some(harness) = self.0.upgrade() {
            harness.state.push_update(super::AgentUpdate::McpStatus {
                server: server.to_owned(),
                status: status.clone(),
            });
        }
    }
}

impl AgentHandle {
    /// Start the MCP hub with the persisted config. Called once at boot; a
    /// broken `mcp.json` is logged and leaves MCP disabled.
    pub(super) fn start_mcp(&self) {
        let hub = self.inner.mcp.get_or_init(|| {
            McpHub::new(
                self.inner.runtime.clone(),
                Arc::new(HarnessSink(Arc::downgrade(&self.inner))),
                flowy_mcp::default_connectors(),
            )
        });
        match McpConfig::load(&self.inner.state.root) {
            Ok(config) => hub.apply(&config),
            Err(error) => {
                tracing::warn!(
                    target: "flowy.mcp",
                    error = %error,
                    "mcp.json could not be loaded; MCP servers disabled"
                );
                hub.shutdown();
            }
        }
    }

    /// Persist `config` and apply it to the running hub.
    ///
    /// # Errors
    ///
    /// Returns the validation or IO error; the running set is unchanged then.
    pub fn apply_mcp_config(
        &self,
        config: &McpConfig,
    ) -> Result<(), flowy_mcp::ConfigError> {
        config.save(&self.inner.state.root)?;
        if let Some(hub) = self.inner.mcp.get() {
            hub.apply(config);
        }
        Ok(())
    }

    /// Re-read `mcp.json` (for example after the user edited it by hand) and
    /// apply it without rewriting the file.
    ///
    /// # Errors
    ///
    /// Returns the read, parse, or validation error. A broken file disables
    /// the currently running MCP servers before returning the error.
    pub fn reload_mcp_config(
        &self,
    ) -> Result<McpConfig, flowy_mcp::ConfigError> {
        let config = match McpConfig::load(&self.inner.state.root) {
            Ok(config) => config,
            Err(error) => {
                if let Some(hub) = self.inner.mcp.get() {
                    hub.shutdown();
                }
                return Err(error);
            }
        };
        if let Some(hub) = self.inner.mcp.get() {
            hub.apply(&config);
        }
        Ok(config)
    }

    /// Location of `mcp.json` for "edit by hand" affordances.
    #[must_use]
    pub fn mcp_config_path(&self) -> PathBuf {
        McpConfig::path(&self.inner.state.root)
    }

    /// Current `mcp.json` (empty when missing).
    ///
    /// # Errors
    ///
    /// Returns the read, parse, or validation error.
    pub fn mcp_config(&self) -> Result<McpConfig, flowy_mcp::ConfigError> {
        McpConfig::load(&self.inner.state.root)
    }

    /// Per-server connection status of the running hub.
    #[must_use]
    pub fn mcp_statuses(&self) -> Vec<(String, McpServerStatus)> {
        self.inner.mcp.get().map_or_else(Vec::new, McpHub::statuses)
    }
}
