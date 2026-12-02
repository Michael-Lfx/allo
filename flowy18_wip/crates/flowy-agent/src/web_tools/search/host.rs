//! Seam between search adapters and the remote MCP transport.
//!
//! Adapters talk to this trait instead of `RemoteMcpClient` directly so they
//! can be tested against recorded fixtures without a network or a local HTTP
//! server.

use std::time::Instant;

use async_trait::async_trait;
use flowy_agent_core::CancelToken;
use flowy_mcp::RemoteError;
use flowy_mcp::remote::{CallToolOutput, RemoteMcpClient, RemoteTool};
use serde_json::Value;

/// The two remote MCP calls a search adapter needs.
#[async_trait]
pub trait RemoteToolHost: Send + Sync {
    /// `tools/list`, first page only.
    async fn list_tools(
        &self,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Vec<RemoteTool>, RemoteError>;

    /// `tools/call` for one named tool.
    async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<CallToolOutput, RemoteError>;
}

#[async_trait]
impl RemoteToolHost for RemoteMcpClient {
    async fn list_tools(
        &self,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Vec<RemoteTool>, RemoteError> {
        Self::list_tools(self, deadline, cancel).await
    }

    async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<CallToolOutput, RemoteError> {
        Self::call_tool(self, name, arguments, deadline, cancel).await
    }
}
