//! Built-in `todo_write` tool reporting progress through the host-owned [`TodoSink`].

use std::sync::Arc;

use serde_json::json;

use crate::tools::registry::ToolDefinition;
use crate::types::{
    TodoItem, TodoStatus, ToolCallArgs, ToolExecutionResult, ToolRunContext,
};

pub(super) fn todo_write_tool() -> Arc<ToolDefinition> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "todos": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "content": { "type": "string" },
                        "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] }
                    },
                    "required": ["content"]
                }
            }
        },
        "required": ["todos"]
    });
    Arc::new(ToolDefinition::new(
        "todo_write",
        "Replace the agent's whole todo list. Use to track multi-step work; the list is overwritten on every call.",
        parameters,
        |args: ToolCallArgs, run_ctx: ToolRunContext| {
            Box::pin(async move {
                let parsed: serde_json::Value =
                    match serde_json::from_value(args.arguments.clone()) {
                        Ok(parsed) => parsed,
                        Err(err) => {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                err.to_string(),
                            );
                        }
                    };
                let Some(agent_id) = run_ctx.agent_id.clone() else {
                    return ToolExecutionResult::error(
                        "NO_AGENT",
                        "tool called without an agent",
                    );
                };
                let Some(sink) = run_ctx.todos.clone() else {
                    return ToolExecutionResult::error(
                        "NO_TODOS",
                        "todo store unavailable",
                    );
                };
                let todos: Vec<TodoItem> = parsed
                    .get("todos")
                    .and_then(|t| t.as_array())
                    .map_or_default(|arr| {
                        arr.iter()
                            .map(|entry| TodoItem {
                                content: entry
                                    .get("content")
                                    .and_then(|c| c.as_str())
                                    .unwrap_or("")
                                    .to_owned(),
                                status: match entry
                                    .get("status")
                                    .and_then(|s| s.as_str())
                                {
                                    Some("in_progress") => {
                                        TodoStatus::InProgress
                                    }
                                    Some("completed") => TodoStatus::Completed,
                                    _ => TodoStatus::Pending,
                                },
                            })
                            .collect()
                    });
                sink.replace_todos(Some(&agent_id), todos.clone());
                ToolExecutionResult::success_text(
                    format!("todo list updated ({} items)", todos.len()),
                    json!({ "todos": todos }),
                )
            })
        },
    ))
}
