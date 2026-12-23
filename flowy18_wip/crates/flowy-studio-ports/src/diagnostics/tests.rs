use flowy_agent::{
    ChatLine, InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, SessionInvocationRecord, TurnStatus,
};

use super::{
    DIAGNOSTIC_TRUNCATION_MARKER, InvocationKind, InvocationStatus,
    MAX_DIAGNOSTIC_CLIPBOARD_BYTES, MAX_DIAGNOSTIC_PAYLOAD_BYTES,
    format_diagnostic_summary, format_diagnostics_jsonl, format_span_copy_text,
    project_diagnostic_spans, redact_diagnostic_payload,
};
use crate::trace::clip_error_tail;
use crate::{TraceFilter, clip_label, redact_trace_text};

#[test]
fn repeated_dispatch_ids_keep_distinct_rows_and_results() {
    let mut lines = Vec::new();
    let mut invocations = Vec::new();
    for round in 0..6 {
        for id in ["call_ALPHA", "call_BETA"] {
            lines.push(ChatLine::ToolCall {
                name: "dispatch_work".into(),
                target: String::new(),
                call_id: id.into(),
                running: false,
            });
            invocations.push(SessionInvocationRecord {
                turn_index: 0,
                tool_call_id: id.into(),
                tool_name: "dispatch_work".into(),
                arguments_json: "{}".into(),
                output: Some(format!("{id}-{round}")),
                is_error: false,
            });
        }
    }
    let mut previous_ids = Vec::new();
    for visible in [12, 2, 0] {
        let spans = project_diagnostic_spans(
            "router",
            &lines[..visible],
            &invocations,
            &[],
            None,
        );
        assert_eq!(spans.len(), 12);
        let mut ids = std::collections::HashSet::new();
        for (span, record) in spans.iter().zip(&invocations) {
            assert!(ids.insert(&span.span_id), "duplicate {}", span.span_id);
            assert_eq!(span.tool_call_id.as_ref(), Some(&record.tool_call_id));
            assert_eq!(span.output_payload, record.output);
        }
        let current_ids: Vec<_> =
            spans.into_iter().map(|s| s.span_id).collect();
        if !previous_ids.is_empty() {
            assert_eq!(current_ids, previous_ids);
        }
        previous_ids = current_ids;
    }
}

#[test]
fn hostile_128kb_payloads_redact_straddling_secret_and_stay_fast_and_bounded() {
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
    let max_elapsed_ms: u128 = if cfg!(debug_assertions) { 1_500 } else { 250 };
    assert!(
        elapsed_ms < max_elapsed_ms,
        "40x 128 KB diagnostic projection + export must stay < {max_elapsed_ms}ms, took {elapsed_ms}ms"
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
    let bearer_pos = long_error_line.find("Bearer").expect("bearer present");
    let token_pos = long_error_line
        .find(opaque_token)
        .expect("opaque token present");
    assert!(
        bearer_pos + "Bearer".len() <= tail_start && tail_start <= token_pos,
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
    let user_text = format!("{} {head_secret} extra context", "u".repeat(78));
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
        redact_trace_text(&clip_label(&receipt_goal, 100)).contains("sk-li"),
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
            call_id: String::new(),
            text: "ok".into(),
            is_error: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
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
            call_id: String::new(),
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
            is_sidecar: false,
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
            is_sidecar: false,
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
            is_sidecar: false,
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
    assert!(tel0.request_id.as_deref().is_some_and(|id| {
        id.contains("[REDACTED]") && !id.contains("sk-live-reqsecret")
    }));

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

    // A retry with the same provider ID must not steal the first call's
    // duration or move it past the intervening model response.
    let mut retry = telemetry[1].clone();
    retry.duration_ms = Some(99);
    let mut telemetry = telemetry;
    telemetry.push(retry);
    let repeated = project_diagnostic_spans(
        "router",
        &[lines[0].clone(), lines[1].clone(), lines[1].clone()],
        &[],
        &telemetry,
        None,
    );
    assert_eq!(repeated.len(), 4);
    assert_eq!(
        repeated[1].telemetry.as_ref().unwrap().duration_ms,
        Some(18)
    );
    assert_eq!(repeated[2].kind, InvocationKind::LlmCall);
    assert_eq!(
        repeated[3].telemetry.as_ref().unwrap().duration_ms,
        Some(99)
    );
}
