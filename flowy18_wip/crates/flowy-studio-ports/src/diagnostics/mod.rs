//! Pure UI-free diagnostics span projection, telemetry, and export helpers.
//!
//! Single source of truth for both the Diagnostics drawer tab and window-root
//! `BoardModal::AgentTrace`.

mod export;
mod spans;
#[cfg(test)]
mod tests;

use flowy_agent::{
    InvocationTelemetryRecord, InvocationTelemetryStatus, TurnStatus,
};
use serde::Serialize;

use crate::trace::{clip_error_tail, redact_trace_text_with_limit};
use crate::{TraceFilter, clip_label, display_path_str, redact_trace_text};

pub use export::{
    format_diagnostic_summary, format_diagnostics_jsonl, format_span_copy_text,
};
pub use spans::{collect_session_diagnostics, project_diagnostic_spans};

/// Maximum UTF-8 byte budget retained per diagnostic payload after full-token
/// redaction.
pub const MAX_DIAGNOSTIC_PAYLOAD_BYTES: usize = 4096;

/// Hard upper bound on total clipboard bytes emitted by JSONL / bundle copy.
pub const MAX_DIAGNOSTIC_CLIPBOARD_BYTES: usize = 256 * 1024;

/// Explicit suffix appended when a diagnostic payload exceeds
/// [`MAX_DIAGNOSTIC_PAYLOAD_BYTES`].
pub const DIAGNOSTIC_TRUNCATION_MARKER: &str = "\n... [truncated]";

const MAX_DIAGNOSTIC_SPANS: usize = 500;

/// Semantic category for one invocation span inside the session timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationKind {
    Turn,
    LlmCall,
    ToolCall,
    Verification,
    Delegation,
    Error,
}

/// Lifecycle status of one invocation span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationStatus {
    Running,
    Ok,
    Warn,
    Error,
}

/// Provenance accuracy of a context-window report (Phase 1 local estimate vs.
/// Phase 2 provider-reported token telemetry).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextAccuracy {
    #[default]
    Estimated,
    ProviderReported,
}

/// Reserved Phase 2 per-call telemetry slot (`None` in Phase 1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct InvocationTelemetry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
}

/// Single redacted invocation event shown in the Diagnostics timeline and
/// `BoardModal::AgentTrace`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InvocationSpan {
    pub span_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    pub turn_index: usize,
    pub turn_title: String,
    pub agent_id: String,
    pub kind: InvocationKind,
    pub name: String,
    pub status: InvocationStatus,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_payload: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_payload: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<InvocationTelemetry>,
}

impl InvocationSpan {
    /// Returns `true` when this span represents a warning or error event.
    #[must_use]
    pub const fn is_warn_or_error(&self) -> bool {
        matches!(
            self.status,
            InvocationStatus::Warn | InvocationStatus::Error
        )
    }

    /// Returns `true` when this span passes `filter`.
    #[must_use]
    pub const fn matches_filter(&self, filter: TraceFilter) -> bool {
        match filter {
            TraceFilter::All => true,
            TraceFilter::WarnAndError => self.is_warn_or_error(),
        }
    }
}

/// Redacts secrets in full before UTF-8-safe truncation to
/// [`MAX_DIAGNOSTIC_PAYLOAD_BYTES`].
///
/// Every token straddling the byte boundary is scanned and redacted in full
/// before clamping, and an explicit truncation marker is appended when clipped.
#[must_use]
pub fn redact_diagnostic_payload(raw: &str) -> String {
    redact_trace_text_with_limit(
        raw,
        MAX_DIAGNOSTIC_PAYLOAD_BYTES,
        DIAGNOSTIC_TRUNCATION_MARKER,
    )
}

fn format_redacted_arguments(arguments_json: &str) -> Option<String> {
    let trimmed = arguments_json.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Pretty-print small JSON arguments for readability; skip JSON parse on
    // huge payloads (> 16 KB) so hostile payloads stay O(1) bounded.
    if trimmed.len() <= 16 * 1024
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Ok(pretty) = serde_json::to_string_pretty(&value)
    {
        return Some(redact_diagnostic_payload(&pretty));
    }
    Some(redact_diagnostic_payload(trimmed))
}

/// Redacts the full label prefix (completing any token straddling the scan
/// boundary) before head-clipping so secrets straddling `max_chars` never leak.
fn redact_then_clip_label(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() || max_chars == 0 {
        return String::new();
    }
    let scan_limit =
        MAX_DIAGNOSTIC_PAYLOAD_BYTES.max(max_chars.saturating_mul(4));
    let redacted = redact_trace_text_with_limit(trimmed, scan_limit, "");
    clip_label(&redacted, max_chars)
}

/// Redacts error text BEFORE tail-clipping so arming keywords (`Bearer`,
/// `api_key=`, `sk-`) earlier on the final error line never get sliced off
/// prior to redaction.
fn redact_then_clip_error_tail(
    raw: &str,
    already_redacted: &str,
    max_chars: usize,
) -> String {
    if raw.len() <= MAX_DIAGNOSTIC_PAYLOAD_BYTES {
        return clip_error_tail(already_redacted, max_chars);
    }
    let mut non_empty = raw
        .lines()
        .rev()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let Some(last) = non_empty.next() else {
        return String::new();
    };
    // Avoid scanning giant single-line blobs (>4KB); fall back to the already
    // redacted bounded payload which already masked straddling secrets.
    if last.len() > MAX_DIAGNOSTIC_PAYLOAD_BYTES {
        return clip_error_tail(already_redacted, max_chars);
    }
    let candidate = match non_empty.next() {
        Some(prev) if prev.len() <= MAX_DIAGNOSTIC_PAYLOAD_BYTES => {
            format!("{prev}\n{last}")
        }
        _ => last.to_owned(),
    };
    let redacted_tail =
        redact_trace_text_with_limit(&candidate, usize::MAX, "");
    clip_error_tail(&redacted_tail, max_chars)
}

fn summarize_tool_span(
    target: &str,
    redacted_output: Option<&str>,
    is_error: bool,
    running: bool,
) -> String {
    if is_error && let Some(out) = redacted_output {
        let tail = clip_error_tail(out, 120);
        if !tail.trim().is_empty() {
            return tail;
        }
    }
    let clean_target = redact_then_clip_label(&display_path_str(target), 120);
    if !clean_target.trim().is_empty() {
        return clean_target;
    }
    if let Some(out) = redacted_output {
        let snippet = clip_label(out, 120);
        if !snippet.trim().is_empty() {
            return snippet;
        }
    }
    if running {
        "running".to_owned()
    } else {
        String::new()
    }
}

fn format_telemetry_tokens(tokens: u64) -> String {
    if tokens >= 1_000 {
        format!("{:.1}K", (tokens as f64) / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn to_redacted_telemetry(
    record: &InvocationTelemetryRecord,
) -> InvocationTelemetry {
    InvocationTelemetry {
        started_at_ms: (record.started_at_ms > 0)
            .then_some(record.started_at_ms),
        duration_ms: record.duration_ms,
        ttft_ms: record.ttft_ms,
        model_id: record.model_id.as_deref().map(redact_trace_text),
        provider: record.provider.as_deref().map(redact_trace_text),
        request_id: record.request_id.as_deref().map(redact_trace_text),
        http_status: record.http_status,
        error_code: record.error_code.as_deref().map(redact_trace_text),
        stop_reason: record.stop_reason.as_deref().map(redact_trace_text),
        input_tokens: record.input_tokens,
        output_tokens: record.output_tokens,
        cache_read_tokens: record.cache_read_tokens,
        cache_write_tokens: record.cache_write_tokens,
    }
}

fn summarize_llm_telemetry(
    status: InvocationTelemetryStatus,
    tel: &InvocationTelemetry,
) -> String {
    let mut parts = Vec::new();
    match status {
        InvocationTelemetryStatus::Error => {
            if let Some(code) = tel.http_status {
                parts.push(format!("HTTP {code}"));
            }
            if let Some(err_code) = tel
                .error_code
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                parts.push(err_code.to_owned());
            }
            if let Some(ttft) = tel.ttft_ms {
                parts.push(format!("TTFT {ttft}ms"));
            }
            if tel.input_tokens.is_some() || tel.output_tokens.is_some() {
                let inp =
                    format_telemetry_tokens(tel.input_tokens.unwrap_or(0));
                let out =
                    format_telemetry_tokens(tel.output_tokens.unwrap_or(0));
                parts.push(format!("{inp} in / {out} out"));
            }
            if parts.is_empty()
                && let Some(reason) = tel.stop_reason.as_deref()
            {
                parts.push(reason.to_owned());
            }
        }
        InvocationTelemetryStatus::Aborted => {
            parts.push("aborted".to_owned());
            if let Some(ttft) = tel.ttft_ms {
                parts.push(format!("TTFT {ttft}ms"));
            }
            if tel.input_tokens.is_some() || tel.output_tokens.is_some() {
                let inp =
                    format_telemetry_tokens(tel.input_tokens.unwrap_or(0));
                let out =
                    format_telemetry_tokens(tel.output_tokens.unwrap_or(0));
                parts.push(format!("{inp} in / {out} out"));
            }
        }
        InvocationTelemetryStatus::Ok | InvocationTelemetryStatus::Warn => {
            if tel.input_tokens.is_some() || tel.output_tokens.is_some() {
                let inp =
                    format_telemetry_tokens(tel.input_tokens.unwrap_or(0));
                let out =
                    format_telemetry_tokens(tel.output_tokens.unwrap_or(0));
                let token_part = match tel.cache_read_tokens.filter(|&n| n > 0)
                {
                    Some(cached) => format!(
                        "{inp} in ({} cached) / {out} out",
                        format_telemetry_tokens(cached)
                    ),
                    None => format!("{inp} in / {out} out"),
                };
                parts.push(token_part);
            }
            if let Some(ttft) = tel.ttft_ms {
                parts.push(format!("TTFT {ttft}ms"));
            }
            if let Some(reason) = tel
                .stop_reason
                .as_deref()
                .filter(|value| !value.trim().is_empty())
            {
                parts.push(reason.to_owned());
            }
        }
    }
    parts.join(" | ")
}

fn build_llm_telemetry_span(
    session_id: &str,
    rec: &InvocationTelemetryRecord,
    seq: usize,
    turn_title: String,
) -> InvocationSpan {
    let telemetry = to_redacted_telemetry(rec);
    let status = match rec.status {
        InvocationTelemetryStatus::Ok => InvocationStatus::Ok,
        InvocationTelemetryStatus::Warn
        | InvocationTelemetryStatus::Aborted => InvocationStatus::Warn,
        InvocationTelemetryStatus::Error => InvocationStatus::Error,
    };
    let name = telemetry
        .model_id
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "llm_call".to_owned());
    let summary = summarize_llm_telemetry(rec.status, &telemetry);
    let error_message = (status == InvocationStatus::Error
        && !summary.is_empty())
    .then(|| summary.clone());
    InvocationSpan {
        span_id: format!("t{}-llm-{seq}", rec.turn_index + 1),
        parent_span_id: None,
        turn_index: rec.turn_index,
        turn_title,
        agent_id: session_id.to_owned(),
        kind: InvocationKind::LlmCall,
        name,
        status,
        summary,
        input_payload: None,
        output_payload: None,
        error_message,
        tool_call_id: None,
        report_id: None,
        telemetry: Some(telemetry),
    }
}

fn build_active_status_span(
    session_id: &str,
    last_turn: usize,
    last_title: String,
    active_status: Option<&TurnStatus>,
) -> Option<InvocationSpan> {
    match active_status {
        Some(TurnStatus::Error { message }) => {
            let redacted = redact_diagnostic_payload(message);
            let summary = redact_then_clip_error_tail(message, &redacted, 120);
            Some(InvocationSpan {
                span_id: format!("t{}-turn-error", last_turn + 1),
                parent_span_id: None,
                turn_index: last_turn,
                turn_title: last_title,
                agent_id: session_id.to_owned(),
                kind: InvocationKind::Error,
                name: "turn_error".to_owned(),
                status: InvocationStatus::Error,
                summary,
                input_payload: None,
                output_payload: None,
                error_message: Some(redacted),
                tool_call_id: None,
                report_id: None,
                telemetry: None,
            })
        }
        Some(TurnStatus::DeliveryFailed) => Some(InvocationSpan {
            span_id: format!("t{}-delivery-failed", last_turn + 1),
            parent_span_id: None,
            turn_index: last_turn,
            turn_title: last_title,
            agent_id: session_id.to_owned(),
            kind: InvocationKind::Error,
            name: "delivery_failed".to_owned(),
            status: InvocationStatus::Error,
            summary: "delivery_failed".to_owned(),
            input_payload: None,
            output_payload: None,
            error_message: Some("delivery_failed".to_owned()),
            tool_call_id: None,
            report_id: None,
            telemetry: None,
        }),
        _ => None,
    }
}
