//! Explicit execution of a read-only plan on the current user turn.

use std::sync::{Arc, Weak};

use flowy_agent_core::{
    ToolDefinition, ToolExecutionResult, ToolRunContext, TurnScope,
};
use flowy_agent_store::RouterTaskDraft;
use serde::Deserialize;
use serde_json::json;

use crate::handle::AgentRuntime;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    items: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    item_key: String,
    title: String,
    acceptance: String,
    depends_on: Vec<String>,
}

pub(super) fn tool(
    text_plan: Arc<std::sync::atomic::AtomicBool>,
    host: Weak<AgentRuntime>,
    root: String,
    binding: Option<(String, TurnScope)>,
) -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "schedule_plan",
        "Schedule one complete batch only when the user asks to execute a read-only analysis plan. Each item needs a unique local key, goal, acceptance criteria and predecessor keys ([] if independent). Never use for document-only plans, writes, automation or external actions. Scheduling does not imply completion. Do not dispatch the same work separately.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["items"],
            "properties": {
                "items": {
                    "type": "array", "minItems": 1,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["item_key", "title", "acceptance", "depends_on"],
                        "properties": {
                            "item_key": {"type": "string"},
                            "title": {"type": "string"},
                            "acceptance": {"type": "string"},
                            "depends_on": {"type": "array", "items": {"type": "string"}}
                        }
                    }
                }
            }
        }),
        move |args, ctx| {
            let host = host.clone();
            let root = root.clone();
            let binding = binding.clone();
            let text_plan = Arc::clone(&text_plan);
            Box::pin(async move {
                let result = schedule(
                    &host,
                    &root,
                    binding.as_ref(),
                    &ctx,
                    args.arguments,
                );
                if !result.is_error() {
                    text_plan.store(true, std::sync::atomic::Ordering::Release);
                }
                result
            })
        },
    ))
}

fn schedule(
    host: &Weak<AgentRuntime>,
    root: &str,
    binding: Option<&(String, TurnScope)>,
    ctx: &ToolRunContext,
    arguments: serde_json::Value,
) -> ToolExecutionResult {
    let Some((grant, scope)) = binding.filter(|(id, _)| {
        ctx.submission_id.as_ref() == Some(id)
            && ctx.agent_id.as_deref() == Some(root)
            && ctx.bound_session_id() == Some(root)
            && !ctx.signal.is_cancelled()
    }) else {
        return ToolExecutionResult::error(
            "PLAN_UNAVAILABLE",
            "Requires the current confirmed user submission.",
        );
    };
    let Ok(Plan { items }) = serde_json::from_value(arguments) else {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "Pass only items with item_key, title, acceptance and depends_on.",
        );
    };
    if items.is_empty() {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "Provide at least one item.",
        );
    }
    let Some(host) = host.upgrade() else {
        return ToolExecutionResult::error(
            "HOST_UNAVAILABLE",
            "Agent host is shutting down.",
        );
    };
    let drafts: Vec<_> = items
        .into_iter()
        .map(|item| RouterTaskDraft {
            item_key: item.item_key,
            title: item.title,
            acceptance: item.acceptance,
            depends_on: item.depends_on,
        })
        .collect();
    match host.schedule_plan(root, grant, &drafts, scope) {
        Ok(count) => {
            ToolExecutionResult::success_value(json!({"scheduled": count}))
        }
        Err(reason) => ToolExecutionResult::error("PLAN_UNAVAILABLE", reason),
    }
}
