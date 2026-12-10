//! Bridges any Wave 0 [`ModelProvider`] into an `rpi_agent::StreamFn` for
//! direct execution inside [`crate::run_turn`] and [`crate::Engine`].

use std::sync::Arc;

use futures::StreamExt;
use futures::future::BoxFuture;
use rpi_agent::{AgentEmitter, AgentEvent, AgentTool, StreamFn};
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    ErrorReason, Message as RpiMessage, StopReason, ToolCall, ToolCallType,
};

use crate::loop_runner::message_codec::{now_ms, user_text};
use crate::loop_runner::{TurnRequest, TurnResult, run_turn};
use crate::provider_contract::{
    ModelProvider, ModelRequest, ModelStreamEvent, PinnedModelId, PriorityHint,
    ProviderError,
};
use crate::tools::{RegistryTool, ToolRegistry};
use crate::types::{
    CancelToken, ContentBlock, Message, MessageSource, Role, ToolRunContext,
};

fn rpi_messages_to_host(messages: &[RpiMessage]) -> Vec<Message> {
    let mut out = Vec::with_capacity(messages.len());
    for (idx, msg) in messages.iter().enumerate() {
        match msg {
            RpiMessage::User(user) => out.push(Message {
                id: format!("req-u-{idx}"),
                role: Role::User,
                content: vec![ContentBlock::text(user_text(&user.content))],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            }),
            RpiMessage::Assistant(assistant) => {
                let content = assistant
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        Content::Text(t) => {
                            Some(ContentBlock::text(t.text.clone()))
                        }
                        Content::Thinking(t) => Some(ContentBlock::Reasoning {
                            text: t.thinking.clone(),
                        }),
                        Content::ToolCall(tc) => Some(ContentBlock::ToolCall {
                            id: tc.id.clone(),
                            name: tc.name.clone(),
                            arguments: tc.arguments.to_string(),
                        }),
                        Content::Image(_) => None,
                    })
                    .collect();
                out.push(Message {
                    id: format!("req-a-{idx}"),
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
            RpiMessage::ToolResult(result) => {
                let content = result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        Content::Text(t) => {
                            Some(ContentBlock::text(t.text.clone()))
                        }
                        Content::Thinking(t) => {
                            Some(ContentBlock::text(t.thinking.clone()))
                        }
                        Content::ToolCall(_) | Content::Image(_) => None,
                    })
                    .collect();
                out.push(Message {
                    id: format!("req-t-{idx}"),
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
        }
    }
    out
}

fn provider_error_to_event(
    provider_name: &str,
    model_id: &str,
    err: &ProviderError,
) -> AssistantMessageEvent {
    let mut msg = AssistantMessage::empty(
        Api::OpenaiCompletions,
        provider_name.to_owned(),
        model_id.to_owned(),
        now_ms(),
    );
    match err {
        ProviderError::Cancelled => {
            msg.stop_reason = StopReason::Aborted;
            return AssistantMessageEvent::Error {
                reason: ErrorReason::Aborted,
                error: msg,
            };
        }
        ProviderError::RateLimited {
            retry_after_ms,
            message,
        }
        | ProviderError::EndpointBusy {
            retry_after_ms,
            message,
        } => {
            let suffix = retry_after_ms
                .map_or_default(|ms| format!(" retry_after_ms={ms}"));
            msg.error_message =
                Some(format!("HTTP 429 rate limit: {message}{suffix}"));
        }
        ProviderError::TransientUpstream {
            status_code,
            message,
        } => {
            let prefix =
                status_code.map_or_default(|code| format!("HTTP {code} "));
            msg.error_message = Some(format!("{prefix}{message}"));
        }
        ProviderError::AuthFailed { message } => {
            msg.error_message =
                Some(format!("HTTP 401 unauthorized: {message}"));
        }
        ProviderError::ContextLimitExceeded { message, .. } => {
            msg.error_message =
                Some(format!("context_limit_exceeded: {message}"));
        }
        ProviderError::EndpointOffline { message } => {
            msg.error_message = Some(format!("endpoint offline: {message}"));
        }
        ProviderError::InvalidRequest { message } => {
            msg.error_message = Some(message.clone());
        }
    }
    msg.stop_reason = StopReason::Error;
    AssistantMessageEvent::Error {
        reason: ErrorReason::Error,
        error: msg,
    }
}

struct PendingToolCall {
    content_index: usize,
    call_id: String,
    raw_args: String,
}

fn finish_tool_calls(
    pending: &mut Vec<PendingToolCall>,
    message: &mut AssistantMessage,
) {
    for entry in pending.drain(..) {
        let parsed = serde_json::from_str::<serde_json::Value>(&entry.raw_args)
            .unwrap_or_else(|_| serde_json::json!({}));
        if let Some(Content::ToolCall(tc)) =
            message.content.get_mut(entry.content_index)
        {
            tc.arguments = parsed;
        }
    }
}

/// Adapts any Wave 0 [`ModelProvider`] into an `rpi_agent::StreamFn` suitable
/// for [`crate::run_turn`] and [`crate::Engine::start_with_config`].
#[must_use]
pub fn model_provider_stream_fn(
    provider: Arc<dyn ModelProvider>,
    priority: PriorityHint,
) -> StreamFn {
    rpi_agent::stream_fn(move |requested, context, options| {
        let provider = Arc::clone(&provider);
        let model_id = requested.id.clone();
        let system_prompt = context.system_prompt.clone().unwrap_or_default();
        let messages = rpi_messages_to_host(&context.messages);
        let cancel = CancelToken::new();
        if options.signal.is_cancelled() {
            cancel.cancel();
        }
        let external_signal = options.signal.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        let stream_cancel = producer.cancellation_token();

        tokio::spawn(async move {
            let provider_name = provider.provider_name().to_owned();
            let pinned = match PinnedModelId::parse(&model_id) {
                Ok(id) => id,
                Err(err) => {
                    let _ = producer
                        .push(provider_error_to_event(
                            &provider_name,
                            &model_id,
                            &err,
                        ))
                        .await;
                    return;
                }
            };
            let req = ModelRequest {
                model: pinned,
                priority,
                system_prompt,
                messages,
                cancel: cancel.clone(),
            };
            let mut stream = match provider.stream_completion(req).await {
                Ok(stream) => stream,
                Err(err) => {
                    let _ = producer
                        .push(provider_error_to_event(
                            &provider_name,
                            &model_id,
                            &err,
                        ))
                        .await;
                    return;
                }
            };

            let mut message = AssistantMessage::empty(
                Api::OpenaiCompletions,
                provider_name.clone(),
                model_id.clone(),
                now_ms(),
            );
            let _ = producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(message.clone()),
                })
                .await;

            let mut text_index: Option<usize> = None;
            let mut pending_tools: Vec<PendingToolCall> = Vec::new();
            let mut finished = false;

            loop {
                if external_signal.is_cancelled() {
                    cancel.cancel();
                }
                let next_item = tokio::select! {
                    biased;
                    () = stream_cancel.cancelled() => break,
                    () = external_signal.cancelled() => {
                        cancel.cancel();
                        let _ = producer
                            .push(provider_error_to_event(
                                &provider_name,
                                &model_id,
                                &ProviderError::Cancelled,
                            ))
                            .await;
                        finished = true;
                        break;
                    }
                    () = cancel.cancelled() => {
                        let _ = producer
                            .push(provider_error_to_event(
                                &provider_name,
                                &model_id,
                                &ProviderError::Cancelled,
                            ))
                            .await;
                        finished = true;
                        break;
                    }
                    item = stream.next() => item,
                };
                let Some(item) = next_item else {
                    break;
                };
                match item {
                    Ok(ModelStreamEvent::TextDelta(delta)) => {
                        let idx = if let Some(idx) = text_index {
                            idx
                        } else {
                            let idx = message.content.len();
                            message.content.push(Content::text(String::new()));
                            text_index = Some(idx);
                            idx
                        };
                        if let Some(Content::Text(tc)) =
                            message.content.get_mut(idx)
                        {
                            tc.text.push_str(&delta);
                        }
                        let _ = producer
                            .push(AssistantMessageEvent::TextDelta {
                                content_index: idx,
                                delta,
                                partial: Arc::new(message.clone()),
                            })
                            .await;
                    }
                    Ok(ModelStreamEvent::ToolCallDelta {
                        call_id,
                        name,
                        arguments_delta,
                    }) => {
                        let existing = pending_tools
                            .iter_mut()
                            .find(|tc| tc.call_id == call_id);
                        let content_index = if let Some(entry) = existing {
                            entry.raw_args.push_str(&arguments_delta);
                            entry.content_index
                        } else {
                            let idx = message.content.len();
                            message.content.push(Content::ToolCall(ToolCall {
                                kind: ToolCallType,
                                id: call_id.clone(),
                                name: name.clone(),
                                arguments: serde_json::json!({}),
                                thought_signature: None,
                                namespace: None,
                                recorded: None,
                            }));
                            pending_tools.push(PendingToolCall {
                                content_index: idx,
                                call_id,
                                raw_args: arguments_delta.clone(),
                            });
                            let _ = producer
                                .push(AssistantMessageEvent::ToolCallStart {
                                    content_index: idx,
                                    partial: Arc::new(message.clone()),
                                })
                                .await;
                            idx
                        };
                        let _ = producer
                            .push(AssistantMessageEvent::ToolCallDelta {
                                content_index,
                                delta: arguments_delta,
                                partial: Arc::new(message.clone()),
                            })
                            .await;
                    }
                    Ok(ModelStreamEvent::Usage {
                        input_tokens,
                        output_tokens,
                        cached_input_tokens,
                    }) => {
                        let uncached =
                            input_tokens.saturating_sub(cached_input_tokens);
                        message.usage.input =
                            i64::try_from(uncached).unwrap_or(i64::MAX);
                        message.usage.output =
                            i64::try_from(output_tokens).unwrap_or(i64::MAX);
                        message.usage.cache_read =
                            i64::try_from(cached_input_tokens)
                                .unwrap_or(i64::MAX);
                        message.usage.total_tokens = i64::try_from(
                            input_tokens.saturating_add(output_tokens),
                        )
                        .unwrap_or(i64::MAX);
                    }
                    Ok(ModelStreamEvent::Completed { stop_reason }) => {
                        let has_tools = !pending_tools.is_empty();
                        finish_tool_calls(&mut pending_tools, &mut message);
                        let (done_reason, msg_stop) = match stop_reason.as_str()
                        {
                            "tool_use" | "tool_calls" => {
                                (DoneReason::ToolUse, StopReason::ToolUse)
                            }
                            "length" => {
                                (DoneReason::Length, StopReason::Length)
                            }
                            _ if has_tools => {
                                (DoneReason::ToolUse, StopReason::ToolUse)
                            }
                            _ => (DoneReason::Stop, StopReason::Stop),
                        };
                        message.stop_reason = msg_stop;
                        let _ = producer
                            .push(AssistantMessageEvent::Done {
                                reason: done_reason,
                                message: message.clone(),
                            })
                            .await;
                        finished = true;
                        break;
                    }
                    Err(err) => {
                        let _ = producer
                            .push(provider_error_to_event(
                                &provider_name,
                                &model_id,
                                &err,
                            ))
                            .await;
                        finished = true;
                        break;
                    }
                }
            }

            if !finished && !stream_cancel.is_cancelled() {
                let err = ProviderError::TransientUpstream {
                    status_code: None,
                    message:
                        "model provider stream ended without terminal event"
                            .to_owned(),
                };
                let _ = producer
                    .push(provider_error_to_event(
                        &provider_name,
                        &model_id,
                        &err,
                    ))
                    .await;
            }
            drop(producer);
        });

        consumer
    })
}

struct NoopAgentEmitter;

impl AgentEmitter for NoopAgentEmitter {
    fn emit(&self, _event: AgentEvent) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

/// Executes one real [`run_turn`] loop directly against a Wave 0
/// [`ModelProvider`] and host [`ToolRegistry`] without requiring callers to
/// construct `rpi_agent` emitter or tool wrappers directly.
pub async fn run_turn_with_provider(
    mut request: TurnRequest,
    registry: &ToolRegistry,
    cwd: Option<String>,
    provider: Arc<dyn ModelProvider>,
    priority: PriorityHint,
) -> Result<TurnResult, String> {
    let run_ctx = ToolRunContext {
        cwd,
        output_root: None,
        signal: request.signal.clone(),
        agent_id: request.session_id.clone(),
        todos: None,
        submission_id: None,
        session_origin: crate::session::SessionOrigin::Home,
        artifact_delivery_available: false,
    };
    let mut adapted: Vec<Arc<dyn AgentTool>> = Vec::new();
    for def in registry.definitions() {
        if def.is_read_only() {
            request.read_only_tools.insert(def.name.clone());
        }
        let tool = RegistryTool::new(registry.clone(), def, run_ctx.clone())?;
        adapted.push(Arc::new(tool));
    }
    request.tools.extend(adapted);
    let stream = model_provider_stream_fn(provider, priority);
    run_turn(request, stream, Arc::new(NoopAgentEmitter)).await
}
