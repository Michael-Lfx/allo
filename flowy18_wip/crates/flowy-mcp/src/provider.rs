//! [`ToolProvider`] for one MCP server.
//!
//! A provider instance is an immutable view of one published tool list. When
//! the list changes the hub registers a fresh instance under the same id, so
//! the host's replace semantics drop approvals parked against the old schema.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::tools::{
    ToolDefinition, ToolExposure, ToolPolicyContext, ToolProvider,
    ToolProviderContext, ToolRegistry,
};
use flowy_agent_core::{
    PreToolDecision, ToolCallArgs, ToolRunContext, canonical_tool_args_json,
    log_preview,
};

use crate::config::{McpServerConfig, provider_id};
use crate::connection::{ServerConnection, ToolListSnapshot};
use crate::mapping::{model_tool_name, normalize_input_schema};

const ROUTER_HINT_TOOL_NAMES: usize = 8;
const PREVIEW_CHARS: usize = 160;

struct MappedTool {
    model_name: String,
    original_name: String,
    description: String,
    parameters: serde_json::Value,
}

pub struct McpServerProvider {
    id: String,
    server: String,
    version: String,
    connection: Arc<ServerConnection>,
    tools: Vec<MappedTool>,
    by_model_name: BTreeMap<String, usize>,
    auto_approve: HashSet<String>,
    call_timeout: Duration,
}

impl std::fmt::Debug for McpServerProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerProvider")
            .field("id", &self.id)
            .field("version", &self.version)
            .field("tools", &self.tools.len())
            .finish_non_exhaustive()
    }
}

impl McpServerProvider {
    #[must_use]
    pub fn new(
        config: &McpServerConfig,
        connection: Arc<ServerConnection>,
        snapshot: &ToolListSnapshot,
    ) -> Self {
        let server = config.name.clone();
        let mut tools = Vec::new();
        let mut by_model_name = BTreeMap::new();
        for tool in &snapshot.tools {
            let Some(model_name) = model_tool_name(&server, &tool.name) else {
                tracing::warn!(
                    target: "flowy.mcp",
                    server = %server,
                    tool = %tool.name,
                    "skipped MCP tool whose name has no usable characters"
                );
                continue;
            };
            if by_model_name.contains_key(&model_name) {
                tracing::warn!(
                    target: "flowy.mcp",
                    server = %server,
                    tool = %tool.name,
                    model_name = %model_name,
                    "skipped MCP tool whose cleaned name collides"
                );
                continue;
            }
            let summary = tool
                .description
                .as_deref()
                .filter(|text| !text.trim().is_empty())
                .or(tool.title.as_deref())
                .unwrap_or_else(|| tool.name.as_ref());
            by_model_name.insert(model_name.clone(), tools.len());
            tools.push(MappedTool {
                model_name,
                original_name: tool.name.to_string(),
                description: format!("[MCP {server}] {summary}"),
                parameters: normalize_input_schema(&tool.input_schema),
            });
        }
        Self {
            id: provider_id(&server),
            server,
            version: snapshot.hash.clone(),
            connection,
            tools,
            by_model_name,
            auto_approve: config.auto_approve.iter().cloned().collect(),
            call_timeout: config.call_timeout(),
        }
    }

    #[must_use]
    pub fn tool_names(&self) -> Vec<&str> {
        self.tools
            .iter()
            .map(|tool| tool.model_name.as_str())
            .collect()
    }

    fn mapped(&self, model_name: &str) -> Option<&MappedTool> {
        self.by_model_name
            .get(model_name)
            .and_then(|index| self.tools.get(*index))
    }

    fn definition(&self, tool: &MappedTool) -> ToolDefinition {
        let connection = Arc::clone(&self.connection);
        let original = tool.original_name.clone();
        let timeout = self.call_timeout;
        ToolDefinition::new(
            tool.model_name.clone(),
            tool.description.clone(),
            tool.parameters.clone(),
            move |args: ToolCallArgs, ctx: ToolRunContext| {
                let connection = Arc::clone(&connection);
                let original = original.clone();
                Box::pin(async move {
                    connection
                        .call_tool(
                            &original,
                            &args.arguments,
                            timeout,
                            ctx.signal,
                        )
                        .await
                })
            },
        )
        .with_exposure(ToolExposure::Deferred)
        .with_read_only(false)
        .with_tags([self.server.as_str(), "mcp"])
    }
}

impl ToolProvider for McpServerProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn version(&self) -> Option<&str> {
        Some(&self.version)
    }

    fn register_tools(
        &self,
        _ctx: &ToolProviderContext<'_>,
        registry: &ToolRegistry,
    ) {
        if !self.connection.is_connected() {
            return;
        }
        for tool in &self.tools {
            registry.register(Arc::new(self.definition(tool)));
        }
    }

    fn evaluate_pre_tool(
        &self,
        tool_name: &str,
        args: &serde_json::Value,
        _ctx: &ToolPolicyContext<'_>,
    ) -> Option<PreToolDecision> {
        let tool = self.mapped(tool_name)?;
        if self.auto_approve.contains(&tool.original_name) {
            return Some(PreToolDecision::Allow);
        }
        Some(PreToolDecision::Ask {
            target_summary: format!(
                "{} (MCP server {})",
                tool.original_name, self.server
            ),
            // The host computes its own canonical hash and ignores this one.
            args_hash: String::new(),
            risk_reason: format!(
                "MCP server \"{}\" runs with your full user permissions; \
                 its own read-only claims are not trusted",
                self.server
            ),
            command_preview: log_preview(
                &canonical_tool_args_json(tool_name, args),
                PREVIEW_CHARS,
            ),
        })
    }

    fn router_capability_hint(&self) -> Option<String> {
        if self.tools.is_empty() {
            return None;
        }
        let mut names: Vec<&str> = self
            .tools
            .iter()
            .take(ROUTER_HINT_TOOL_NAMES)
            .map(|tool| tool.original_name.as_str())
            .collect();
        if self.tools.len() > ROUTER_HINT_TOOL_NAMES {
            names.push("…");
        }
        Some(format!(
            "MCP server \"{}\" ({} tools: {})",
            self.server,
            self.tools.len(),
            names.join(", ")
        ))
    }

    fn worker_prompt_hint(
        &self,
        _ctx: &ToolProviderContext<'_>,
    ) -> Option<String> {
        if self.tools.is_empty() || !self.connection.is_connected() {
            return None;
        }
        Some(format!(
            "MCP server \"{}\" provides {} tools named `mcp__{}__*`. They are \
             not listed up front; find them with `tool_search` (for example \
             query \"{}\"). Every call needs user approval unless allowed.",
            self.server,
            self.tools.len(),
            self.server,
            self.server
        ))
    }
}
