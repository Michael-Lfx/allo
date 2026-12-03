//! Minimal remote MCP client for Flowy's built-in web tools.
//!
//! This crate deliberately does not host user-configured MCP servers. It only
//! implements the fixed-endpoint `tools/list` / `tools/call` subset needed by
//! `web_search`.

pub mod remote;

pub use remote::{
    CallToolOutput, Handshake, RemoteError, RemoteMcpClient, RemoteProfile,
    RemoteTool,
};
