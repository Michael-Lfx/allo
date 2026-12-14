//! One-shot sidecar text and structured JSON completions with normalized telemetry.
//!
//! Powers isolated tasks such as title generation and semantic verdict extraction
//! without mutating the main conversation history or context meter.

use std::sync::Arc;

use rpi_agent::StreamFn;
use rpi_ai::types::{
    AssistantMessage, Content, StopReason, UserContent, UserMessage,
};

use super::message_codec::now_ms;
use super::prompt_cache_fence::stable_cache_key;
use super::turn_executor::run_turn;
use super::turn_outcome::{assistant_error_detail, assistant_plain_text};
use super::{ModelRoute, StructuredRequest, TurnRequest};
use crate::invocation_telemetry::{
    InvocationTelemetryRecord, TurnTelemetryCollector,
};
use crate::types::{CancelToken, Message, Role};

struct SidecarNoopObserver;

impl crate::engine::TurnObserver for SidecarNoopObserver {}

/// One-shot text completion with normalized LLM telemetry.
pub async fn complete_text_with_telemetry(
    session_id: Option<String>,
    system: &str,
    prompt: &str,
    route: ModelRoute,
    api_key: Option<String>,
    signal: CancelToken,
    turn_index: usize,
) -> (Result<String, String>, Vec<InvocationTelemetryRecord>) {
    let stream = crate::transport::openai_stream_fn(&route, api_key);
    complete_text_with_stream_and_telemetry(
        session_id, system, prompt, route, stream, signal, turn_index,
    )
    .await
}

pub(super) async fn complete_text_with_stream_and_telemetry(
    session_id: Option<String>,
    system: &str,
    prompt: &str,
    route: ModelRoute,
    stream_fn: StreamFn,
    signal: CancelToken,
    turn_index: usize,
) -> (Result<String, String>, Vec<InvocationTelemetryRecord>) {
    if signal.is_cancelled() {
        return (Err("text completion cancelled".to_owned()), Vec::new());
    }
    let collector = Arc::new(TurnTelemetryCollector::new(
        session_id.clone().unwrap_or_default(),
        turn_index,
        route.turn_id.clone(),
        Arc::new(SidecarNoopObserver),
    ));
    let instrumented = crate::transport::instrument_stream_fn(
        stream_fn,
        Arc::clone(&collector),
        turn_index,
        route.turn_id.clone(),
        signal.clone(),
    );
    let (emitter, _events) = rpi_agent::CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            session_id,
            system: system.to_owned(),
            prompt: prompt.to_owned(),
            route,
            signal,
            cache_retention: Some(rpi_ai::provider::CacheRetention::None),
            cache_key_namespace: Some("title"),
            ..TurnRequest::default()
        },
        instrumented,
        Arc::new(emitter),
    )
    .await;
    collector.flush_in_flight_aborted();
    let mut records = collector.drain();
    for rec in &mut records {
        rec.is_sidecar = true;
    }
    let text = result.map(|turn| {
        turn.messages
            .iter()
            .rev()
            .find(|message| message.role == Role::Assistant)
            .map_or_default(Message::text)
    });
    (text, records)
}

/// One-shot structured JSON completion with normalized LLM telemetry.
pub async fn complete_structured_with_telemetry(
    request: StructuredRequest,
    api_key: Option<String>,
    turn_index: usize,
) -> (
    Result<serde_json::Value, String>,
    Vec<InvocationTelemetryRecord>,
) {
    let forced_stream = crate::transport::openai_structured_stream_fn(
        &request.route,
        api_key.clone(),
        &request.tool_name,
    );
    let route = request.route.clone();
    complete_structured_with_streams_and_telemetry(
        request,
        forced_stream,
        move || crate::transport::openai_stream_fn(&route, api_key),
        turn_index,
    )
    .await
}

pub(super) async fn complete_structured_with_streams_and_telemetry(
    request: StructuredRequest,
    forced_stream: StreamFn,
    make_fallback_stream: impl FnOnce() -> StreamFn,
    turn_index: usize,
) -> (
    Result<serde_json::Value, String>,
    Vec<InvocationTelemetryRecord>,
) {
    let collector = Arc::new(TurnTelemetryCollector::new(
        request.session_id.clone().unwrap_or_default(),
        turn_index,
        request.route.turn_id.clone(),
        Arc::new(SidecarNoopObserver),
    ));
    let turn_id = request.route.turn_id.clone();
    let signal = request.signal.clone();
    let fallback_request = request.clone();
    let instrumented_forced = crate::transport::instrument_stream_fn(
        forced_stream,
        Arc::clone(&collector),
        turn_index,
        turn_id.clone(),
        signal.clone(),
    );
    let outcome = match complete_structured_with_stream(
        request,
        instrumented_forced,
    )
    .await
    {
        Ok(value) => Ok(value),
        Err(err) => {
            let lower = err.to_ascii_lowercase();
            let tool_choice_rejected = lower.contains("tool_choice")
                && (lower.contains("400")
                    || lower.contains("422")
                    || lower.contains("unsupported")
                    || lower.contains("invalid"));
            if tool_choice_rejected && !fallback_request.signal.is_cancelled() {
                tracing::debug!(
                    target: "flowy.prompt",
                    error = %err,
                    "gateway rejected pinned tool_choice; retrying without forced tool_choice"
                );
                let instrumented_fallback =
                    crate::transport::instrument_stream_fn(
                        make_fallback_stream(),
                        Arc::clone(&collector),
                        turn_index,
                        turn_id,
                        signal,
                    );
                complete_structured_with_stream(
                    fallback_request,
                    instrumented_fallback,
                )
                .await
            } else {
                Err(err)
            }
        }
    };
    collector.flush_in_flight_aborted();
    let mut records = collector.drain();
    for rec in &mut records {
        rec.is_sidecar = true;
    }
    (outcome, records)
}

/// Testable core of [`complete_structured_with_telemetry`] accepting an explicit [`StreamFn`].
pub async fn complete_structured_with_stream(
    request: StructuredRequest,
    stream_fn: StreamFn,
) -> Result<serde_json::Value, String> {
    if request.signal.is_cancelled() {
        return Err("structured completion cancelled".to_owned());
    }
    let model = request.route.rpi_model();
    let context = rpi_ai::types::Context {
        system_prompt: Some(request.system),
        messages: vec![rpi_ai::types::Message::User(UserMessage::new(
            UserContent::Text(request.prompt),
            now_ms(),
        ))],
        tools: vec![rpi_ai::types::Tool {
            name: request.tool_name.clone(),
            description: request.tool_description,
            parameters: rpi_ai::types::Schema::new(request.schema),
            constrained_sampling: None,
        }],
    };
    let options = rpi_ai::provider::SimpleStreamOptions {
        session_id: request
            .session_id
            .as_deref()
            .map(|sid| stable_cache_key("verify", sid)),
        cache_retention: rpi_ai::provider::CacheRetention::None,
        signal: request.signal.inner(),
        max_retries: Some(0),
        reasoning: Some(
            request
                .route
                .thinking
                .unwrap_or(rpi_ai::types::ThinkingLevel::Off),
        ),
        ..rpi_ai::provider::SimpleStreamOptions::default()
    };

    let mut stream = stream_fn(&model, &context, &options);
    let mut terminal: Option<(rpi_ai::types::DoneReason, AssistantMessage)> =
        None;
    loop {
        tokio::select! {
            () = request.signal.cancelled() => {
                return Err("structured completion cancelled".to_owned());
            }
            maybe_event = stream.next() => {
                let Some(event) = maybe_event else {
                    break;
                };
                match event {
                    rpi_ai::types::AssistantMessageEvent::Done {
                        reason,
                        message,
                    } => {
                        terminal = Some((reason, message));
                        break;
                    }
                    rpi_ai::types::AssistantMessageEvent::Error {
                        error,
                        ..
                    } => {
                        let detail = assistant_error_detail(&error)
                            .unwrap_or_else(|| {
                                "structured completion stream failed".to_owned()
                            });
                        return Err(detail);
                    }
                    _ => {}
                }
            }
        }
    }
    drop(stream);
    let Some((done_reason, message)) = terminal else {
        return Err(
            "structured completion stream ended without terminal message"
                .to_owned(),
        );
    };
    if done_reason == rpi_ai::types::DoneReason::Length
        || matches!(
            message.stop_reason,
            StopReason::Length | StopReason::Error | StopReason::Aborted
        )
    {
        return Err(format!(
            "structured completion truncated or aborted (reason={done_reason:?}, stop={:?})",
            message.stop_reason
        ));
    }
    if let Some(call) = message
        .content
        .iter()
        .find_map(|block| match block {
            Content::ToolCall(call) if call.name == request.tool_name => {
                Some(call)
            }
            _ => None,
        })
        .or_else(|| {
            message.content.iter().find_map(|block| match block {
                Content::ToolCall(call) => Some(call),
                _ => None,
            })
        })
    {
        return match &call.arguments {
            serde_json::Value::Object(_) => Ok(call.arguments.clone()),
            serde_json::Value::String(encoded) => {
                let cleaned = strip_json_fence(encoded);
                match serde_json::from_str::<serde_json::Value>(cleaned) {
                    Ok(value @ serde_json::Value::Object(_)) => Ok(value),
                    _ => Err(
                        "structured tool call arguments were not a JSON object"
                            .to_owned(),
                    ),
                }
            }
            _ => Err("structured tool call arguments were not a JSON object"
                .to_owned()),
        };
    }
    let raw = assistant_plain_text(&message);
    let cleaned = strip_json_fence(&raw);
    match serde_json::from_str::<serde_json::Value>(cleaned) {
        Ok(value @ serde_json::Value::Object(_)) => Ok(value),
        _ => Err(
            "structured completion returned neither tool call nor valid JSON object"
                .to_owned(),
        ),
    }
}

fn strip_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let rest = rest
        .strip_prefix("json")
        .or_else(|| rest.strip_prefix("JSON"))
        .unwrap_or(rest)
        .trim_start();
    rest.strip_suffix("```").map_or(trimmed, str::trim)
}
