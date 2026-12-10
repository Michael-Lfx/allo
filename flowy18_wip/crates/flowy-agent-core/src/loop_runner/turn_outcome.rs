//! Turn outcome classification, assistant error extraction, and
//! context-limit written-file inventory.

use std::collections::{BTreeSet, HashMap, HashSet};

use rpi_agent::AgentMessage;
use rpi_ai::types::{AssistantMessage, Content, StopReason};

use super::LoopOutcome;
use super::same_error_breaker::normalize_signature;

pub(super) fn is_context_limit_exceeded_error(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "context_limit_exceeded",
        "maximum context length",
        "context window exceeded",
        "prompt is too long",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub(super) fn collect_written_files(
    new_messages: &[AgentMessage],
    normalized_readonly: &HashSet<String>,
) -> Vec<String> {
    let mut call_meta: HashMap<&str, (&str, Option<String>)> = HashMap::new();
    for msg in new_messages {
        if let AgentMessage::Assistant(assistant) = msg {
            for block in &assistant.content {
                if let Content::ToolCall(call) = block {
                    let path =
                        ["path", "file_path", "target_path", "output_path"]
                            .iter()
                            .find_map(|key| {
                                call.arguments
                                    .get(*key)
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::trim)
                                    .filter(|p| !p.is_empty())
                                    .map(str::to_owned)
                            });
                    call_meta
                        .insert(call.id.as_str(), (call.name.as_str(), path));
                }
            }
        }
    }
    let mut written = Vec::new();
    let mut seen = BTreeSet::new();
    for msg in new_messages {
        if let AgentMessage::ToolResult(result) = msg
            && !result.is_error
            && let Some((tool_name, Some(path))) =
                call_meta.get(result.tool_call_id.as_str())
        {
            let norm = normalize_signature(tool_name, 80);
            let is_write = !normalized_readonly.contains(&norm)
                && matches!(
                    norm.as_str(),
                    "write_file"
                        | "edit_file"
                        | "patch_file"
                        | "create_file"
                        | "save_file"
                        | "write"
                        | "edit"
                );
            if is_write && seen.insert(path.clone()) {
                written.push(path.clone());
            }
        }
    }
    written
}

pub(super) fn has_assistant_or_tool_output(messages: &[AgentMessage]) -> bool {
    messages.iter().any(|msg| match msg {
        AgentMessage::ToolResult(_) => true,
        AgentMessage::Assistant(assistant) => {
            assistant.content.iter().any(|block| match block {
                Content::Text(t) => !t.text.is_empty(),
                Content::Thinking(t) => !t.thinking.is_empty(),
                Content::ToolCall(_) | Content::Image(_) => true,
            })
        }
        AgentMessage::User(_) | AgentMessage::Custom(_) => false,
    })
}

pub(super) fn outcome_of(
    new_messages: &[AgentMessage],
    cap_truncated: bool,
) -> LoopOutcome {
    let last = new_messages.iter().rev().find_map(|message| match message {
        AgentMessage::Assistant(assistant) => Some(assistant),
        _ => None,
    });
    match last.map(|assistant| assistant.stop_reason) {
        Some(StopReason::Error) => LoopOutcome::Failed,
        Some(StopReason::Aborted) => LoopOutcome::Aborted,
        Some(StopReason::ToolUse) if cap_truncated => LoopOutcome::Failed,
        Some(_) | None => LoopOutcome::Completed,
    }
}

pub(super) fn failure_detail(new_messages: &[AgentMessage]) -> Option<String> {
    let last = new_messages
        .iter()
        .rev()
        .find_map(|message| match message {
            AgentMessage::Assistant(assistant) => Some(assistant),
            _ => None,
        })?;
    if last.stop_reason != StopReason::Error {
        return None;
    }
    assistant_error_detail(last)
}

pub(super) fn assistant_error_detail(
    assistant: &AssistantMessage,
) -> Option<String> {
    assistant
        .error_message
        .as_deref()
        .map(str::trim)
        .filter(|msg| !msg.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            let text = assistant_plain_text(assistant);
            (!text.trim().is_empty()).then_some(text)
        })
}

pub(super) fn assistant_plain_text(assistant: &AssistantMessage) -> String {
    assistant
        .content
        .iter()
        .filter_map(|content| match content {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect()
}
