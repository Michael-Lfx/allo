//! Pure UI-free diagnostics span projection, Phase 2 telemetry slot, and
//! redacted clipboard export helpers (single source of truth for both the
//! Diagnostics drawer tab and window-root `BoardModal::AgentTrace`).

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    AcceptedMessage, AgentHandle, ChatLine, InvocationTelemetryKind,
    InvocationTelemetryRecord, InvocationTelemetryStatus, ReceiptState,
    SessionInvocationRecord, TurnStatus,
};
use serde::Serialize;

use super::trace::{clip_error_tail, redact_trace_text_with_limit};
use super::{
    TraceFilter, UNASSIGNED_QUEUE_SESSION_ID, basename, clip_label,
    display_path_str, redact_trace_text, short_id,
};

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

/// Pure span projection helper taking pre-fetched lines, tool invocation
/// records, and persisted/live telemetry records (used directly by
/// `collect_session_diagnostics` and deterministic unit tests).
#[must_use]
pub fn project_diagnostic_spans(
    session_id: &str,
    lines: &[ChatLine],
    invocations: &[SessionInvocationRecord],
    telemetry_records: &[InvocationTelemetryRecord],
    active_status: Option<&TurnStatus>,
) -> Vec<InvocationSpan> {
    let mut spans = Vec::new();
    let mut span_tel_order: Vec<Option<usize>> = Vec::new();
    let mut turn_titles: HashMap<usize, String> = HashMap::new();
    let mut inv_by_id: HashMap<&str, &SessionInvocationRecord> = HashMap::new();
    for rec in invocations {
        if !rec.tool_call_id.is_empty() {
            inv_by_id.insert(rec.tool_call_id.as_str(), rec);
        }
    }
    let mut tool_telemetry_by_id: HashMap<
        &str,
        (usize, &InvocationTelemetryRecord),
    > = HashMap::new();
    for (tel_idx, rec) in telemetry_records.iter().enumerate() {
        if rec.kind == InvocationTelemetryKind::ToolCall
            && let Some(call_id) = rec
                .tool_call_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
        {
            tool_telemetry_by_id.insert(call_id, (tel_idx, rec));
        }
    }

    let mut seen_call_ids: HashSet<String> = HashSet::new();
    let mut current_turn: Option<usize> = None;
    let mut current_title = String::new();
    let mut line_ix = 0;

    while line_ix < lines.len() {
        let turn_ix = current_turn.unwrap_or(0);
        match &lines[line_ix] {
            ChatLine::User { text, .. } => {
                let next_turn = current_turn.map_or(0, |t| t + 1);
                current_turn = Some(next_turn);
                current_title = redact_then_clip_label(text, 84);
                turn_titles.insert(next_turn, current_title.clone());
            }
            ChatLine::ToolCall {
                name,
                target,
                call_id,
                running,
            } => {
                let paired_line_result = match lines.get(line_ix + 1) {
                    Some(ChatLine::ToolResult { text, is_error }) => {
                        line_ix += 1;
                        Some((text.as_str(), *is_error))
                    }
                    _ => None,
                };
                let inv_rec = (!call_id.is_empty())
                    .then(|| inv_by_id.get(call_id.as_str()).copied())
                    .flatten();
                let matched_tel = (!call_id.is_empty())
                    .then(|| {
                        tool_telemetry_by_id.get(call_id.as_str()).copied()
                    })
                    .flatten();
                if !call_id.is_empty() {
                    seen_call_ids.insert(call_id.clone());
                }

                let raw_output = inv_rec
                    .and_then(|rec| rec.output.as_deref())
                    .or_else(|| paired_line_result.map(|(text, _)| text));
                let is_error = inv_rec.is_some_and(|rec| rec.is_error)
                    || paired_line_result.is_some_and(|(_, err)| err);
                let is_running = *running && raw_output.is_none();

                let input_payload = inv_rec
                    .and_then(|rec| {
                        format_redacted_arguments(&rec.arguments_json)
                    })
                    .or_else(|| {
                        let cleaned = display_path_str(target);
                        (!cleaned.trim().is_empty())
                            .then(|| redact_diagnostic_payload(&cleaned))
                    });
                let output_payload = raw_output
                    .filter(|text| !text.trim().is_empty())
                    .map(redact_diagnostic_payload);
                let error_message = is_error.then(|| {
                    output_payload.clone().unwrap_or_else(|| {
                        redact_diagnostic_payload(&display_path_str(target))
                    })
                });
                let status = if is_running {
                    InvocationStatus::Running
                } else if is_error {
                    InvocationStatus::Error
                } else if matched_tel.is_some_and(|(_, rec)| {
                    rec.status == InvocationTelemetryStatus::Aborted
                }) {
                    InvocationStatus::Warn
                } else {
                    InvocationStatus::Ok
                };
                let span_id = if call_id.is_empty() {
                    format!("t{}-tool-{}", turn_ix + 1, spans.len() + 1)
                } else {
                    format!("t{}-tool-{call_id}", turn_ix + 1)
                };

                let summary = summarize_tool_span(
                    target,
                    output_payload.as_deref(),
                    is_error,
                    is_running,
                );
                spans.push(InvocationSpan {
                    span_id,
                    parent_span_id: None,
                    turn_index: turn_ix,
                    turn_title: current_title.clone(),
                    agent_id: session_id.to_owned(),
                    kind: InvocationKind::ToolCall,
                    name: redact_trace_text(name),
                    status,
                    summary,
                    input_payload,
                    output_payload,
                    error_message,
                    tool_call_id: (!call_id.is_empty())
                        .then(|| call_id.clone()),
                    report_id: None,
                    telemetry: matched_tel
                        .map(|(_, rec)| to_redacted_telemetry(rec)),
                });
                span_tel_order.push(matched_tel.map(|(ord, _)| ord));
            }
            ChatLine::ToolResult { text, is_error } if *is_error => {
                let redacted = redact_diagnostic_payload(text);
                let summary = redact_then_clip_error_tail(text, &redacted, 120);
                spans.push(InvocationSpan {
                    span_id: format!(
                        "t{}-err-{}",
                        turn_ix + 1,
                        spans.len() + 1
                    ),
                    parent_span_id: None,
                    turn_index: turn_ix,
                    turn_title: current_title.clone(),
                    agent_id: session_id.to_owned(),
                    kind: InvocationKind::Error,
                    name: "tool_error".to_owned(),
                    status: InvocationStatus::Error,
                    summary,
                    input_payload: None,
                    output_payload: Some(redacted.clone()),
                    error_message: Some(redacted),
                    tool_call_id: None,
                    report_id: None,
                    telemetry: None,
                });
                span_tel_order.push(None);
            }
            ChatLine::Verification {
                report_id,
                artifact_path,
                artifact_hash,
                ok,
                issues,
                override_used,
                provenance_warnings,
                source_session_id,
                ..
            } => {
                let status = if *ok && provenance_warnings.is_empty() {
                    InvocationStatus::Ok
                } else if *override_used || *ok {
                    InvocationStatus::Warn
                } else {
                    InvocationStatus::Error
                };
                let short_hash: String =
                    artifact_hash.chars().take(12).collect();
                let safe_name = redact_trace_text(&basename(artifact_path));
                let mut details = vec![format!(
                    "report={report_id} ok={ok} override={override_used} sha256={short_hash} file={}",
                    display_path_str(artifact_path)
                )];
                for issue in issues {
                    details.push(format!(
                        "issue: {} | {}",
                        issue.code, issue.field
                    ));
                }
                for warning in provenance_warnings {
                    details.push(format!("warning: {warning}"));
                }
                let redacted_details =
                    redact_diagnostic_payload(&details.join("\n"));
                let summary = if issues.is_empty() {
                    safe_name
                } else {
                    format!("{safe_name} ({} issues)", issues.len())
                };
                spans.push(InvocationSpan {
                    span_id: format!("t{}-verify-{report_id}", turn_ix + 1),
                    parent_span_id: None,
                    turn_index: turn_ix,
                    turn_title: current_title.clone(),
                    agent_id: source_session_id
                        .clone()
                        .unwrap_or_else(|| session_id.to_owned()),
                    kind: InvocationKind::Verification,
                    name: if *override_used {
                        "verify_override".to_owned()
                    } else {
                        "verify_result".to_owned()
                    },
                    status,
                    summary,
                    input_payload: None,
                    output_payload: Some(redacted_details.clone()),
                    error_message: matches!(status, InvocationStatus::Error)
                        .then_some(redacted_details),
                    tool_call_id: None,
                    report_id: Some(report_id.clone()),
                    telemetry: None,
                });
                span_tel_order.push(None);
            }
            ChatLine::TaskReceipt { task_id, goal } => {
                let redacted_goal = redact_diagnostic_payload(goal);
                let summary = clip_label(&redacted_goal, 100);
                spans.push(InvocationSpan {
                    span_id: format!("t{}-deleg-{task_id}", turn_ix + 1),
                    parent_span_id: None,
                    turn_index: turn_ix,
                    turn_title: current_title.clone(),
                    agent_id: session_id.to_owned(),
                    kind: InvocationKind::Delegation,
                    name: format!("task_receipt | {}", short_id(task_id)),
                    status: InvocationStatus::Ok,
                    summary,
                    input_payload: Some(redacted_goal),
                    output_payload: None,
                    error_message: None,
                    tool_call_id: None,
                    report_id: None,
                    telemetry: None,
                });
                span_tel_order.push(None);
            }
            _ => {}
        }
        line_ix += 1;
    }

    // Append any in-memory engine invocation records not already mirrored in
    // projected lines so raw args/results are never lost.
    for rec in invocations {
        if !rec.tool_call_id.is_empty()
            && seen_call_ids.contains(&rec.tool_call_id)
        {
            continue;
        }
        let matched_tel = (!rec.tool_call_id.is_empty())
            .then(|| {
                tool_telemetry_by_id.get(rec.tool_call_id.as_str()).copied()
            })
            .flatten();
        let raw_output = rec.output.as_deref();
        let is_running = raw_output.is_none();
        let status = if is_running {
            InvocationStatus::Running
        } else if rec.is_error {
            InvocationStatus::Error
        } else if matched_tel.is_some_and(|(_, tel_rec)| {
            tel_rec.status == InvocationTelemetryStatus::Aborted
        }) {
            InvocationStatus::Warn
        } else {
            InvocationStatus::Ok
        };
        let input_payload = format_redacted_arguments(&rec.arguments_json);
        let output_payload = raw_output
            .filter(|text| !text.trim().is_empty())
            .map(redact_diagnostic_payload);
        let error_message = rec.is_error.then(|| {
            output_payload
                .clone()
                .unwrap_or_else(|| "tool_error".to_owned())
        });
        let span_id = if rec.tool_call_id.is_empty() {
            format!("t{}-inv-{}", rec.turn_index + 1, spans.len() + 1)
        } else {
            format!("t{}-tool-{}", rec.turn_index + 1, rec.tool_call_id)
        };
        let title = turn_titles
            .get(&rec.turn_index)
            .cloned()
            .unwrap_or_default();
        let summary = summarize_tool_span(
            "",
            output_payload.as_deref(),
            rec.is_error,
            is_running,
        );
        spans.push(InvocationSpan {
            span_id,
            parent_span_id: None,
            turn_index: rec.turn_index,
            turn_title: title,
            agent_id: session_id.to_owned(),
            kind: InvocationKind::ToolCall,
            name: redact_trace_text(&rec.tool_name),
            status,
            summary,
            input_payload,
            output_payload,
            error_message,
            tool_call_id: (!rec.tool_call_id.is_empty())
                .then(|| rec.tool_call_id.clone()),
            report_id: None,
            telemetry: matched_tel
                .map(|(_, tel_rec)| to_redacted_telemetry(tel_rec)),
        });
        span_tel_order.push(matched_tel.map(|(ord, _)| ord));
    }

    // Interleave LLM invocation spans into their originating turn in true
    // chronological order relative to tool calls recorded in the same turn.
    let mut llm_seq_by_turn: HashMap<usize, usize> = HashMap::new();
    for (tel_idx, rec) in telemetry_records.iter().enumerate() {
        if rec.kind != InvocationTelemetryKind::LlmCall {
            continue;
        }
        let seq = llm_seq_by_turn.entry(rec.turn_index).or_insert(0);
        *seq += 1;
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
        let title = turn_titles
            .get(&rec.turn_index)
            .cloned()
            .unwrap_or_default();
        let llm_span = InvocationSpan {
            span_id: format!("t{}-llm-{seq}", rec.turn_index + 1),
            parent_span_id: None,
            turn_index: rec.turn_index,
            turn_title: title,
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
        };
        let insert_pos = spans
            .iter()
            .enumerate()
            .find_map(|(idx, existing)| {
                if existing.turn_index == rec.turn_index
                    && span_tel_order[idx].is_some_and(|ord| ord > tel_idx)
                {
                    return Some(idx);
                }
                if existing.turn_index > rec.turn_index {
                    return Some(idx);
                }
                None
            })
            .unwrap_or(spans.len());
        spans.insert(insert_pos, llm_span);
        span_tel_order.insert(insert_pos, Some(tel_idx));
    }

    // Project active turn-level error or delivery failure at the tail.
    let last_turn = current_turn
        .or_else(|| spans.iter().map(|s| s.turn_index).max())
        .unwrap_or(0);
    let last_title = turn_titles.get(&last_turn).cloned().unwrap_or_default();
    match active_status {
        Some(TurnStatus::Error { message }) => {
            let redacted = redact_diagnostic_payload(message);
            let summary = redact_then_clip_error_tail(message, &redacted, 120);
            spans.push(InvocationSpan {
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
            });
        }
        Some(TurnStatus::DeliveryFailed) => {
            spans.push(InvocationSpan {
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
            });
        }
        _ => {}
    }

    if spans.len() > MAX_DIAGNOSTIC_SPANS {
        let drop_count = spans.len() - MAX_DIAGNOSTIC_SPANS;
        spans.drain(..drop_count);
    }
    spans
}

/// Projects structured, redacted invocation spans for a single session.
///
/// Combines raw engine invocation records, projected chat lines, visible
/// receipts, work-contract missing items, and active turn errors. Must only be
/// invoked from dirty-cache refresh paths — never inside `Render::render`.
#[must_use]
pub fn collect_session_diagnostics(
    agent: &AgentHandle,
    session_id: &str,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    active_status: Option<&TurnStatus>,
) -> Vec<InvocationSpan> {
    let is_unassigned = session_id == UNASSIGNED_QUEUE_SESSION_ID;
    let lines = if is_unassigned {
        Vec::new()
    } else {
        agent.session_lines(session_id)
    };
    let invocations = if is_unassigned {
        Vec::new()
    } else {
        agent.session_invocation_records(session_id)
    };
    let telemetry_records = if is_unassigned {
        Vec::new()
    } else {
        agent.session_telemetry_records(session_id)
    };
    let mut spans = project_diagnostic_spans(
        session_id,
        &lines,
        &invocations,
        &telemetry_records,
        active_status,
    );

    let last_turn = spans.iter().map(|s| s.turn_index).max().unwrap_or(0);
    let mut seen_work_ids = HashSet::new();
    let known_sessions: HashSet<String> = if is_unassigned {
        agent.list_sessions().into_iter().map(|s| s.id).collect()
    } else {
        HashSet::new()
    };

    for (receipt, state) in visible_receipts.iter().filter(|(r, _)| {
        if is_unassigned {
            let owner =
                r.target_session_id.as_deref().or(r.session_hint.as_deref());
            owner.is_none_or(|id| !known_sessions.contains(id))
        } else {
            r.target_session_id.as_deref() == Some(session_id)
                || r.session_hint.as_deref() == Some(session_id)
        }
    }) {
        let (status, event_name) = match *state {
            ReceiptState::Running => {
                (InvocationStatus::Running, "receipt_running")
            }
            ReceiptState::Completed => {
                (InvocationStatus::Ok, "receipt_completed")
            }
            ReceiptState::Retrying => {
                (InvocationStatus::Warn, "receipt_retrying")
            }
            ReceiptState::Dead => (InvocationStatus::Error, "receipt_dead"),
            ReceiptState::Quarantined => {
                (InvocationStatus::Error, "receipt_quarantined")
            }
            ReceiptState::Queued | ReceiptState::Cancelled => {
                (InvocationStatus::Warn, "receipt_queued")
            }
        };
        let safe_text = redact_diagnostic_payload(&receipt.text);
        let summary = clip_label(&safe_text, 100);
        let detail = redact_diagnostic_payload(&format!(
            "id={} state={state:?} attempts={} text={safe_text}",
            receipt.id, receipt.attempts
        ));
        spans.push(InvocationSpan {
            span_id: format!("receipt-{}", receipt.id),
            parent_span_id: None,
            turn_index: last_turn,
            turn_title: String::new(),
            agent_id: session_id.to_owned(),
            kind: InvocationKind::Delegation,
            name: event_name.to_owned(),
            status,
            summary,
            input_payload: Some(detail.clone()),
            output_payload: None,
            error_message: matches!(status, InvocationStatus::Error)
                .then_some(detail),
            tool_call_id: None,
            report_id: None,
            telemetry: None,
        });
        if let Some(ws) = agent.work_status(&receipt.id)
            && !ws.missing_items.is_empty()
            && seen_work_ids.insert(ws.work_id.clone())
        {
            let missing =
                redact_diagnostic_payload(&ws.missing_items.join(", "));
            spans.push(InvocationSpan {
                span_id: format!("work-missing-{}", ws.work_id),
                parent_span_id: Some(format!("receipt-{}", receipt.id)),
                turn_index: last_turn,
                turn_title: String::new(),
                agent_id: session_id.to_owned(),
                kind: InvocationKind::Verification,
                name: "work_contract_missing".to_owned(),
                status: InvocationStatus::Warn,
                summary: clip_label(&missing, 100),
                input_payload: None,
                output_payload: Some(missing),
                error_message: None,
                tool_call_id: None,
                report_id: None,
                telemetry: None,
            });
        }
    }

    if !is_unassigned
        && let Some(ws) = agent.session_work_status(session_id)
        && !ws.missing_items.is_empty()
        && seen_work_ids.insert(ws.work_id.clone())
    {
        let missing = redact_diagnostic_payload(&ws.missing_items.join(", "));
        spans.push(InvocationSpan {
            span_id: format!("work-missing-{}", ws.work_id),
            parent_span_id: None,
            turn_index: last_turn,
            turn_title: String::new(),
            agent_id: session_id.to_owned(),
            kind: InvocationKind::Verification,
            name: "work_contract_missing".to_owned(),
            status: InvocationStatus::Warn,
            summary: clip_label(&missing, 100),
            input_payload: None,
            output_payload: Some(missing),
            error_message: None,
            tool_call_id: None,
            report_id: None,
            telemetry: None,
        });
    }

    if spans.len() > MAX_DIAGNOSTIC_SPANS {
        let drop_count = spans.len() - MAX_DIAGNOSTIC_SPANS;
        spans.drain(..drop_count);
    }
    spans
}

/// Formats one redacted diagnostic span for single-row clipboard copy.
#[must_use]
pub fn format_span_copy_text(span: &InvocationSpan) -> String {
    let mut parts = vec![format!(
        "[{}] {} (turn {}, status={:?})",
        span.span_id,
        span.name,
        span.turn_index + 1,
        span.status
    )];
    if !span.summary.is_empty() {
        parts.push(format!("summary: {}", span.summary));
    }
    if let Some(tel) = &span.telemetry {
        let mut fields = Vec::new();
        if let Some(model) = tel.model_id.as_deref() {
            fields.push(format!("model={model}"));
        }
        if let Some(provider) = tel.provider.as_deref() {
            fields.push(format!("provider={provider}"));
        }
        if let Some(ms) = tel.duration_ms {
            fields.push(format!("duration_ms={ms}"));
        }
        if let Some(ttft) = tel.ttft_ms {
            fields.push(format!("ttft_ms={ttft}"));
        }
        if let Some(inp) = tel.input_tokens {
            fields.push(format!("input_tokens={inp}"));
        }
        if let Some(out) = tel.output_tokens {
            fields.push(format!("output_tokens={out}"));
        }
        if let Some(cached) = tel.cache_read_tokens {
            fields.push(format!("cache_read_tokens={cached}"));
        }
        if let Some(written) = tel.cache_write_tokens {
            fields.push(format!("cache_write_tokens={written}"));
        }
        if let Some(status) = tel.http_status {
            fields.push(format!("http_status={status}"));
        }
        if let Some(code) = tel.error_code.as_deref() {
            fields.push(format!("error_code={code}"));
        }
        if let Some(reason) = tel.stop_reason.as_deref() {
            fields.push(format!("stop_reason={reason}"));
        }
        if let Some(req_id) = tel.request_id.as_deref() {
            fields.push(format!("request_id={req_id}"));
        }
        if !fields.is_empty() {
            parts.push(format!("telemetry: {}", fields.join(" ")));
        }
    }
    if let Some(err) = span.error_message.as_deref()
        && !err.trim().is_empty()
    {
        parts.push(format!("error:\n{err}"));
    }
    if let Some(input) = span.input_payload.as_deref()
        && !input.trim().is_empty()
    {
        parts.push(format!("input:\n{input}"));
    }
    if let Some(output) = span.output_payload.as_deref()
        && !output.trim().is_empty()
        && span.error_message.as_deref() != Some(output)
    {
        parts.push(format!("output:\n{output}"));
    }
    clamp_clipboard_utf8(parts.join("\n"), "\n... [truncated]")
}

fn clamp_clipboard_utf8(mut text: String, marker: &str) -> String {
    if text.len() <= MAX_DIAGNOSTIC_CLIPBOARD_BYTES {
        return text;
    }
    let keep = MAX_DIAGNOSTIC_CLIPBOARD_BYTES.saturating_sub(marker.len());
    let mut end = keep.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(marker);
    text
}

/// Formats filtered redacted spans into JSONL for clipboard copy, capped at
/// [`MAX_DIAGNOSTIC_CLIPBOARD_BYTES`] (`256 KB`).
#[must_use]
pub fn format_diagnostics_jsonl(
    spans: &[InvocationSpan],
    filter: TraceFilter,
) -> String {
    const TRUNCATED_LINE: &str = r#"{"truncated":true}"#;
    let max_body =
        MAX_DIAGNOSTIC_CLIPBOARD_BYTES.saturating_sub(TRUNCATED_LINE.len() + 1);
    let mut out = String::new();
    let mut truncated = false;

    for span in spans.iter().filter(|s| s.matches_filter(filter)) {
        let Ok(line) = serde_json::to_string(span) else {
            continue;
        };
        let extra = if out.is_empty() {
            line.len()
        } else {
            line.len() + 1
        };
        if out.len().saturating_add(extra) > max_body {
            truncated = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    if truncated {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(TRUNCATED_LINE);
    }
    out
}

/// Formats a concise redacted diagnostic summary bundle (session metadata,
/// optional context summary, and filtered spans), capped at
/// [`MAX_DIAGNOSTIC_CLIPBOARD_BYTES`] (`256 KB`).
#[must_use]
pub fn format_diagnostic_summary(
    session_id: &str,
    context_summary: Option<&str>,
    spans: &[InvocationSpan],
    filter: TraceFilter,
) -> String {
    let filtered: Vec<&InvocationSpan> =
        spans.iter().filter(|s| s.matches_filter(filter)).collect();
    let warn_count = spans.iter().filter(|s| s.is_warn_or_error()).count();
    let mut lines = vec![format!(
        "Flowy Diagnostics Summary | session={} | total={} | warn_or_error={} | filter={filter:?}",
        short_id(session_id),
        spans.len(),
        warn_count,
    )];
    if let Some(ctx) = context_summary.filter(|s| !s.trim().is_empty()) {
        lines.push(format!("context: {}", redact_trace_text(ctx)));
    }
    for span in filtered {
        lines.push(format_span_copy_text(span));
    }
    clamp_clipboard_utf8(lines.join("\n---\n"), "\n... [truncated]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_128kb_payloads_redact_straddling_secret_and_stay_fast_and_bounded()
     {
        // Place fake credentials straddling the exact 4096-byte boundary.
        let mut prefix = "a ".repeat(2044); // 4088 bytes
        prefix.push_str("Bearer sk-live-secret1234567890 ");
        prefix.push_str(&"payload_chunk ".repeat(10_000)); // > 128 KB total
        assert!(prefix.len() > 128 * 1024);

        let mut records = Vec::with_capacity(40);
        for idx in 0..40 {
            records.push(SessionInvocationRecord {
                turn_index: idx / 10,
                tool_call_id: format!("call-{idx}"),
                tool_name: "shell_exec".into(),
                arguments_json: format!(
                    r#"{{"cmd":"curl -H 'Authorization: Bearer sk-live-secret1234567890'","blob":"{prefix}"}}"#
                ),
                output: Some(prefix.clone()),
                is_error: idx % 4 == 0,
            });
        }

        let start = std::time::Instant::now();
        let spans = project_diagnostic_spans(
            "sess-hostile-perf",
            &[],
            &records,
            &[],
            Some(&TurnStatus::Error {
                message: "upstream failed with Bearer sk-live-secret1234567890"
                    .into(),
            }),
        );
        let jsonl = format_diagnostics_jsonl(&spans, TraceFilter::All);
        let warn_jsonl =
            format_diagnostics_jsonl(&spans, TraceFilter::WarnAndError);
        let bundle = format_diagnostic_summary(
            "sess-hostile-perf",
            Some("Router ~163.8K / 256K (64% estimated)"),
            &spans,
            TraceFilter::WarnAndError,
        );
        let elapsed_ms = start.elapsed().as_millis();

        assert_eq!(spans.len(), 41, "40 tool spans + 1 turn error span");
        for span in &spans {
            if let Some(input) = &span.input_payload {
                assert!(
                    input.len()
                        <= MAX_DIAGNOSTIC_PAYLOAD_BYTES
                            + DIAGNOSTIC_TRUNCATION_MARKER.len(),
                    "input payload exceeded bound: {}",
                    input.len()
                );
                assert!(!input.contains("sk-live-secret1234567890"));
                assert!(!input.contains("secret1234567890"));
            }
            if let Some(output) = &span.output_payload {
                assert!(
                    output.len()
                        <= MAX_DIAGNOSTIC_PAYLOAD_BYTES
                            + DIAGNOSTIC_TRUNCATION_MARKER.len(),
                    "output payload exceeded bound: {}",
                    output.len()
                );
                assert!(!output.contains("sk-live-secret1234567890"));
                assert!(!output.contains("sk-live"));
            }
            if let Some(err) = &span.error_message {
                assert!(!err.contains("sk-live-secret1234567890"));
                assert!(!err.contains("sk-live"));
            }
        }

        assert!(
            jsonl.len() <= MAX_DIAGNOSTIC_CLIPBOARD_BYTES,
            "JSONL clipboard exceeded 256 KB: {}",
            jsonl.len()
        );
        assert!(!jsonl.contains("sk-live"));
        assert!(!warn_jsonl.contains("sk-live"));
        assert!(
            warn_jsonl.lines().count() == 11,
            "10 errored tools + 1 turn error"
        );
        assert!(bundle.len() <= MAX_DIAGNOSTIC_CLIPBOARD_BYTES);
        assert!(!bundle.contains("sk-live"));
        assert!(
            elapsed_ms < 250,
            "40x 128 KB diagnostic projection + export must stay < 250ms even under debug CI contention, took {elapsed_ms}ms"
        );
    }

    #[test]
    fn standalone_secret_and_url_userinfo_straddling_4096_never_leak() {
        let mut standalone = "x ".repeat(2044); // 4088 bytes
        standalone.push_str("sk-live-secret9876543210 tail");
        let clean_standalone = redact_diagnostic_payload(&standalone);
        assert!(!clean_standalone.contains("sk-live"));
        assert!(!clean_standalone.contains("secret9876"));
        assert!(
            clean_standalone.len()
                <= MAX_DIAGNOSTIC_PAYLOAD_BYTES
                    + DIAGNOSTIC_TRUNCATION_MARKER.len()
        );

        let mut url_straddle = "y ".repeat(2040); // 4080 bytes
        url_straddle.push_str(
            "https://alice:hunter2secret@api.example.com/v2/pricing rest",
        );
        let clean_url = redact_diagnostic_payload(&url_straddle);
        assert!(!clean_url.contains("hunter2secret"));
        assert!(!clean_url.contains("alice:hunter2"));
    }

    #[test]
    fn redact_before_clip_blocks_tail_and_head_boundary_secret_leaks() {
        // Tail-clip adversarial case: last error line > 120 chars where
        // `Bearer` ends strictly BEFORE the 120-char tail window while the
        // entire 40-char opaque token (no `sk-` prefix) sits inside the tail.
        let opaque_token = "opaqueToken40Chars_9a8b7c6d5e4f3210abcd1";
        assert_eq!(opaque_token.len(), 40);
        let tail_padding = " downstream gateway rejected request because upstream credentials failed checks";
        assert_eq!(opaque_token.len() + tail_padding.len(), 119);
        let long_error_line = format!(
            "HTTP 401 upstream proxy request rejected with Authorization: Bearer {opaque_token}{tail_padding}"
        );
        let total_chars = long_error_line.chars().count();
        assert!(total_chars > 140, "error line must exceed 120-char tail");
        let tail_start = total_chars - 120;
        let bearer_pos =
            long_error_line.find("Bearer").expect("bearer present");
        let token_pos = long_error_line
            .find(opaque_token)
            .expect("opaque token present");
        assert!(
            bearer_pos + "Bearer".len() <= tail_start
                && tail_start <= token_pos,
            "Bearer ({bearer_pos}..{}) must end before tail ({tail_start}) <= token ({token_pos})",
            bearer_pos + "Bearer".len()
        );
        // Guard against tautology: the old clip-then-redact order leaks the
        // entire opaque token (and its substrings).
        let legacy_tail =
            redact_trace_text(&clip_error_tail(&long_error_line, 120));
        assert!(
            legacy_tail.contains(opaque_token)
                && legacy_tail.contains("queToken")
                && legacy_tail.contains("abcd1"),
            "input must reproduce the pre-fix tail leak: {legacy_tail}"
        );

        // Head-clip adversarial cases: `sk-live-...` straddling 84-char User
        // title cutoff, 120-char ToolCall target cutoff, and 100-char TaskReceipt goal.
        let head_secret = "sk-live-headclipsecret9876543210";
        let user_text =
            format!("{} {head_secret} extra context", "u".repeat(78));
        let tool_target = format!("{}/{head_secret}/endpoint", "p".repeat(114));
        let receipt_goal = format!("{} {head_secret} rest", "g".repeat(94));
        assert!(
            redact_trace_text(&clip_label(&user_text, 84)).contains("sk-li"),
            "user_text must reproduce pre-fix head-clip leak"
        );
        assert!(
            redact_trace_text(&clip_label(&tool_target, 120)).contains("sk-li"),
            "tool_target must reproduce pre-fix head-clip leak"
        );
        assert!(
            redact_trace_text(&clip_label(&receipt_goal, 100))
                .contains("sk-li"),
            "receipt_goal must reproduce pre-fix head-clip leak"
        );

        let lines = vec![
            ChatLine::User {
                text: user_text,
                message_id: None,
                submission: None,
            },
            ChatLine::ToolCall {
                name: "http_fetch".into(),
                target: tool_target,
                call_id: "call-head-1".into(),
                running: false,
            },
            ChatLine::ToolResult {
                text: "ok".into(),
                is_error: false,
            },
            ChatLine::ToolResult {
                text: long_error_line.clone(),
                is_error: true,
            },
            ChatLine::TaskReceipt {
                task_id: "task-head-1".into(),
                goal: receipt_goal,
            },
        ];

        let spans = project_diagnostic_spans(
            "sess-r1-clip",
            &lines,
            &[],
            &[],
            Some(&TurnStatus::Error {
                message: long_error_line,
            }),
        );
        let jsonl = format_diagnostics_jsonl(&spans, TraceFilter::All);
        let bundle = format_diagnostic_summary(
            "sess-r1-clip",
            None,
            &spans,
            TraceFilter::All,
        );

        assert_eq!(spans.len(), 4, "tool + tool_error + receipt + turn_error");
        let tool_err_span = spans
            .iter()
            .find(|s| s.name == "tool_error")
            .expect("tool_error span");
        let turn_err_span = spans
            .iter()
            .find(|s| s.name == "turn_error")
            .expect("turn_error span");
        assert!(
            tool_err_span.summary.contains("[REDACTED]"),
            "tool_error summary must show [REDACTED]: {}",
            tool_err_span.summary
        );
        assert!(
            turn_err_span.summary.contains("[REDACTED]"),
            "turn_error summary must show [REDACTED]: {}",
            turn_err_span.summary
        );

        for span in &spans {
            for forbidden in [
                opaque_token,
                "opaqueToken40",
                "queToken",
                "abcd1",
                "sk-li",
                "sk-live",
                "headclipsecret",
            ] {
                assert!(
                    !span.summary.contains(forbidden),
                    "span {} summary leaked '{forbidden}': {}",
                    span.span_id,
                    span.summary
                );
                assert!(
                    !span.turn_title.contains(forbidden),
                    "span {} turn_title leaked '{forbidden}': {}",
                    span.span_id,
                    span.turn_title
                );
                if let Some(err) = &span.error_message {
                    assert!(
                        !err.contains(forbidden),
                        "span {} error_message leaked '{forbidden}': {err}",
                        span.span_id
                    );
                }
            }
        }
        assert!(jsonl.contains("[REDACTED]"));
        assert!(bundle.contains("[REDACTED]"));
        for forbidden in [
            opaque_token,
            "opaqueToken40",
            "queToken",
            "abcd1",
            "sk-li",
            "sk-live",
            "headclipsecret",
        ] {
            assert!(!jsonl.contains(forbidden), "JSONL leaked '{forbidden}'");
            assert!(
                !bundle.contains(forbidden),
                "summary bundle leaked '{forbidden}'"
            );
        }
    }

    #[test]
    fn projects_llm_and_joined_tool_telemetry_in_order_and_redacts_secrets() {
        let lines = vec![
            ChatLine::User {
                text: "check metrics".to_owned(),
                message_id: None,
                submission: None,
            },
            ChatLine::ToolCall {
                name: "read_file".to_owned(),
                target: "metrics.csv".to_owned(),
                call_id: "call-1".to_owned(),
                running: false,
            },
            ChatLine::ToolResult {
                text: "rows=42".to_owned(),
                is_error: false,
            },
        ];
        let invocations = vec![SessionInvocationRecord {
            turn_index: 0,
            tool_call_id: "call-1".to_owned(),
            tool_name: "read_file".to_owned(),
            arguments_json: r#"{"path":"metrics.csv"}"#.to_owned(),
            output: Some("rows=42".to_owned()),
            is_error: false,
        }];
        let telemetry = vec![
            InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::LlmCall,
                status: InvocationTelemetryStatus::Ok,
                turn_index: 0,
                turn_id: Some("turn-0".to_owned()),
                tool_call_id: None,
                tool_name: None,
                started_at_ms: 1000,
                duration_ms: Some(420),
                ttft_ms: Some(115),
                model_id: Some("deepseek-v4".to_owned()),
                provider: Some("flowy".to_owned()),
                request_id: Some(
                    "req-Bearer sk-live-reqsecret1234567890".to_owned(),
                ),
                http_status: Some(200),
                error_code: None,
                stop_reason: Some("toolUse".to_owned()),
                input_tokens: Some(1100),
                output_tokens: Some(50),
                cache_read_tokens: Some(800),
                cache_write_tokens: Some(100),
            },
            InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::ToolCall,
                status: InvocationTelemetryStatus::Ok,
                turn_index: 0,
                turn_id: Some("turn-0".to_owned()),
                tool_call_id: Some("call-1".to_owned()),
                tool_name: Some("read_file".to_owned()),
                started_at_ms: 1450,
                duration_ms: Some(18),
                ttft_ms: None,
                model_id: None,
                provider: None,
                request_id: None,
                http_status: None,
                error_code: None,
                stop_reason: None,
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
            },
            InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::LlmCall,
                status: InvocationTelemetryStatus::Error,
                turn_index: 0,
                turn_id: Some("turn-0".to_owned()),
                tool_call_id: None,
                tool_name: None,
                started_at_ms: 1500,
                duration_ms: Some(95),
                ttft_ms: None,
                model_id: Some("deepseek-v4".to_owned()),
                provider: Some("flowy".to_owned()),
                request_id: None,
                http_status: Some(429),
                error_code: Some(
                    "rate_limit Bearer sk-live-errsecret9876543210".to_owned(),
                ),
                stop_reason: Some("error".to_owned()),
                input_tokens: None,
                output_tokens: None,
                cache_read_tokens: None,
                cache_write_tokens: None,
            },
        ];

        let spans = project_diagnostic_spans(
            "sess-tel",
            &lines,
            &invocations,
            &telemetry,
            None,
        );
        assert_eq!(spans.len(), 3, "LLM#1 -> ToolCall -> LLM#2 in exact order");
        assert_eq!(spans[0].kind, InvocationKind::LlmCall);
        assert_eq!(spans[0].status, InvocationStatus::Ok);
        assert_eq!(spans[0].name, "deepseek-v4");
        assert!(spans[0].summary.contains("1.1K in (800 cached) / 50 out"));
        assert!(spans[0].summary.contains("TTFT 115ms"));
        let tel0 = spans[0].telemetry.as_ref().expect("llm telemetry");
        assert_eq!(tel0.duration_ms, Some(420));
        assert_eq!(tel0.input_tokens, Some(1100));
        assert!(
            tel0.request_id
                .as_deref()
                .is_some_and(|id| id.contains("[REDACTED]")
                    && !id.contains("sk-live-reqsecret"))
        );

        assert_eq!(spans[1].kind, InvocationKind::ToolCall);
        assert_eq!(spans[1].tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(
            spans[1].telemetry.as_ref().and_then(|t| t.duration_ms),
            Some(18)
        );

        assert_eq!(spans[2].kind, InvocationKind::LlmCall);
        assert_eq!(spans[2].status, InvocationStatus::Error);
        assert!(spans[2].summary.contains("HTTP 429"));
        assert!(!spans[2].summary.contains("sk-live-errsecret"));

        let copied = format_span_copy_text(&spans[0]);
        assert!(copied.contains("telemetry:"));
        assert!(copied.contains("duration_ms=420"));
        assert!(copied.contains("ttft_ms=115"));
        assert!(copied.contains("input_tokens=1100"));
        assert!(!copied.contains("sk-live-reqsecret"));

        let jsonl = format_diagnostics_jsonl(&spans, TraceFilter::All);
        assert!(jsonl.contains("\"kind\":\"llm_call\""));
        assert!(jsonl.contains("\"ttft_ms\":115"));
        assert!(!jsonl.contains("sk-live-reqsecret"));
        assert!(!jsonl.contains("sk-live-errsecret"));
    }
}
