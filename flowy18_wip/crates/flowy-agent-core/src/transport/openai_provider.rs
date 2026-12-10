//! OpenAI-compatible [`ModelProvider`] streaming adapter and `stopReason == "length"`
//! truncated tool-call interceptor.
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

use super::{apply_flowy_tracing_headers, http_client};
use crate::invocation_telemetry::{
    normalize_rpi_usage, parse_provider_error_meta,
};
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
        Ok(Self {
            route,
            pinned_model,
            api_key,
            configured_api_base,
            client: http_client(),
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

        let state =
            (
                provider.stream_simple(&model, &context, &options).await,
                request.cancel,
                ToolCallTruncationTracker::default(),
                std::collections::VecDeque::<
                    Result<ModelStreamEvent, ProviderError>,
                >::new(),
                false,
            );

        let event_stream = stream::unfold(
            state,
            |(mut inner, cancel, mut tracker, mut buffered, mut done)| async move {
                if let Some(item) = buffered.pop_front() {
                    return Some((
                        item,
                        (inner, cancel, tracker, buffered, done),
                    ));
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
                    let event = maybe_event?;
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
                            if let Some(err_msg) = tracker
                                .truncated_tool_call_error(reason, &message)
                            {
                                return Some((
                                    Err(ProviderError::InvalidRequest {
                                        message: err_msg,
                                    }),
                                    (inner, cancel, tracker, buffered, done),
                                ));
                            }
                            if let Some(usage) =
                                normalize_rpi_usage(&message.usage)
                            {
                                buffered.push_back(Ok(
                                    ModelStreamEvent::Usage {
                                        input_tokens: usage.total_input,
                                        output_tokens: usage.output,
                                        cached_input_tokens: usage
                                            .cache_read
                                            .unwrap_or(0),
                                    },
                                ));
                            }
                            buffered.push_back(Ok(
                                ModelStreamEvent::Completed {
                                    stop_reason: reason.as_str().to_owned(),
                                },
                            ));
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

        Ok(Box::pin(event_stream))
    }
}

/// Maps an `rpi_ai` terminal error message into structured Wave 0 [`ProviderError`].
#[must_use]
pub fn map_assistant_error_to_provider_error(
    error: &AssistantMessage,
    reason: ErrorReason,
    cancelled: bool,
) -> ProviderError {
    if cancelled
        || reason == ErrorReason::Aborted
        || error.stop_reason == StopReason::Aborted
    {
        return ProviderError::Cancelled;
    }
    let message = error
        .error_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("upstream provider error")
        .to_owned();
    let lower = message.to_ascii_lowercase();
    let (http_status, _) =
        parse_provider_error_meta(Some(message.as_str()), false);

    if matches!(http_status, Some(401 | 403))
        || lower.contains("unauthorized")
        || lower.contains("invalid_api_key")
        || lower.contains("authentication_error")
    {
        return ProviderError::AuthFailed { message };
    }
    if lower.contains("context_length_exceeded")
        || lower.contains("context_limit_exceeded")
        || lower.contains("maximum context length")
        || lower.contains("prompt is too long")
    {
        return ProviderError::ContextLimitExceeded {
            requested_tokens: None,
            limit_tokens: None,
            message,
        };
    }
    if http_status == Some(429) || lower.contains("rate limit") {
        return ProviderError::RateLimited {
            retry_after_ms: parse_retry_after_ms(&lower),
            message,
        };
    }
    if matches!(http_status, Some(500 | 502 | 503 | 504))
        || lower.contains("bad gateway")
        || lower.contains("service unavailable")
        || lower.contains("gateway timeout")
        || lower.contains("timed_out=true")
        || lower.contains("timeout")
    {
        return ProviderError::TransientUpstream {
            status_code: http_status,
            message,
        };
    }
    if lower.contains("connection refused")
        || lower.contains("endpoint offline")
        || lower.contains("dns")
    {
        return ProviderError::EndpointOffline { message };
    }
    if matches!(http_status, Some(400 | 404 | 422))
        || lower.contains("invalid_request")
        || lower.contains("truncated_tool_call_args")
    {
        return ProviderError::InvalidRequest { message };
    }
    ProviderError::TransientUpstream {
        status_code: http_status,
        message,
    }
}

/// Extracts an optional `Retry-After` duration (in ms) from a lowercased error text.
#[must_use]
pub fn parse_retry_after_ms(lower: &str) -> Option<u64> {
    let idx = lower
        .find("retry-after")
        .or_else(|| lower.find("retry_after"))?;
    let rest = &lower[idx..];
    let after_sep = rest
        .split_once(':')
        .or_else(|| rest.split_once('='))?
        .1
        .trim_start();
    let digits: String =
        after_sep.chars().take_while(char::is_ascii_digit).collect();
    let secs = digits.parse::<u64>().ok()?;
    Some(secs.saturating_mul(1_000))
}
