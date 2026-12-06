//! Clipboard, JSONL, and summary bundle formatting for diagnostic spans.

use super::{InvocationSpan, MAX_DIAGNOSTIC_CLIPBOARD_BYTES};
use crate::{TraceFilter, redact_trace_text, short_id};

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
