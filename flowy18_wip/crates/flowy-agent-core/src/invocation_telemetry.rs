//! Compact, durable per-invocation telemetry for LLM requests and tool calls.
//!
//! Owns `OTel`-normalized token accounting, provider error classification, and
//! per-turn in-memory collection with live observer push. Never stores raw
//! prompts, assistant outputs, tool arguments, or secrets.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::engine::TurnObserver;

/// Hard FIFO retention cap on persisted telemetry entries per session.
pub const MAX_SESSION_TELEMETRY_RECORDS: usize = 500;

/// Maximum Unicode scalar characters kept in `error_code`.
const MAX_ERROR_CODE_CHARS: usize = 96;

/// Maximum Unicode scalar characters kept in compact identifiers (`model_id`,
/// `provider`, `request_id`, `stop_reason`, `tool_name`, `tool_call_id`).
pub(crate) const MAX_TELEMETRY_IDENTIFIER_CHARS: usize = 128;

/// Category of one persisted invocation telemetry record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationTelemetryKind {
    LlmCall,
    ToolCall,
}

/// Terminal outcome of one persisted invocation telemetry record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationTelemetryStatus {
    Ok,
    Warn,
    Error,
    Aborted,
}

/// Compact durable telemetry entry persisted alongside [`crate::SessionRecord`].
///
/// Follows OpenTelemetry `GenAI` semantics for `input_tokens`: `input_tokens`
/// always stores total prompt input tokens **including** `cache_read_tokens`
/// and `cache_write_tokens` so `cache_read_tokens <= input_tokens` always holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvocationTelemetryRecord {
    pub kind: InvocationTelemetryKind,
    pub status: InvocationTelemetryStatus,
    #[serde(default)]
    pub turn_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub started_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    /// `OTel` `gen_ai.usage.input_tokens`: total prompt input tokens including
    /// `cache_read_tokens` and `cache_write_tokens`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Marks isolated sidecar LLM calls (auto-title, L3 semantic verify).
    ///
    /// Sidecar calls remain visible in billing counts and Diagnostics Timeline
    /// without overwriting the session's reported main Context Window meter.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_sidecar: bool,
}

/// `OTel`-normalized token accounting derived from `rpi_ai::types::Usage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NormalizedTokenUsage {
    pub(crate) total_input: u64,
    pub(crate) output: u64,
    pub(crate) cache_read: Option<u64>,
    pub(crate) cache_write: Option<u64>,
}

/// Normalizes `rpi-ai` token usage into `OTel` `GenAI` inclusive input totals.
///
/// `rpi-ai 0.36.1` subtracts `cache_read` and `cache_write` from `usage.input`
/// across all providers (making `usage.input` cache-exclusive). Re-adding them
/// restores true prompt context consumption and preserves the invariant
/// `cache_read <= total_input`. Returns `None` for all-zero usage
/// so failed/mock calls never fabricate zero token telemetry.
#[must_use]
pub(crate) fn normalize_rpi_usage(
    usage: &rpi_ai::types::Usage,
) -> Option<NormalizedTokenUsage> {
    let uncached_input = u64::try_from(usage.input).unwrap_or(0);
    let output = u64::try_from(usage.output).unwrap_or(0);
    let cache_read = u64::try_from(usage.cache_read).unwrap_or(0);
    let cache_write = u64::try_from(usage.cache_write).unwrap_or(0);
    let total_input = uncached_input
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    if total_input == 0 && output == 0 {
        return None;
    }
    Some(NormalizedTokenUsage {
        total_input,
        output,
        cache_read: (cache_read > 0).then_some(cache_read),
        cache_write: (cache_write > 0).then_some(cache_write),
    })
}

/// Trims, strips control characters, and clamps a compact telemetry identifier.
#[must_use]
pub(crate) fn sanitize_telemetry_token(
    raw: &str,
    max_chars: usize,
) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn json_code_to_token(node: &serde_json::Value) -> Option<String> {
    match node {
        serde_json::Value::String(text) => {
            sanitize_telemetry_token(text, MAX_ERROR_CODE_CHARS)
        }
        serde_json::Value::Number(number) => {
            sanitize_telemetry_token(&number.to_string(), MAX_ERROR_CODE_CHARS)
        }
        _ => None,
    }
}

fn extract_json_error_code(raw_json: &str) -> Option<String> {
    let trimmed = raw_json.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    parsed
        .pointer("/error/code")
        .and_then(json_code_to_token)
        .or_else(|| parsed.pointer("/error/type").and_then(json_code_to_token))
        .or_else(|| parsed.pointer("/code").and_then(json_code_to_token))
}

/// Extracts structured `(http_status, error_code)` metadata from a provider
/// error message without copying raw error prose or credentials into telemetry.
#[must_use]
pub(crate) fn parse_provider_error_meta(
    error_message: Option<&str>,
    aborted: bool,
) -> (Option<u16>, Option<String>) {
    if aborted {
        return (None, Some("aborted".to_owned()));
    }
    let Some(raw) = error_message.map(str::trim).filter(|s| !s.is_empty())
    else {
        return (None, None);
    };

    if let Some(after_http) = raw.strip_prefix("http error ")
        && let Some((status_part, body)) = after_http.split_once(": ")
        && let Ok(status_code) = status_part.trim().parse::<u16>()
    {
        let body_trimmed = body.trim();
        if status_code == 408
            && body_trimmed
                .to_ascii_lowercase()
                .starts_with("stream idle timeout")
        {
            return (Some(408), Some("stream_idle_timeout".to_owned()));
        }
        let code = extract_json_error_code(body_trimmed);
        return (Some(status_code), code);
    }

    let transport_candidate = raw
        .strip_prefix("http error: ")
        .map_or(raw, str::trim_start);
    if let Some(rest) =
        transport_candidate.strip_prefix("http transport error (")
    {
        let flags = rest.split_once(')').map_or(rest, |(head, _)| head);
        if flags.contains("timed_out=true") {
            return (None, Some("timeout".to_owned()));
        }
        return (None, Some("transport_error".to_owned()));
    }
    if transport_candidate
        .to_ascii_lowercase()
        .starts_with("stream idle timeout")
    {
        return (None, Some("stream_idle_timeout".to_owned()));
    }

    if let Some(sse_detail) = raw.strip_prefix("sse error:") {
        let lower = sse_detail.trim_start().to_ascii_lowercase();
        if lower.starts_with("interrupted sse body") {
            return (None, Some("sse_interrupted".to_owned()));
        }
        if lower.starts_with("error reading sse body") {
            return (None, Some("sse_read_error".to_owned()));
        }
        return (None, Some("sse_error".to_owned()));
    }

    if raw == "Stream ended without finish_reason" {
        return (None, Some("missing_finish_reason".to_owned()));
    }
    if let Some(reason) = raw.strip_prefix("Provider finish_reason:") {
        let code = sanitize_telemetry_token(reason, MAX_ERROR_CODE_CHARS - 14)
            .map_or_else(
                || "unmapped_finish_reason".to_owned(),
                |clean| format!("finish_reason:{clean}"),
            );
        return (None, Some(code));
    }
    if let Some(after_provider) = raw.strip_prefix("provider error [")
        && let Some((code_part, _)) = after_provider.split_once(']')
    {
        let code = sanitize_telemetry_token(code_part, MAX_ERROR_CODE_CHARS)
            .unwrap_or_else(|| "provider_error".to_owned());
        return (None, Some(code));
    }
    if raw.starts_with("auth error:") {
        return (None, Some("auth_error".to_owned()));
    }
    if raw.starts_with("abort error:") {
        return (None, Some("aborted".to_owned()));
    }
    if raw.starts_with("failed to parse OpenAI SSE chunk:") {
        return (None, Some("sse_parse_error".to_owned()));
    }
    if raw.starts_with("failed to encode request:") {
        return (None, Some("request_encode_error".to_owned()));
    }
    if let Some(code) = extract_json_error_code(raw) {
        return (None, Some(code));
    }

    (None, Some("provider_error".to_owned()))
}

pub(crate) fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

pub(crate) fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

struct InFlightLlmCall {
    model_id: Option<String>,
    provider: Option<String>,
    request_id: Option<String>,
    started_at_ms: u64,
    started_instant: Instant,
    ttft_ms: Option<u64>,
}

struct InFlightToolCall {
    tool_name: Option<String>,
    started_at_ms: u64,
    started_instant: Instant,
}

#[derive(Default)]
struct CollectorState {
    next_llm_flight_id: u64,
    records: Vec<InvocationTelemetryRecord>,
    in_flight_llms: HashMap<u64, InFlightLlmCall>,
    in_flight_tools: HashMap<String, InFlightToolCall>,
}

/// Per-turn in-memory telemetry accumulator with live push to [`TurnObserver`].
///
/// Tracks in-flight LLM streams and tool executions so cancellation settlement
/// can deterministically flush any still-open invocation as `Aborted` without
/// duplicating records already finalized by a stream `Drop` guard or tool end.
pub(crate) struct TurnTelemetryCollector {
    session_id: String,
    turn_index: usize,
    turn_id: Option<String>,
    observer: Arc<dyn TurnObserver>,
    state: Mutex<CollectorState>,
}

impl TurnTelemetryCollector {
    pub(crate) fn new(
        session_id: String,
        turn_index: usize,
        turn_id: Option<String>,
        observer: Arc<dyn TurnObserver>,
    ) -> Self {
        Self {
            session_id,
            turn_index,
            turn_id,
            observer,
            state: Mutex::new(CollectorState::default()),
        }
    }

    pub(crate) fn begin_llm_call(
        &self,
        model_id: Option<String>,
        provider: Option<String>,
        started_at_ms: u64,
        started_instant: Instant,
    ) -> u64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.next_llm_flight_id = state.next_llm_flight_id.saturating_add(1);
        let flight_id = state.next_llm_flight_id;
        state.in_flight_llms.insert(
            flight_id,
            InFlightLlmCall {
                model_id,
                provider,
                request_id: None,
                started_at_ms,
                started_instant,
                ttft_ms: None,
            },
        );
        flight_id
    }

    pub(crate) fn update_llm_metadata(
        &self,
        flight_id: u64,
        model_id: Option<String>,
        provider: Option<String>,
        request_id: Option<String>,
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(inflight) = state.in_flight_llms.get_mut(&flight_id) {
            if model_id.is_some() {
                inflight.model_id = model_id;
            }
            if provider.is_some() {
                inflight.provider = provider;
            }
            if request_id.is_some() {
                inflight.request_id = request_id;
            }
        }
    }

    pub(crate) fn mark_llm_ttft(&self, flight_id: u64, ttft_ms: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(inflight) = state.in_flight_llms.get_mut(&flight_id)
            && inflight.ttft_ms.is_none()
        {
            inflight.ttft_ms = Some(ttft_ms);
        }
    }

    /// Finalizes `flight_id` exactly once. Returns `false` if this flight was
    /// already settled (for example by cancellation flush).
    pub(crate) fn finish_llm_call(
        &self,
        flight_id: u64,
        record: InvocationTelemetryRecord,
    ) -> bool {
        let recorded = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.in_flight_llms.remove(&flight_id).is_none() {
                return false;
            }
            state.records.push(record.clone());
            record
        };
        self.observer.telemetry(&self.session_id, &recorded);
        true
    }

    pub(crate) fn record_tool_start(
        &self,
        tool_call_id: &str,
        tool_name: &str,
    ) {
        if tool_call_id.trim().is_empty() {
            return;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.in_flight_tools.insert(
            tool_call_id.to_owned(),
            InFlightToolCall {
                tool_name: sanitize_telemetry_token(
                    tool_name,
                    MAX_TELEMETRY_IDENTIFIER_CHARS,
                ),
                started_at_ms: current_time_ms(),
                started_instant: Instant::now(),
            },
        );
    }

    pub(crate) fn record_tool_end(
        &self,
        tool_call_id: &str,
        tool_name: &str,
        details: &serde_json::Value,
        is_error: bool,
        aborted: bool,
    ) {
        let error_code = details
            .get("code")
            .and_then(json_code_to_token)
            .or_else(|| aborted.then(|| "aborted".to_owned()));
        let status = if aborted {
            InvocationTelemetryStatus::Aborted
        } else if is_error {
            InvocationTelemetryStatus::Error
        } else {
            InvocationTelemetryStatus::Ok
        };
        let record = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let started = state.in_flight_tools.remove(tool_call_id);
            let (started_at_ms, duration_ms, recorded_name) = match started {
                Some(inflight) => (
                    inflight.started_at_ms,
                    Some(elapsed_ms(inflight.started_instant)),
                    inflight.tool_name,
                ),
                None => (current_time_ms(), Some(0), None),
            };
            let record = InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::ToolCall,
                status,
                turn_index: self.turn_index,
                turn_id: self.turn_id.clone(),
                tool_call_id: sanitize_telemetry_token(
                    tool_call_id,
                    MAX_TELEMETRY_IDENTIFIER_CHARS,
                ),
                tool_name: sanitize_telemetry_token(
                    tool_name,
                    MAX_TELEMETRY_IDENTIFIER_CHARS,
                )
                .or(recorded_name),
                started_at_ms,
                duration_ms,
                ttft_ms: None,
                model_id: None,
                provider: None,
                request_id: None,
                http_status: None,
                error_code,
                stop_reason: None,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                is_sidecar: false,
            };
            state.records.push(record.clone());
            record
        };
        self.observer.telemetry(&self.session_id, &record);
    }

    /// Converts any still-in-flight LLM stream or tool execution into `Aborted`
    /// telemetry entries (used during cancellation settlement).
    pub(crate) fn flush_in_flight_aborted(&self) {
        let flushed = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut pending: Vec<InvocationTelemetryRecord> = Vec::new();
            let mut llms: Vec<(u64, InFlightLlmCall)> =
                state.in_flight_llms.drain().collect();
            llms.sort_by_key(|(flight_id, _)| *flight_id);
            for (_, inflight) in llms {
                pending.push(InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::LlmCall,
                    status: InvocationTelemetryStatus::Aborted,
                    turn_index: self.turn_index,
                    turn_id: self.turn_id.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    started_at_ms: inflight.started_at_ms,
                    duration_ms: Some(elapsed_ms(inflight.started_instant)),
                    ttft_ms: inflight.ttft_ms,
                    model_id: inflight.model_id,
                    provider: inflight.provider,
                    request_id: inflight.request_id,
                    http_status: None,
                    error_code: Some("aborted".to_owned()),
                    stop_reason: Some("aborted".to_owned()),
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    is_sidecar: false,
                });
            }
            let mut tools: Vec<(String, InFlightToolCall)> =
                state.in_flight_tools.drain().collect();
            tools.sort_by_key(|(_, inflight)| inflight.started_at_ms);
            for (call_id, inflight) in tools {
                pending.push(InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::ToolCall,
                    status: InvocationTelemetryStatus::Aborted,
                    turn_index: self.turn_index,
                    turn_id: self.turn_id.clone(),
                    tool_call_id: sanitize_telemetry_token(
                        &call_id,
                        MAX_TELEMETRY_IDENTIFIER_CHARS,
                    ),
                    tool_name: inflight.tool_name,
                    started_at_ms: inflight.started_at_ms,
                    duration_ms: Some(elapsed_ms(inflight.started_instant)),
                    ttft_ms: None,
                    model_id: None,
                    provider: None,
                    request_id: None,
                    http_status: None,
                    error_code: Some("aborted".to_owned()),
                    stop_reason: None,
                    input_tokens: None,
                    output_tokens: None,
                    cache_read_tokens: None,
                    cache_write_tokens: None,
                    is_sidecar: false,
                });
            }
            state.records.extend(pending.iter().cloned());
            pending
        };
        for record in &flushed {
            self.observer.telemetry(&self.session_id, record);
        }
    }

    pub(crate) fn drain(&self) -> Vec<InvocationTelemetryRecord> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut state.records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::instrument_stream_fn;
    use crate::types::CancelToken;
    use rpi_ai::types::{
        Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
        ErrorReason, StopReason, Usage,
    };
    use std::time::Duration;

    #[derive(Default)]
    struct TelemetryRecorder {
        pushed: Mutex<Vec<InvocationTelemetryRecord>>,
    }

    impl TurnObserver for TelemetryRecorder {
        fn telemetry(
            &self,
            _session: &str,
            record: &InvocationTelemetryRecord,
        ) {
            self.pushed
                .lock()
                .expect("telemetry mutex")
                .push(record.clone());
        }
    }

    #[test]
    fn normalize_rpi_usage_sums_cache_into_otel_total_input_and_drops_zeros() {
        let usage = Usage {
            input: 200,
            output: 50,
            cache_read: 800,
            cache_write: 100,
            cache_write_1h: None,
            reasoning: None,
            total_tokens: 1150,
            cost: rpi_ai::types::UsageCost::default(),
        };
        let normalized =
            normalize_rpi_usage(&usage).expect("non-zero usage normalizes");
        assert_eq!(normalized.total_input, 1100);
        assert_eq!(normalized.output, 50);
        assert_eq!(normalized.cache_read, Some(800));
        assert_eq!(normalized.cache_write, Some(100));
        assert!(normalized.cache_read.unwrap_or(0) <= normalized.total_input);

        let negative_clamped = Usage {
            input: -10,
            output: 0,
            cache_read: 0,
            cache_write: 0,
            ..Usage::zero()
        };
        assert_eq!(normalize_rpi_usage(&negative_clamped), None);
        assert_eq!(normalize_rpi_usage(&Usage::zero()), None);
    }

    #[test]
    fn parse_provider_error_meta_covers_http_transport_sse_and_abort_matrix() {
        assert_eq!(
            parse_provider_error_meta(
                Some(
                    r#"http error 429: {"error":{"code":"rate_limit_exceeded","message":"slow down"}}"#
                ),
                false,
            ),
            (Some(429), Some("rate_limit_exceeded".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some(
                    r#"http error 500: {"error":{"type":"server_error","message":"boom"}}"#
                ),
                false,
            ),
            (Some(500), Some("server_error".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some(r#"http error 400: {"code":"context_length_exceeded"}"#),
                false,
            ),
            (Some(400), Some("context_length_exceeded".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some(
                    "http error 408: stream idle timeout: no response bytes received"
                ),
                false,
            ),
            (Some(408), Some("stream_idle_timeout".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some(
                    "http error: http transport error (connect=false, timed_out=true, request=false, body=false): operation timed out"
                ),
                false,
            ),
            (None, Some("timeout".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some(
                    "http transport error (connect=true, timed_out=false, request=false, body=false): refused"
                ),
                false,
            ),
            (None, Some("transport_error".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some("sse error: interrupted sse body: unexpected eof"),
                false,
            ),
            (None, Some("sse_interrupted".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some("sse error: error reading sse body: invalid utf8"),
                false,
            ),
            (None, Some("sse_read_error".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some("Stream ended without finish_reason"),
                false,
            ),
            (None, Some("missing_finish_reason".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some("Provider finish_reason: content_filter"),
                false,
            ),
            (None, Some("finish_reason:content_filter".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(
                Some("upstream stream terminated unexpectedly"),
                false,
            ),
            (None, Some("provider_error".to_owned()))
        );
        assert_eq!(
            parse_provider_error_meta(Some("Request was aborted"), true),
            (None, Some("aborted".to_owned()))
        );
        assert_eq!(parse_provider_error_meta(None, false), (None, None));
    }

    #[test]
    fn serialized_record_stays_compact_and_omits_absent_fields() {
        let record = InvocationTelemetryRecord {
            kind: InvocationTelemetryKind::LlmCall,
            status: InvocationTelemetryStatus::Ok,
            turn_index: 1,
            turn_id: Some("turn-123".to_owned()),
            tool_call_id: None,
            tool_name: None,
            started_at_ms: 1_764_840_000_000,
            duration_ms: Some(420),
            ttft_ms: Some(115),
            model_id: Some("deepseek-v4".to_owned()),
            provider: Some("flowy".to_owned()),
            request_id: Some("req-abc".to_owned()),
            http_status: Some(200),
            error_code: None,
            stop_reason: Some("stop".to_owned()),
            input_tokens: Some(1100),
            output_tokens: Some(50),
            cache_read_tokens: Some(800),
            cache_write_tokens: None,
            is_sidecar: false,
        };
        let encoded = serde_json::to_string(&record).expect("serialize");
        assert!(
            encoded.len() < 320,
            "telemetry json should remain compact: {encoded}"
        );
        assert!(!encoded.contains("tool_call_id"));
        assert!(!encoded.contains("error_code"));
        assert!(!encoded.contains("is_sidecar"));
        let decoded: InvocationTelemetryRecord =
            serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(decoded, record);

        let mut sidecar = record;
        sidecar.is_sidecar = true;
        let sidecar_encoded =
            serde_json::to_string(&sidecar).expect("serialize sidecar");
        assert!(sidecar_encoded.contains("\"is_sidecar\":true"));
        let sidecar_decoded: InvocationTelemetryRecord =
            serde_json::from_str(&sidecar_encoded)
                .expect("deserialize sidecar");
        assert_eq!(sidecar_decoded, sidecar);
    }

    #[tokio::test]
    async fn instrument_stream_fn_measures_true_ttft_skipping_start_event() {
        let observer = Arc::new(TelemetryRecorder::default());
        let observer_trait: Arc<dyn TurnObserver> = observer.clone();
        let collector = Arc::new(TurnTelemetryCollector::new(
            "sess-1".to_owned(),
            2,
            Some("turn-ttft".to_owned()),
            observer_trait,
        ));
        let cancel = CancelToken::new();
        let inner = rpi_agent::stream_fn(|model, _, _| {
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            let mut msg = AssistantMessage::empty(
                Api::OpenaiCompletions,
                "flowy",
                model.id.clone(),
                0,
            );
            msg.response_model = Some("deepseek-v4-actual".to_owned());
            msg.response_id = Some("chatcmpl-999".to_owned());
            msg.stop_reason = StopReason::Stop;
            msg.content = vec![Content::text("hello")];
            msg.usage = Usage {
                input: 200,
                output: 50,
                cache_read: 800,
                cache_write: 100,
                total_tokens: 1150,
                ..Usage::zero()
            };
            tokio::spawn(async move {
                // Start fires immediately on HTTP 200 headers before first token.
                producer
                    .push(AssistantMessageEvent::Start {
                        partial: Arc::new(msg.clone()),
                    })
                    .await;
                tokio::time::sleep(Duration::from_millis(60)).await;
                producer
                    .push(AssistantMessageEvent::TextDelta {
                        content_index: 0,
                        delta: "hello".to_owned(),
                        partial: Arc::new(msg.clone()),
                    })
                    .await;
                tokio::time::sleep(Duration::from_millis(20)).await;
                producer
                    .push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message: msg,
                    })
                    .await;
            });
            consumer
        });

        let wrapped = instrument_stream_fn(
            inner,
            Arc::clone(&collector),
            2,
            Some("turn-ttft".to_owned()),
            cancel,
        );
        let model = rpi_ai::Model::new(
            "deepseek-v4".to_owned(),
            "deepseek-v4".to_owned(),
            Api::OpenaiCompletions,
            "flowy".to_owned(),
            "https://example.invalid".to_owned(),
        );
        let mut consumer = wrapped(
            &model,
            &rpi_ai::types::Context::default(),
            &rpi_ai::provider::SimpleStreamOptions::default(),
        );
        while consumer.next().await.is_some() {}

        let records = collector.drain();
        assert_eq!(records.len(), 1);
        let rec = &records[0];
        assert_eq!(rec.kind, InvocationTelemetryKind::LlmCall);
        assert_eq!(rec.status, InvocationTelemetryStatus::Ok);
        assert_eq!(rec.turn_index, 2);
        assert_eq!(rec.turn_id.as_deref(), Some("turn-ttft"));
        assert_eq!(rec.model_id.as_deref(), Some("deepseek-v4-actual"));
        assert_eq!(rec.provider.as_deref(), Some("flowy"));
        assert_eq!(rec.request_id.as_deref(), Some("chatcmpl-999"));
        assert_eq!(rec.http_status, Some(200));
        assert_eq!(rec.stop_reason.as_deref(), Some("stop"));
        assert_eq!(rec.input_tokens, Some(1100));
        assert_eq!(rec.output_tokens, Some(50));
        assert_eq!(rec.cache_read_tokens, Some(800));
        assert_eq!(rec.cache_write_tokens, Some(100));
        let ttft = rec.ttft_ms.expect("ttft measured");
        let dur = rec.duration_ms.expect("duration measured");
        assert!(
            ttft >= 40,
            "ttft must skip immediate Start event and wait for first delta, got {ttft}ms"
        );
        assert!(dur >= ttft, "duration ({dur}ms) must be >= ttft ({ttft}ms)");
        assert_eq!(observer.pushed.lock().expect("pushed").len(), 1);
    }

    #[tokio::test]
    async fn instrument_stream_fn_records_error_metadata_and_premature_drop_abort()
     {
        let observer = Arc::new(TelemetryRecorder::default());
        let observer_trait: Arc<dyn TurnObserver> = observer.clone();
        let collector = Arc::new(TurnTelemetryCollector::new(
            "sess-2".to_owned(),
            0,
            None,
            observer_trait,
        ));
        let model = rpi_ai::Model::new(
            "deepseek-v4".to_owned(),
            "deepseek-v4".to_owned(),
            Api::OpenaiCompletions,
            "flowy".to_owned(),
            "https://example.invalid".to_owned(),
        );

        // 1. Error event with HTTP 429 JSON error code.
        let err_inner = rpi_agent::stream_fn(|m, _, _| {
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            let err_msg = AssistantMessage::terminal(
                Api::OpenaiCompletions,
                "flowy",
                m.id.clone(),
                StopReason::Error,
                r#"http error 429: {"error":{"code":"rate_limit_exceeded"}}"#,
                0,
            );
            tokio::spawn(async move {
                producer
                    .push(AssistantMessageEvent::Error {
                        reason: ErrorReason::Error,
                        error: err_msg,
                    })
                    .await;
            });
            consumer
        });
        let err_wrapped = instrument_stream_fn(
            err_inner,
            Arc::clone(&collector),
            0,
            None,
            CancelToken::new(),
        );
        let mut consumer = err_wrapped(
            &model,
            &rpi_ai::types::Context::default(),
            &rpi_ai::provider::SimpleStreamOptions::default(),
        );
        while consumer.next().await.is_some() {}

        let err_records = collector.drain();
        assert_eq!(err_records.len(), 1);
        assert_eq!(err_records[0].status, InvocationTelemetryStatus::Error);
        assert_eq!(err_records[0].http_status, Some(429));
        assert_eq!(
            err_records[0].error_code.as_deref(),
            Some("rate_limit_exceeded")
        );
        assert_eq!(err_records[0].ttft_ms, None);
        assert_eq!(err_records[0].input_tokens, None);

        // 2. Premature consumer drop triggers Drop guard -> Aborted span.
        let started_notify = Arc::new(tokio::sync::Notify::new());
        let started_signal = Arc::clone(&started_notify);
        let drop_inner = rpi_agent::stream_fn(move |m, _, _| {
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            let signal = Arc::clone(&started_signal);
            let partial = AssistantMessage::empty(
                Api::OpenaiCompletions,
                "flowy",
                m.id.clone(),
                0,
            );
            tokio::spawn(async move {
                producer
                    .push(AssistantMessageEvent::Start {
                        partial: Arc::new(partial),
                    })
                    .await;
                signal.notify_one();
                std::future::pending::<()>().await;
            });
            consumer
        });
        let drop_wrapped = instrument_stream_fn(
            drop_inner,
            Arc::clone(&collector),
            0,
            None,
            CancelToken::new(),
        );
        let mut drop_consumer = drop_wrapped(
            &model,
            &rpi_ai::types::Context::default(),
            &rpi_ai::provider::SimpleStreamOptions::default(),
        );
        let first = drop_consumer.next().await;
        assert!(matches!(first, Some(AssistantMessageEvent::Start { .. })));
        started_notify.notified().await;
        drop(drop_consumer);

        // Allow spawned forwarding task to observe cancellation and run Drop guard.
        let mut drained = Vec::new();
        for _ in 0..400 {
            drained = collector.drain();
            if !drained.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].kind, InvocationTelemetryKind::LlmCall);
        assert_eq!(drained[0].status, InvocationTelemetryStatus::Aborted);
        assert_eq!(drained[0].error_code.as_deref(), Some("aborted"));
        assert_eq!(drained[0].stop_reason.as_deref(), Some("aborted"));
        assert_eq!(drained[0].ttft_ms, None);
    }

    #[test]
    fn flush_in_flight_aborted_records_open_tools_and_llms_exactly_once() {
        let observer = Arc::new(TelemetryRecorder::default());
        let observer_trait: Arc<dyn TurnObserver> = observer.clone();
        let collector = TurnTelemetryCollector::new(
            "sess-flush".to_owned(),
            3,
            Some("turn-flush".to_owned()),
            observer_trait,
        );

        let flight_id = collector.begin_llm_call(
            Some("deepseek-v4".to_owned()),
            Some("flowy".to_owned()),
            1_000,
            Instant::now(),
        );
        collector.mark_llm_ttft(flight_id, 77);
        collector.record_tool_start("call-open", "shell_exec");
        collector.record_tool_start("call-done", "read_file");
        collector.record_tool_end(
            "call-done",
            "read_file",
            &serde_json::Value::Null,
            false,
            false,
        );

        // Flush twice to verify idempotency and zero duplicate records.
        collector.flush_in_flight_aborted();
        collector.flush_in_flight_aborted();

        // Late finish on an already-flushed LLM flight must be a no-op.
        let late_settled = collector.finish_llm_call(
            flight_id,
            InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::LlmCall,
                status: InvocationTelemetryStatus::Ok,
                turn_index: 3,
                turn_id: Some("turn-flush".to_owned()),
                tool_call_id: None,
                tool_name: None,
                started_at_ms: 1_000,
                duration_ms: Some(100),
                ttft_ms: Some(77),
                model_id: Some("deepseek-v4".to_owned()),
                provider: Some("flowy".to_owned()),
                request_id: None,
                http_status: Some(200),
                error_code: None,
                stop_reason: Some("stop".to_owned()),
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
                is_sidecar: false,
            },
        );
        assert!(!late_settled, "already-flushed flight must not re-record");

        let records = collector.drain();
        assert_eq!(records.len(), 3);
        assert_eq!(observer.pushed.lock().expect("pushed").len(), 3);

        let llm_aborted: Vec<_> = records
            .iter()
            .filter(|rec| rec.kind == InvocationTelemetryKind::LlmCall)
            .collect();
        assert_eq!(llm_aborted.len(), 1);
        assert_eq!(llm_aborted[0].status, InvocationTelemetryStatus::Aborted);
        assert_eq!(llm_aborted[0].ttft_ms, Some(77));
        assert_eq!(llm_aborted[0].error_code.as_deref(), Some("aborted"));

        let open_tool_aborted: Vec<_> = records
            .iter()
            .filter(|rec| rec.tool_call_id.as_deref() == Some("call-open"))
            .collect();
        assert_eq!(open_tool_aborted.len(), 1);
        assert_eq!(
            open_tool_aborted[0].kind,
            InvocationTelemetryKind::ToolCall
        );
        assert_eq!(
            open_tool_aborted[0].status,
            InvocationTelemetryStatus::Aborted
        );
        assert_eq!(
            open_tool_aborted[0].tool_name.as_deref(),
            Some("shell_exec")
        );
        assert_eq!(open_tool_aborted[0].error_code.as_deref(), Some("aborted"));
        assert!(open_tool_aborted[0].duration_ms.is_some());

        let done_tool: Vec<_> = records
            .iter()
            .filter(|rec| rec.tool_call_id.as_deref() == Some("call-done"))
            .collect();
        assert_eq!(done_tool.len(), 1);
        assert_eq!(done_tool[0].status, InvocationTelemetryStatus::Ok);
    }
}
