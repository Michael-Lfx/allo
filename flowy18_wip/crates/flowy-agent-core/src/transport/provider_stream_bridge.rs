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

use super::openai_provider::TRUNCATED_TOOL_CALL_ARGS_CODE;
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
) -> Result<(), String> {
    let mut malformed_names: Vec<String> = Vec::new();
    for entry in pending.drain(..) {
        let trimmed = entry.raw_args.trim();
        let parsed = if trimmed.is_empty() {
            Ok(serde_json::json!({}))
        } else {
            match serde_json::from_str::<serde_json::Value>(trimmed) {
                Ok(val @ serde_json::Value::Object(_)) => Ok(val),
                _ => Err(()),
            }
        };
        if let Some(Content::ToolCall(tc)) =
            message.content.get_mut(entry.content_index)
        {
            if let Ok(val) = parsed {
                tc.arguments = val;
            } else {
                let label = if tc.name.is_empty() {
                    entry.call_id.clone()
                } else {
                    tc.name.clone()
                };
                malformed_names.push(label);
            }
        }
    }
    if malformed_names.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "malformed tool call arguments for [{}] before tool execution",
            malformed_names.join(", ")
        ))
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
        let cancel = CancelToken::from_inner(options.signal.child_token());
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
            let mut stream = tokio::select! {
                biased;
                () = stream_cancel.cancelled() => {
                    cancel.cancel();
                    return;
                }
                () = cancel.cancelled() => {
                    let _ = producer
                        .push(provider_error_to_event(
                            &provider_name,
                            &model_id,
                            &ProviderError::Cancelled,
                        ))
                        .await;
                    return;
                }
                res = provider.stream_completion(req) => match res {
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
                let next_item = tokio::select! {
                    biased;
                    () = stream_cancel.cancelled() => {
                        cancel.cancel();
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
                            if !name.is_empty()
                                && let Some(Content::ToolCall(tc)) =
                                    message.content.get_mut(entry.content_index)
                                && tc.name.is_empty()
                            {
                                tc.name = name;
                            }
                            entry.content_index
                        } else {
                            let idx = message.content.len();
                            message.content.push(Content::ToolCall(ToolCall {
                                kind: ToolCallType,
                                id: call_id.clone(),
                                name,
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
                        if let Err(detail) =
                            finish_tool_calls(&mut pending_tools, &mut message)
                        {
                            message.stop_reason = StopReason::Error;
                            message.error_message = Some(format!(
                                "{TRUNCATED_TOOL_CALL_ARGS_CODE}: {detail}"
                            ));
                            message.content.retain(|block| {
                                !matches!(block, Content::ToolCall(_))
                            });
                            let _ = producer
                                .push(AssistantMessageEvent::Error {
                                    reason: ErrorReason::Error,
                                    error: message.clone(),
                                })
                                .await;
                            finished = true;
                            break;
                        }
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
                let err = if cancel.is_cancelled() {
                    ProviderError::Cancelled
                } else {
                    ProviderError::TransientUpstream {
                        status_code: None,
                        message:
                            "model provider stream ended without terminal event"
                                .to_owned(),
                    }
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
        project_session_id: None,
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use rpi_ai::provider::SimpleStreamOptions;
    use rpi_ai::types::{
        Api, AssistantMessageEvent, Content, Context as RpiContext, DoneReason,
        ErrorReason,
    };

    use super::{TRUNCATED_TOOL_CALL_ARGS_CODE, model_provider_stream_fn};
    use crate::provider_contract::{
        ModelEventStream, ModelProvider, ModelRequest, ModelStreamEvent,
        PriorityHint, model_event_stream,
    };

    fn test_model() -> rpi_ai::Model {
        rpi_ai::Model::new(
            "gpt-5-2026-01-01".to_owned(),
            "gpt-5-2026-01-01".to_owned(),
            Api::OpenaiCompletions,
            "fake".to_owned(),
            "http://127.0.0.1:1/v1".to_owned(),
        )
    }

    struct BlockingProvider {
        saw_cancel: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl ModelProvider for BlockingProvider {
        fn provider_name(&self) -> &'static str {
            "blocking-fake"
        }

        async fn stream_completion(
            &self,
            request: ModelRequest,
        ) -> Result<ModelEventStream, crate::ProviderError> {
            let saw_cancel = Arc::clone(&self.saw_cancel);
            request.cancel.cancelled().await;
            saw_cancel.store(true, Ordering::Release);
            Ok(model_event_stream(Vec::new()))
        }
    }

    struct StaticEventsProvider {
        events: Vec<Result<ModelStreamEvent, crate::ProviderError>>,
    }

    #[async_trait::async_trait]
    impl ModelProvider for StaticEventsProvider {
        fn provider_name(&self) -> &'static str {
            "static-fake"
        }

        async fn stream_completion(
            &self,
            _request: ModelRequest,
        ) -> Result<ModelEventStream, crate::ProviderError> {
            Ok(model_event_stream(self.events.clone()))
        }
    }

    struct CancelThenEofProvider;

    #[async_trait::async_trait]
    impl ModelProvider for CancelThenEofProvider {
        fn provider_name(&self) -> &'static str {
            "cancel-eof-fake"
        }

        async fn stream_completion(
            &self,
            request: ModelRequest,
        ) -> Result<ModelEventStream, crate::ProviderError> {
            let cancel = request.cancel;
            Ok(Box::pin(futures::stream::unfold(
                (cancel, false),
                |(cancel, yielded)| async move {
                    if yielded {
                        cancel.cancel();
                        None
                    } else {
                        Some((
                            Ok(ModelStreamEvent::TextDelta(
                                "partial".to_owned(),
                            )),
                            (cancel, true),
                        ))
                    }
                },
            )))
        }
    }

    #[tokio::test]
    async fn cancels_in_flight_stream_completion_and_emits_aborted() {
        let saw_cancel = Arc::new(AtomicBool::new(false));
        let provider = Arc::new(BlockingProvider {
            saw_cancel: Arc::clone(&saw_cancel),
        });
        let stream_fn = model_provider_stream_fn(
            provider,
            PriorityHint::ForegroundInteractive,
        );
        let options = SimpleStreamOptions::default();
        let signal = options.signal.clone();
        let model = test_model();
        let ctx = RpiContext::default();
        let mut consumer = stream_fn(&model, &ctx, &options);

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            signal.cancel();
        });

        let mut terminal = None;
        while let Some(ev) = consumer.next().await {
            if matches!(ev, AssistantMessageEvent::Error { .. }) {
                terminal = Some(ev);
            }
        }
        assert!(matches!(
            terminal,
            Some(AssistantMessageEvent::Error {
                reason: ErrorReason::Aborted,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn malformed_tool_call_json_emits_truncated_error_and_strips_tool_calls()
     {
        let model = test_model();
        let ctx = RpiContext::default();
        let opts = SimpleStreamOptions::default();
        let bad_provider = Arc::new(StaticEventsProvider {
            events: vec![
                Ok(ModelStreamEvent::ToolCallDelta {
                    call_id: "c1".to_owned(),
                    name: String::new(),
                    arguments_delta: "{\"path\":".to_owned(),
                }),
                Ok(ModelStreamEvent::ToolCallDelta {
                    call_id: "c1".to_owned(),
                    name: "write_file".to_owned(),
                    arguments_delta: "\"unterminated".to_owned(),
                }),
                Ok(ModelStreamEvent::Completed {
                    stop_reason: "tool_use".to_owned(),
                }),
            ],
        });
        let stream_fn = model_provider_stream_fn(
            bad_provider,
            PriorityHint::ForegroundInteractive,
        );
        let mut consumer = stream_fn(&model, &ctx, &opts);
        let mut terminal = None;
        while let Some(ev) = consumer.next().await {
            if matches!(
                ev,
                AssistantMessageEvent::Error { .. }
                    | AssistantMessageEvent::Done { .. }
            ) {
                terminal = Some(ev);
            }
        }
        match terminal {
            Some(AssistantMessageEvent::Error { reason, error }) => {
                assert_eq!(reason, ErrorReason::Error);
                let msg = error.error_message.as_deref().unwrap_or_default();
                assert!(
                    msg.contains(TRUNCATED_TOOL_CALL_ARGS_CODE)
                        && msg.contains("write_file"),
                    "unexpected error message: {msg}"
                );
                assert!(
                    !error
                        .content
                        .iter()
                        .any(|b| matches!(b, Content::ToolCall(_))),
                    "malformed tool calls must be stripped before execution"
                );
            }
            other => panic!(
                "expected Error with TRUNCATED_TOOL_CALL_ARGS, got {other:?}"
            ),
        }

        // Empty raw_args is still accepted as `{}` and late-arriving name merges cleanly.
        let empty_ok_provider = Arc::new(StaticEventsProvider {
            events: vec![
                Ok(ModelStreamEvent::ToolCallDelta {
                    call_id: "c2".to_owned(),
                    name: String::new(),
                    arguments_delta: String::new(),
                }),
                Ok(ModelStreamEvent::ToolCallDelta {
                    call_id: "c2".to_owned(),
                    name: "list_files".to_owned(),
                    arguments_delta: "   ".to_owned(),
                }),
                Ok(ModelStreamEvent::Completed {
                    stop_reason: "tool_use".to_owned(),
                }),
            ],
        });
        let stream_fn_ok = model_provider_stream_fn(
            empty_ok_provider,
            PriorityHint::ForegroundInteractive,
        );
        let mut consumer_ok = stream_fn_ok(&model, &ctx, &opts);
        let mut done_ev = None;
        while let Some(ev) = consumer_ok.next().await {
            if matches!(ev, AssistantMessageEvent::Done { .. }) {
                done_ev = Some(ev);
            }
        }
        match done_ev {
            Some(AssistantMessageEvent::Done { reason, message }) => {
                assert_eq!(reason, DoneReason::ToolUse);
                assert!(matches!(
                    message.content.as_slice(),
                    [Content::ToolCall(tc)]
                        if tc.name == "list_files" && tc.arguments == serde_json::json!({})
                ));
            }
            other => panic!(
                "expected Done ToolUse with empty object args, got {other:?}"
            ),
        }
    }

    #[tokio::test]
    async fn premature_eof_distinguishes_cancelled_from_transient_upstream() {
        let model = test_model();
        let ctx = RpiContext::default();
        let eof_provider = Arc::new(StaticEventsProvider {
            events: vec![Ok(ModelStreamEvent::TextDelta("partial".to_owned()))],
        });
        let stream_fn = model_provider_stream_fn(
            eof_provider,
            PriorityHint::ForegroundInteractive,
        );
        let mut consumer =
            stream_fn(&model, &ctx, &SimpleStreamOptions::default());
        let mut uncancelled = None;
        while let Some(ev) = consumer.next().await {
            if matches!(ev, AssistantMessageEvent::Error { .. }) {
                uncancelled = Some(ev);
            }
        }
        assert!(matches!(
            uncancelled,
            Some(AssistantMessageEvent::Error {
                reason: ErrorReason::Error,
                ..
            })
        ));

        let stream_fn2 = model_provider_stream_fn(
            Arc::new(CancelThenEofProvider),
            PriorityHint::ForegroundInteractive,
        );
        let mut consumer2 =
            stream_fn2(&model, &ctx, &SimpleStreamOptions::default());
        let mut cancelled = None;
        while let Some(ev) = consumer2.next().await {
            if matches!(ev, AssistantMessageEvent::Error { .. }) {
                cancelled = Some(ev);
            }
        }
        assert!(matches!(
            cancelled,
            Some(AssistantMessageEvent::Error {
                reason: ErrorReason::Aborted,
                ..
            })
        ));
    }
}
