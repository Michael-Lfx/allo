//! Shared fake host and fixture helpers for adapter tests.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use flowy_agent_core::CancelToken;
use flowy_mcp::RemoteError;
use flowy_mcp::remote::{CallToolOutput, RemoteTool};
use serde_json::Value;

use super::host::RemoteToolHost;
use crate::web_tools::types::SearchRequest;

/// Tools from a recorded `tools/list` JSON-RPC response.
pub fn tools_from(raw: &str) -> Vec<RemoteTool> {
    let value: Value = serde_json::from_str(raw).unwrap();
    serde_json::from_value(value["result"]["tools"].clone()).unwrap()
}

/// Output from a recorded `tools/call` JSON-RPC response.
pub fn output_from(raw: &str) -> CallToolOutput {
    let value: Value = serde_json::from_str(raw).unwrap();
    let result = &value["result"];
    CallToolOutput {
        is_error: result["isError"].as_bool().unwrap_or(false),
        structured: result.get("structuredContent").cloned(),
        text: result["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|block| block["text"].as_str().map(str::to_owned))
            .collect(),
    }
}

pub fn output(structured: Option<Value>, text: &[&str]) -> CallToolOutput {
    CallToolOutput {
        is_error: false,
        structured,
        text: text.iter().map(|block| (*block).to_owned()).collect(),
    }
}

pub struct FakeHost {
    tools: Vec<RemoteTool>,
    reply: Result<CallToolOutput, RemoteError>,
    pub list_calls: AtomicUsize,
    calls: Mutex<Vec<(String, Value)>>,
}

impl FakeHost {
    pub fn new(
        tools: Vec<RemoteTool>,
        reply: Result<CallToolOutput, RemoteError>,
    ) -> Arc<Self> {
        Arc::new(Self {
            tools,
            reply,
            list_calls: AtomicUsize::new(0),
            calls: Mutex::new(Vec::new()),
        })
    }

    pub fn recorded_calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl RemoteToolHost for FakeHost {
    async fn list_tools(
        &self,
        _deadline: Instant,
        _cancel: &CancelToken,
    ) -> Result<Vec<RemoteTool>, RemoteError> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.tools.clone())
    }

    async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        _deadline: Instant,
        _cancel: &CancelToken,
    ) -> Result<CallToolOutput, RemoteError> {
        self.calls
            .lock()
            .unwrap()
            .push((name.to_owned(), arguments));
        self.reply.clone()
    }
}

pub fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

pub fn request(query: &str, max: Option<u64>) -> SearchRequest {
    SearchRequest::new(query, max).unwrap()
}

pub fn schema_tool(name: &str, schema: Value) -> Vec<RemoteTool> {
    vec![RemoteTool {
        name: name.to_owned(),
        description: None,
        input_schema: schema,
    }]
}
