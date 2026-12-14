//! OpenAI-compatible [`ModelProvider`] text-streaming adapter and
//! `stopReason == "length"` truncated tool-call interceptor.
//!
//! Current scope (Wave 0–2.5): [`OpenAiModelProvider`] implements the Wave 0
//! text-only [`ModelProvider`] contract (leaving `Context.tools` empty, without
//! provider tool-schema serialization or multimodal blocks yet). Live
//! tool-calling turns continue using [`super::openai_stream_fn`] wrapped in
//! [`guard_truncated_tool_calls`]; full tool/multimodal [`ModelProvider`]
//! transport is scheduled for Wave 3.
//!
//! Enforces Wave 0 [`PinnedModelId`] immutability (rejecting floating aliases)
//! and converts `length`-truncated tool calls into non-retryable errors BEFORE
//! any tool can execute with half-formed arguments.

use std::collections::BTreeMap;

use async_trait::async_trait;
use futures::stream;
use rpi_agent::StreamFn;
use rpi_ai::provider::Provider;
use rpi_ai::providers::openai_completions::OpenAiCompletionsProvider;
use rpi_ai::types::{
    AssistantMessage, AssistantMessageEvent, Content, DoneReason, ErrorReason,
    StopReason,
};

use super::provider_errors::map_assistant_error_to_provider_error;
use super::{apply_flowy_tracing_headers, http_client};
use crate::invocation_telemetry::normalize_rpi_usage;
use crate::loop_runner::ModelRoute;
use crate::loop_runner::message_codec::host_messages_to_rpi_messages;
use crate::provider_contract::{
    ModelEventStream, ModelProvider, ModelRequest, ModelStreamEvent,
    PinnedModelId, ProviderError,
};

/// Non-retryable error marker emitted when `stopReason == "length"` truncates
/// a tool call before execution.
pub const TRUNCATED_TOOL_CALL_ARGS_CODE: &str = "TRUNCATED_TOOL_CALL_ARGS";

/// Tracks tool-call argument deltas across one stream to detect `stopReason == "length"`
/// truncation before any tool runs.
#[derive(Default)]
struct ToolCallTruncationTracker {
    saw_tool_call_event: bool,
    raw_deltas_by_index: BTreeMap<usize, String>,
}

impl ToolCallTruncationTracker {
    fn observe(&mut self, event: &AssistantMessageEvent) {
        match event {
            AssistantMessageEvent::ToolCallStart { content_index, .. } => {
                self.saw_tool_call_event = true;
                self.raw_deltas_by_index.entry(*content_index).or_default();
            }
            AssistantMessageEvent::ToolCallDelta {
                content_index,
                delta,
                ..
            } => {
                self.saw_tool_call_event = true;
                self.raw_deltas_by_index
                    .entry(*content_index)
                    .or_default()
                    .push_str(delta);
            }
            AssistantMessageEvent::ToolCallEnd { .. } => {
                self.saw_tool_call_event = true;
            }
            _ => {}
        }
    }

    /// Returns `Some(reason)` when `done_reason` / `message.stop_reason` is
    /// `Length` and any tool call was started or present in the message.
    fn truncated_tool_call_error(
        &self,
        done_reason: DoneReason,
        message: &AssistantMessage,
    ) -> Option<String> {
        let hit_length = done_reason == DoneReason::Length
            || message.stop_reason == StopReason::Length;
        if !hit_length {
            return None;
        }
        let tool_names: Vec<&str> = message
            .content
            .iter()
            .filter_map(|block| match block {
                Content::ToolCall(call) => Some(call.name.as_str()),
                _ => None,
            })
            .collect();
        let has_unparseable_delta =
            self.raw_deltas_by_index.values().any(|raw| {
                let trimmed = raw.trim();
                !trimmed.is_empty()
                    && !matches!(
                        serde_json::from_str::<serde_json::Value>(trimmed),
                        Ok(serde_json::Value::Object(_))
                    )
            });
        if !self.saw_tool_call_event
            && tool_names.is_empty()
            && !has_unparseable_delta
        {
            return None;
        }
        let names = if tool_names.is_empty() {
            "unknown_tool".to_owned()
        } else {
            tool_names.join(", ")
        };
        Some(format!(
            "{TRUNCATED_TOOL_CALL_ARGS_CODE}: stop_reason=length truncated tool call arguments for [{names}] before tool execution"
        ))
    }
}

/// Wraps any [`StreamFn`] to intercept `stopReason == "length"` carrying
/// truncated tool-call arguments BEFORE the loop can execute any tool.
#[must_use]
pub fn guard_truncated_tool_calls(inner: StreamFn) -> StreamFn {
    rpi_agent::stream_fn(move |requested, context, options| {
        let mut inner_stream = inner(requested, context, options);
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        let cancel = producer.cancellation_token();
        tokio::spawn(async move {
            let mut tracker = ToolCallTruncationTracker::default();
            loop {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    maybe_event = inner_stream.next() => {
                        let Some(event) = maybe_event else {
                            break;
                        };
                        tracker.observe(&event);
                        let outgoing = match event {
                            AssistantMessageEvent::Done { reason, mut message } => {
                                if let Some(err_msg) = tracker
                                    .truncated_tool_call_error(reason, &message)
                                {
                                    message.stop_reason = StopReason::Error;
                                    message.error_message = Some(err_msg);
                                    // Strip partial tool calls so downstream loops
                                    // can never attempt tool execution.
                                    message.content.retain(|block| {
                                        !matches!(block, Content::ToolCall(_))
                                    });
                                    AssistantMessageEvent::Error {
                                        reason: ErrorReason::Error,
                                        error: message,
                                    }
                                } else {
                                    AssistantMessageEvent::Done { reason, message }
                                }
                            }
                            other => other,
                        };
                        let is_terminal = matches!(
                            outgoing,
                            AssistantMessageEvent::Done { .. }
                                | AssistantMessageEvent::Error { .. }
                        );
                        if !producer.push(outgoing).await || is_terminal {
                            break;
                        }
                    }
                }
            }
            drop(inner_stream);
            drop(producer);
        });
        consumer
    })
}

/// OpenAI-compatible [`ModelProvider`] enforcing [`PinnedModelId`] immutability
/// and `stopReason == "length"` truncated tool-call rejection.
#[derive(Clone)]
pub struct OpenAiModelProvider {
    route: ModelRoute,
    pinned_model: PinnedModelId,
    api_key: Option<String>,
    configured_api_base: Option<String>,
    client: reqwest::Client,
}

impl std::fmt::Debug for OpenAiModelProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiModelProvider")
            .field("provider", &self.route.provider)
            .field("pinned_model", &self.pinned_model)
            .field("base_url", &self.route.base_url)
            .field("has_api_key", &self.api_key.is_some())
            .finish_non_exhaustive()
    }
}

impl OpenAiModelProvider {
    /// Builds an OpenAI-compatible [`ModelProvider`] from `route`, immediately
    /// validating [`PinnedModelId`] (rejecting floating aliases such as `:latest` or `/auto`).
    pub fn from_route(
        route: ModelRoute,
        api_key: Option<String>,
    ) -> Result<Self, ProviderError> {
        let pinned_model = PinnedModelId::parse(&route.model)?;
        let configured_api_base = std::env::var("FLOWY_API_BASE_URL").ok();
        let (client, _) =
            http_client().map_err(|err| ProviderError::EndpointOffline {
                message: format!("failed to build Flowy HTTP client: {err}"),
            })?;
        Ok(Self {
            route,
            pinned_model,
            api_key,
            configured_api_base,
            client,
        })
    }

    #[must_use]
    pub const fn pinned_model(&self) -> &PinnedModelId {
        &self.pinned_model
    }

    #[must_use]
    pub fn with_configured_api_base(
        mut self,
        configured_api_base: Option<String>,
    ) -> Self {
        self.configured_api_base = configured_api_base;
        self
    }
}

#[async_trait]
impl ModelProvider for OpenAiModelProvider {
    fn provider_name(&self) -> &str {
        &self.route.provider
    }

    async fn stream_completion(
        &self,
        request: ModelRequest,
    ) -> Result<ModelEventStream, ProviderError> {
        if request.cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        // Re-validate request model ID so floating aliases can never slip past.
        let validated = PinnedModelId::parse(request.model.as_str())?;
        let rpi_messages = host_messages_to_rpi_messages(&request.messages)
            .map_err(|message| ProviderError::InvalidRequest { message })?;

        let mut req_route = self.route.clone();
        req_route.model = validated.as_str().to_owned();
        let mut model = req_route.rpi_model();
        apply_flowy_tracing_headers(
            &mut model,
            &req_route,
            self.configured_api_base.as_deref(),
        );

        let provider =
            OpenAiCompletionsProvider::with_models_without_env_api_key(
                req_route.provider.clone(),
                self.api_key.clone(),
                self.client.clone(),
                vec![model.clone()],
            );
        let context = rpi_ai::types::Context {
            system_prompt: (!request.system_prompt.is_empty())
                .then_some(request.system_prompt),
            messages: rpi_messages,
            tools: Vec::new(),
        };
        let options = rpi_ai::provider::SimpleStreamOptions {
            session_id: req_route.session_id.clone(),
            signal: request.cancel.inner(),
            max_retries: Some(0),
            ..rpi_ai::provider::SimpleStreamOptions::default()
        };

        let inner = tokio::select! {
            biased;
            () = request.cancel.cancelled() => {
                return Err(ProviderError::Cancelled);
            }
            stream = provider.stream_simple(&model, &context, &options) => stream,
        };
        Ok(adapt_assistant_event_stream(inner, request.cancel))
    }
}

/// Adapts an `rpi_ai` assistant event stream into [`ModelEventStream`],
/// converting premature EOF without terminal `Done`/`Error` into an explicit
/// [`ProviderError::Cancelled`] or [`ProviderError::TransientUpstream`].
pub fn adapt_assistant_event_stream(
    inner: rpi_ai::event_stream::AssistantMessageEventStream,
    cancel: crate::types::CancelToken,
) -> ModelEventStream {
    let state = (
        inner,
        cancel,
        ToolCallTruncationTracker::default(),
        std::collections::VecDeque::<Result<ModelStreamEvent, ProviderError>>::new(),
        false,
    );

    let event_stream = stream::unfold(
        state,
        |(mut inner, cancel, mut tracker, mut buffered, mut done)| async move {
            if let Some(item) = buffered.pop_front() {
                return Some((item, (inner, cancel, tracker, buffered, done)));
            }
            if done {
                return None;
            }
            loop {
                if cancel.is_cancelled() {
                    done = true;
                    return Some((
                        Err(ProviderError::Cancelled),
                        (inner, cancel, tracker, buffered, done),
                    ));
                }
                let maybe_event = tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        done = true;
                        return Some((
                            Err(ProviderError::Cancelled),
                            (inner, cancel, tracker, buffered, done),
                        ));
                    }
                    ev = inner.next() => ev,
                };
                let Some(event) = maybe_event else {
                    done = true;
                    let err = if cancel.is_cancelled() {
                        ProviderError::Cancelled
                    } else {
                        ProviderError::TransientUpstream {
                            status_code: None,
                            message: "upstream SSE stream ended without terminal event"
                                .to_owned(),
                        }
                    };
                    return Some((
                        Err(err),
                        (inner, cancel, tracker, buffered, done),
                    ));
                };
                tracker.observe(&event);
                match event {
                    AssistantMessageEvent::TextDelta { delta, .. } => {
                        if !delta.is_empty() {
                            return Some((
                                Ok(ModelStreamEvent::TextDelta(delta)),
                                (inner, cancel, tracker, buffered, done),
                            ));
                        }
                    }
                    AssistantMessageEvent::ToolCallDelta {
                        content_index,
                        delta,
                        partial,
                    } => {
                        let (call_id, name) =
                            match partial.content.get(content_index) {
                                Some(Content::ToolCall(tc)) => {
                                    (tc.id.clone(), tc.name.clone())
                                }
                                _ => (String::new(), String::new()),
                            };
                        return Some((
                            Ok(ModelStreamEvent::ToolCallDelta {
                                call_id,
                                name,
                                arguments_delta: delta,
                            }),
                            (inner, cancel, tracker, buffered, done),
                        ));
                    }
                    AssistantMessageEvent::Done { reason, message } => {
                        done = true;
                        if let Some(err_msg) =
                            tracker.truncated_tool_call_error(reason, &message)
                        {
                            return Some((
                                Err(ProviderError::InvalidRequest {
                                    message: err_msg,
                                }),
                                (inner, cancel, tracker, buffered, done),
                            ));
                        }
                        if let Some(usage) = normalize_rpi_usage(&message.usage)
                        {
                            buffered.push_back(Ok(ModelStreamEvent::Usage {
                                input_tokens: usage.total_input,
                                output_tokens: usage.output,
                                cached_input_tokens: usage
                                    .cache_read
                                    .unwrap_or(0),
                            }));
                        }
                        buffered.push_back(Ok(ModelStreamEvent::Completed {
                            stop_reason: reason.as_str().to_owned(),
                        }));
                        if let Some(item) = buffered.pop_front() {
                            return Some((
                                item,
                                (inner, cancel, tracker, buffered, done),
                            ));
                        }
                        return None;
                    }
                    AssistantMessageEvent::Error { reason, error } => {
                        done = true;
                        let mapped = map_assistant_error_to_provider_error(
                            &error,
                            reason,
                            cancel.is_cancelled(),
                        );
                        return Some((
                            Err(mapped),
                            (inner, cancel, tracker, buffered, done),
                        ));
                    }
                    _ => {}
                }
            }
        },
    );

    Box::pin(event_stream)
}
