//! Stream telemetry instrumentation for LLM HTTP invocations.
//!
//! Records normalized `ttft_ms`, `duration_ms`, `OTel` token usage, error
//! classification, and premature drop abort handling into [`TurnTelemetryCollector`].

use std::sync::Arc;

use rpi_agent::StreamFn;
use rpi_ai::types::{
    AssistantMessage, AssistantMessageEvent, ErrorReason, StopReason,
};

use crate::invocation_telemetry::{
    InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, MAX_TELEMETRY_IDENTIFIER_CHARS,
    TurnTelemetryCollector, current_time_ms, elapsed_ms, normalize_rpi_usage,
    parse_provider_error_meta, sanitize_telemetry_token,
};
use crate::types::CancelToken;

struct StreamTelemetryGuard {
    collector: Arc<TurnTelemetryCollector>,
    flight_id: u64,
    turn_index: usize,
    turn_id: Option<String>,
    started_at_ms: u64,
    started: std::time::Instant,
    ttft_ms: Option<u64>,
    model_id: Option<String>,
    provider: Option<String>,
    request_id: Option<String>,
    cancel: CancelToken,
    producer_cancel: tokio_util::sync::CancellationToken,
    inner_eof: bool,
    finished: bool,
}

impl StreamTelemetryGuard {
    fn sync_message_metadata(&mut self, message: &AssistantMessage) {
        let model_id = message
            .response_model
            .as_deref()
            .and_then(|raw| {
                sanitize_telemetry_token(raw, MAX_TELEMETRY_IDENTIFIER_CHARS)
            })
            .or_else(|| {
                sanitize_telemetry_token(
                    &message.model,
                    MAX_TELEMETRY_IDENTIFIER_CHARS,
                )
            });
        let provider = sanitize_telemetry_token(
            &message.provider,
            MAX_TELEMETRY_IDENTIFIER_CHARS,
        );
        let request_id = message.response_id.as_deref().and_then(|raw| {
            sanitize_telemetry_token(raw, MAX_TELEMETRY_IDENTIFIER_CHARS)
        });
        if model_id.is_some() {
            self.model_id.clone_from(&model_id);
        }
        if provider.is_some() {
            self.provider.clone_from(&provider);
        }
        if request_id.is_some() {
            self.request_id.clone_from(&request_id);
        }
        self.collector.update_llm_metadata(
            self.flight_id,
            model_id,
            provider,
            request_id,
        );
    }

    fn record_first_token_if_needed(&mut self) {
        if self.ttft_ms.is_none() {
            let ttft = elapsed_ms(self.started);
            self.ttft_ms = Some(ttft);
            self.collector.mark_llm_ttft(self.flight_id, ttft);
        }
    }

    fn observe_event(&mut self, event: &AssistantMessageEvent) {
        match event {
            // `Start` fires immediately on HTTP 200 headers before the first
            // SSE token; record metadata only, NEVER `ttft_ms`.
            AssistantMessageEvent::Start { partial }
            | AssistantMessageEvent::TextEnd { partial, .. }
            | AssistantMessageEvent::ThinkingEnd { partial, .. }
            | AssistantMessageEvent::ToolCallEnd { partial, .. } => {
                self.sync_message_metadata(partial);
            }
            AssistantMessageEvent::TextStart { partial, .. }
            | AssistantMessageEvent::TextDelta { partial, .. }
            | AssistantMessageEvent::ThinkingStart { partial, .. }
            | AssistantMessageEvent::ThinkingDelta { partial, .. }
            | AssistantMessageEvent::ToolCallStart { partial, .. }
            | AssistantMessageEvent::ToolCallDelta { partial, .. } => {
                self.record_first_token_if_needed();
                self.sync_message_metadata(partial);
            }
            AssistantMessageEvent::Done { reason, message } => {
                self.sync_message_metadata(message);
                let aborted = self.cancel.is_cancelled()
                    || message.stop_reason == StopReason::Aborted;
                if !aborted {
                    self.record_first_token_if_needed();
                }
                let usage = normalize_rpi_usage(&message.usage);
                let record = InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::LlmCall,
                    status: if aborted {
                        InvocationTelemetryStatus::Aborted
                    } else {
                        InvocationTelemetryStatus::Ok
                    },
                    turn_index: self.turn_index,
                    turn_id: self.turn_id.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    started_at_ms: self.started_at_ms,
                    duration_ms: Some(elapsed_ms(self.started)),
                    ttft_ms: self.ttft_ms,
                    model_id: self.model_id.clone(),
                    provider: self.provider.clone(),
                    request_id: self.request_id.clone(),
                    http_status: (!aborted).then_some(200),
                    error_code: aborted.then(|| "aborted".to_owned()),
                    stop_reason: Some(if aborted {
                        "aborted".to_owned()
                    } else {
                        reason.as_str().to_owned()
                    }),
                    input_tokens: usage.map(|u| u.total_input),
                    output_tokens: usage.map(|u| u.output),
                    cache_read_tokens: usage.and_then(|u| u.cache_read),
                    cache_write_tokens: usage.and_then(|u| u.cache_write),
                    is_sidecar: false,
                };
                self.collector.finish_llm_call(self.flight_id, record);
                self.finished = true;
            }
            AssistantMessageEvent::Error { reason, error } => {
                self.sync_message_metadata(error);
                let aborted = *reason == ErrorReason::Aborted
                    || error.stop_reason == StopReason::Aborted
                    || self.cancel.is_cancelled();
                let (http_status, error_code) = parse_provider_error_meta(
                    error.error_message.as_deref(),
                    aborted,
                );
                let usage = normalize_rpi_usage(&error.usage);
                let record = InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::LlmCall,
                    status: if aborted {
                        InvocationTelemetryStatus::Aborted
                    } else {
                        InvocationTelemetryStatus::Error
                    },
                    turn_index: self.turn_index,
                    turn_id: self.turn_id.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    started_at_ms: self.started_at_ms,
                    duration_ms: Some(elapsed_ms(self.started)),
                    ttft_ms: self.ttft_ms,
                    model_id: self.model_id.clone(),
                    provider: self.provider.clone(),
                    request_id: self.request_id.clone(),
                    http_status,
                    error_code,
                    stop_reason: Some(if aborted {
                        "aborted".to_owned()
                    } else {
                        reason.as_str().to_owned()
                    }),
                    input_tokens: usage.map(|u| u.total_input),
                    output_tokens: usage.map(|u| u.output),
                    cache_read_tokens: usage.and_then(|u| u.cache_read),
                    cache_write_tokens: usage.and_then(|u| u.cache_write),
                    is_sidecar: false,
                };
                self.collector.finish_llm_call(self.flight_id, record);
                self.finished = true;
            }
        }
    }
}

impl Drop for StreamTelemetryGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let aborted = self.cancel.is_cancelled()
            || self.producer_cancel.is_cancelled()
            || !self.inner_eof;
        let record = InvocationTelemetryRecord {
            kind: InvocationTelemetryKind::LlmCall,
            status: if aborted {
                InvocationTelemetryStatus::Aborted
            } else {
                InvocationTelemetryStatus::Error
            },
            turn_index: self.turn_index,
            turn_id: self.turn_id.clone(),
            tool_call_id: None,
            tool_name: None,
            started_at_ms: self.started_at_ms,
            duration_ms: Some(elapsed_ms(self.started)),
            ttft_ms: self.ttft_ms,
            model_id: self.model_id.clone(),
            provider: self.provider.clone(),
            request_id: self.request_id.clone(),
            http_status: None,
            error_code: Some(if aborted {
                "aborted".to_owned()
            } else {
                "stream_eof".to_owned()
            }),
            stop_reason: Some(if aborted {
                "aborted".to_owned()
            } else {
                "error".to_owned()
            }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            is_sidecar: false,
        };
        self.collector.finish_llm_call(self.flight_id, record);
        self.finished = true;
    }
}

/// Wraps any [`StreamFn`] to record normalized LLM call telemetry (`ttft_ms`,
/// `duration_ms`, `OTel` token usage, error classification, and premature drop
/// abort handling) into `collector`.
pub fn instrument_stream_fn(
    inner: StreamFn,
    collector: Arc<TurnTelemetryCollector>,
    turn_index: usize,
    turn_id: Option<String>,
    cancel: CancelToken,
) -> StreamFn {
    rpi_agent::stream_fn(move |requested, context, options| {
        let started_at_ms = current_time_ms();
        let started = std::time::Instant::now();
        let fallback_model = sanitize_telemetry_token(
            &requested.id,
            MAX_TELEMETRY_IDENTIFIER_CHARS,
        );
        let fallback_provider = sanitize_telemetry_token(
            &requested.provider,
            MAX_TELEMETRY_IDENTIFIER_CHARS,
        );
        let flight_id = collector.begin_llm_call(
            fallback_model.clone(),
            fallback_provider.clone(),
            started_at_ms,
            started,
        );
        let mut inner_stream = inner(requested, context, options);
        let (producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        let producer_cancel = producer.cancellation_token();
        let turn_cancel = cancel.clone();
        let collector = Arc::clone(&collector);
        let turn_id = turn_id.clone();
        tokio::spawn(async move {
            // Keep `producer` declared before `guard` so `guard` drops FIRST
            // and finalizes telemetry before closing the consumer channel.
            let mut producer = producer;
            let mut guard = StreamTelemetryGuard {
                collector,
                flight_id,
                turn_index,
                turn_id,
                started_at_ms,
                started,
                ttft_ms: None,
                model_id: fallback_model,
                provider: fallback_provider,
                request_id: None,
                cancel: turn_cancel,
                producer_cancel: producer_cancel.clone(),
                inner_eof: false,
                finished: false,
            };
            loop {
                tokio::select! {
                    biased;
                    () = producer_cancel.cancelled() => break,
                    maybe_event = inner_stream.next() => {
                        let Some(event) = maybe_event else {
                            guard.inner_eof = true;
                            break;
                        };
                        guard.observe_event(&event);
                        let done = guard.finished;
                        if !producer.push(event).await || done {
                            break;
                        }
                    }
                }
            }
            drop(inner_stream);
            drop(guard);
            drop(producer);
        });
        consumer
    })
}
