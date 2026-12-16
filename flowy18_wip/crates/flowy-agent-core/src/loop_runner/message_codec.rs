//! Bidirectional message conversion between host [`Message`] and `rpi_agent::AgentMessage`,
//! plus orphaned tool-call pairing repair.

use rpi_agent::AgentMessage;
use rpi_ai::types::{
    Api, AssistantMessage, Content, StopReason, ThinkingContent, ToolCall,
    ToolCallType, ToolResultMessage, ToolResultRole, UserContent, UserMessage,
};

use crate::types::{ContentBlock, Message, MessageSource, Role};

/// Text recorded for a tool call whose result never made it to disk.
const RECOVERY_TOOL_RESULT: &str = concat!(
    "Tool call was interrupted before its result was persisted. ",
    "The tool was not re-executed during session recovery."
);

/// Truncate text for diagnostic logs (UTF-8 safe by character count).
#[must_use]
pub fn log_preview(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}…")
    } else {
        preview
    }
}

/// Convert stored messages to pi agent messages.
pub(super) fn to_agent_message(
    message: &Message,
) -> Result<Option<AgentMessage>, String> {
    if matches!(message.source, MessageSource::Reminder { .. }) {
        return Ok(None);
    }
    if let Some(tool_result) =
        message.content.iter().find_map(|block| match block {
            ContentBlock::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } => Some((tool_call_id, content, is_error)),
            _ => None,
        })
    {
        let MessageSource::Tool { tool } = &message.source else {
            return Ok(None);
        };
        let tool_name = tool.clone();
        let (tool_call_id, content, is_error) = tool_result;
        return Ok(Some(AgentMessage::ToolResult(Box::new(
            ToolResultMessage {
                role: ToolResultRole,
                tool_call_id: tool_call_id.clone(),
                tool_name,
                content: to_pi_content(content)?,
                details: None,
                usage: None,
                added_tool_names: Vec::new(),
                is_error: is_error.unwrap_or(false),
                timestamp: now_ms(),
            },
        ))));
    }
    match message.role {
        Role::System => {
            Err("system messages belong in the system prompt".into())
        }
        Role::User => Ok(Some(AgentMessage::User(UserMessage::new(
            UserContent::Text(message.text()),
            now_ms(),
        )))),
        Role::Assistant => {
            let (provider, model) = match &message.source {
                MessageSource::Model { provider, model } => {
                    (provider.clone(), model.clone())
                }
                _ => ("flowy".to_owned(), String::new()),
            };
            let mut assistant = AssistantMessage::empty(
                Api::OpenaiCompletions,
                provider,
                model,
                now_ms(),
            );
            assistant.content = to_pi_content(&message.content)?;
            assistant.stop_reason = if assistant
                .content
                .iter()
                .any(|content| matches!(content, Content::ToolCall(_)))
            {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            };
            Ok(Some(AgentMessage::Assistant(Box::new(assistant))))
        }
    }
}

/// Convert stored host messages directly to `rpi_ai::types::Message` list
/// (repaired for strict `Assistant(ToolCall)` -> `ToolResult` pairing).
pub fn host_messages_to_rpi_messages(
    messages: &[Message],
) -> Result<Vec<rpi_ai::types::Message>, String> {
    let mut agent_msgs = Vec::with_capacity(messages.len());
    for message in messages {
        if let Some(conv) = to_agent_message(message)? {
            agent_msgs.push(conv);
        }
    }
    let repaired = repair_tool_call_history(agent_msgs);
    let mut out = Vec::with_capacity(repaired.len());
    for msg in repaired {
        match msg {
            AgentMessage::User(user) => {
                out.push(rpi_ai::types::Message::User(user));
            }
            AgentMessage::Assistant(assistant) => {
                out.push(rpi_ai::types::Message::Assistant(assistant));
            }
            AgentMessage::ToolResult(result) => {
                out.push(rpi_ai::types::Message::ToolResult(result));
            }
            AgentMessage::Custom(_) => {}
        }
    }
    Ok(out)
}

/// Repair tool-call pairing before history reaches the provider.
pub(super) fn repair_tool_call_history(
    history: Vec<AgentMessage>,
) -> Vec<AgentMessage> {
    let tagged: Vec<(AgentMessage, ())> =
        history.into_iter().map(|msg| (msg, ())).collect();
    repair_tool_call_history_with_provenance(tagged, ())
        .into_iter()
        .map(|(msg, ())| msg)
        .collect()
}

/// Repair tool-call pairing while preserving per-message host provenance tags.
pub(super) fn repair_tool_call_history_with_provenance<T: Clone>(
    history: Vec<(AgentMessage, T)>,
    synthetic_tag: T,
) -> Vec<(AgentMessage, T)> {
    let mut input = history.into_iter().peekable();
    let mut repaired: Vec<(AgentMessage, T)> = Vec::new();
    while let Some((message, tag)) = input.next() {
        let AgentMessage::Assistant(assistant) = &message else {
            if !matches!(message, AgentMessage::ToolResult(_)) {
                repaired.push((message, tag));
            }
            continue;
        };
        let timestamp = assistant.timestamp;
        let mut pending: Vec<(String, String)> = assistant
            .content
            .iter()
            .filter_map(|content| match content {
                Content::ToolCall(call) => {
                    Some((call.id.clone(), call.name.clone()))
                }
                _ => None,
            })
            .collect();
        repaired.push((message, tag));
        let mut interleaved = Vec::new();
        while input.peek().is_some_and(|(message, _)| {
            !matches!(message, AgentMessage::Assistant(_))
        }) {
            let Some((message, next_tag)) = input.next() else {
                break;
            };
            if let AgentMessage::ToolResult(result) = &message {
                if let Some(index) = pending.iter().position(|(id, name)| {
                    id == &result.tool_call_id && name == &result.tool_name
                }) {
                    pending.remove(index);
                    repaired.push((message, next_tag));
                }
            } else {
                interleaved.push((message, next_tag));
            }
        }
        for (tool_call_id, tool_name) in pending {
            repaired.push((
                AgentMessage::ToolResult(Box::new(ToolResultMessage {
                    role: ToolResultRole,
                    tool_call_id,
                    tool_name,
                    content: vec![Content::text(RECOVERY_TOOL_RESULT)],
                    details: None,
                    usage: None,
                    added_tool_names: Vec::new(),
                    is_error: true,
                    timestamp,
                })),
                synthetic_tag.clone(),
            ));
        }
        repaired.extend(interleaved);
    }
    repaired
}

fn to_pi_content(blocks: &[ContentBlock]) -> Result<Vec<Content>, String> {
    blocks
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => Ok(Content::text(text.clone())),
            ContentBlock::Reasoning { text } => {
                Ok(Content::Thinking(ThinkingContent {
                    kind: rpi_ai::types::ThinkingContentType,
                    thinking: text.clone(),
                    thinking_signature: None,
                    redacted: false,
                }))
            }
            ContentBlock::Image {
                display_name, path, ..
            } => Ok(Content::text(format!(
                "[Attached image: {display_name} (path: {})]",
                path.display()
            ))),
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => {
                let arguments: serde_json::Value =
                    serde_json::from_str(arguments)
                        .unwrap_or_else(|_| serde_json::json!({}));
                Ok(Content::ToolCall(ToolCall {
                    kind: ToolCallType,
                    id: id.clone(),
                    name: name.clone(),
                    arguments,
                    thought_signature: None,
                    namespace: None,
                    recorded: None,
                }))
            }
            ContentBlock::ToolResult { .. } => {
                Err("tool result blocks must be their own message".into())
            }
        })
        .collect()
}

/// Convert the loop's new messages back to host messages for durable storage.
#[must_use]
pub(super) fn to_host_messages(
    new_messages: &[AgentMessage],
    steering_text: &str,
    final_text: &str,
) -> Vec<Message> {
    let mut out = Vec::new();
    for message in new_messages {
        match message {
            AgentMessage::User(user) => {
                let text = user_text(&user.content);
                if text == steering_text || text == final_text {
                    continue;
                }
                out.push(Message {
                    id: next_id(),
                    role: Role::User,
                    content: vec![ContentBlock::text(text)],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                });
            }
            AgentMessage::Assistant(assistant) => {
                let content: Vec<ContentBlock> = assistant
                    .content
                    .iter()
                    .filter_map(|content| match content {
                        Content::Text(text) => {
                            Some(ContentBlock::text(text.text.clone()))
                        }
                        Content::Thinking(thinking) => {
                            Some(ContentBlock::Reasoning {
                                text: thinking.thinking.clone(),
                            })
                        }
                        Content::ToolCall(call) => {
                            Some(ContentBlock::ToolCall {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.to_string(),
                            })
                        }
                        Content::Image(_) => None,
                    })
                    .collect();
                out.push(Message {
                    id: next_id(),
                    role: Role::Assistant,
                    content,
                    source: MessageSource::Model {
                        provider: assistant.provider.clone(),
                        model: assistant.model.clone(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                });
            }
            AgentMessage::ToolResult(result) => {
                let content = result
                    .content
                    .iter()
                    .filter_map(|content| match content {
                        Content::Text(text) => {
                            Some(ContentBlock::text(text.text.clone()))
                        }
                        Content::Thinking(thinking) => {
                            Some(ContentBlock::text(thinking.thinking.clone()))
                        }
                        _ => None,
                    })
                    .collect();
                out.push(Message {
                    id: next_id(),
                    role: Role::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_call_id: result.tool_call_id.clone(),
                        content,
                        is_error: Some(result.is_error),
                        artifact: None,
                    }],
                    source: MessageSource::Tool {
                        tool: result.tool_name.clone(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                });
            }
            AgentMessage::Custom(_) => {}
        }
    }
    out
}

#[expect(
    clippy::redundant_pub_crate,
    reason = "explicitly crate-scoped helper shared with provider_stream_bridge"
)]
pub(crate) fn user_text(content: &UserContent) -> String {
    match content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                Content::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
    }
}

fn next_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "m-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[expect(
    clippy::redundant_pub_crate,
    reason = "explicitly crate-scoped helper shared with provider_stream_bridge"
)]
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}
