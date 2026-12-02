//! MCP client for Flowy.
//!
//! Each configured MCP server becomes one [`flowy_agent_core::tools::ToolProvider`]
//! whose tools are mounted only in full-capability Worker turns.

pub mod config;
pub mod connection;
pub mod hub;
pub mod mapping;
pub mod provider;
pub mod remote;
pub mod stdio;

pub use config::{
    ConfigError, McpConfig, McpServerConfig, McpTransport, provider_id,
};
pub use connection::{
    McpServerStatus, ServerConnection, StatusChanged, ToolListSnapshot,
};
pub use hub::{ConnectorFactory, McpHub, ProviderSink, default_connectors};
pub use provider::McpServerProvider;
pub use remote::{
    CallToolOutput, Handshake, RemoteError, RemoteMcpClient, RemoteProfile,
    RemoteTool,
};

#[cfg(test)]
mod tests;
