//! Diagnostic invocation span projection and session collection helpers.

use std::collections::{HashMap, HashSet, VecDeque};

use flowy_agent::{
    AcceptedMessage, AgentHandle, ChatLine, InvocationTelemetryKind,
    InvocationTelemetryRecord, InvocationTelemetryStatus, ReceiptState,
    SessionInvocationRecord, TurnStatus, WorkStatus,
};

use super::{
    InvocationKind, InvocationSpan, InvocationStatus, MAX_DIAGNOSTIC_SPANS,
    build_active_status_span, build_llm_telemetry_span,
    format_redacted_arguments, redact_diagnostic_payload,
    redact_then_clip_error_tail, redact_then_clip_label, summarize_tool_span,
    to_redacted_telemetry,
};
use crate::{
    UNASSIGNED_QUEUE_SESSION_ID, basename, clip_label, display_path_str,
    redact_trace_text, short_id,
};

fn tool_span_status(
    is_running: bool,
    is_error: bool,
    matched_tel: Option<(usize, &InvocationTelemetryRecord)>,
) -> InvocationStatus {
    if is_running {
        InvocationStatus::Running
    } else if is_error {
        InvocationStatus::Error
    } else if matched_tel.is_some_and(|(_, rec)| {
        rec.status == InvocationTelemetryStatus::Aborted
    }) {
        InvocationStatus::Warn
    } else {
        InvocationStatus::Ok
    }
}

fn push_work_missing_span(
    spans: &mut Vec<InvocationSpan>,
    session_id: &str,
    last_turn: usize,
    parent_span_id: Option<String>,
    ws: &WorkStatus,
) {
    let missing = redact_diagnostic_payload(&ws.missing_items.join(", "));
    spans.push(InvocationSpan {
        span_id: format!("work-missing-{}", ws.work_id),
        parent_span_id,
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

// Providers can reuse a call ID on retries. Keep the first ID stable and
// namespace later occurrences separately from arbitrary provider strings.
#[derive(Default)]
struct ToolSpanIds<'a>(HashMap<(usize, &'a str), usize>);

impl<'a> ToolSpanIds<'a> {
    fn next(&mut self, turn: usize, id: &'a str) -> String {
        let occurrence = self.0.entry((turn, id)).or_default();
        *occurrence += 1;
        let turn = turn + 1;
        if id.is_empty() {
            format!("t{turn}-anonymous-tool-{occurrence}")
        } else if *occurrence == 1 {
            format!("t{turn}-tool-{id}")
        } else {
            format!("t{turn}-tool{occurrence}-{id}")
        }
    }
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
    let mut ids = ToolSpanIds::default();
    let mut mirrored = vec![false; invocations.len()];
    let mut inv_by_id = HashMap::new();
    for (index, rec) in invocations.iter().enumerate() {
        if !rec.tool_call_id.is_empty() {
            inv_by_id
                .entry((rec.turn_index, rec.tool_call_id.as_str()))
                .or_insert_with(VecDeque::new)
                .push_back(index);
        }
    }
    let mut tool_telemetry_by_id = HashMap::new();
    for (tel_idx, rec) in telemetry_records.iter().enumerate() {
        if rec.kind == InvocationTelemetryKind::ToolCall
            && let Some(call_id) = rec
                .tool_call_id
                .as_deref()
                .filter(|value| !value.trim().is_empty())
        {
            tool_telemetry_by_id
                .entry((rec.turn_index, call_id))
                .or_insert_with(VecDeque::new)
                .push_back((tel_idx, rec));
        }
    }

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
                    Some(ChatLine::ToolResult { text, is_error, .. }) => {
                        line_ix += 1;
                        Some((text.as_str(), *is_error))
                    }
                    _ => None,
                };
                let key = (turn_ix, call_id.as_str());
                let inv_rec = inv_by_id
                    .get_mut(&key)
                    .and_then(VecDeque::pop_front)
                    .map(|index| {
                        mirrored[index] = true;
                        &invocations[index]
                    });
                let matched_tel = tool_telemetry_by_id
                    .get_mut(&key)
                    .and_then(VecDeque::pop_front);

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
                let status =
                    tool_span_status(is_running, is_error, matched_tel);
                let span_id = ids.next(turn_ix, call_id);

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
            ChatLine::ToolResult { text, is_error, .. } if *is_error => {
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
                let status = if *ok
                    && flowy_agent::provenance_warning_count(
                        provenance_warnings,
                    ) == 0
                {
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
                    if warning == flowy_agent::SAMPLE_DATA_NOTICE {
                        details.push(warning.clone());
                    } else {
                        details.push(format!("warning: {warning}"));
                    }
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
    for (rec, mirrored) in invocations.iter().zip(mirrored) {
        if mirrored {
            continue;
        }
        let matched_tel = tool_telemetry_by_id
            .get_mut(&(rec.turn_index, rec.tool_call_id.as_str()))
            .and_then(VecDeque::pop_front);
        let raw_output = rec.output.as_deref();
        let is_running = raw_output.is_none();
        let status = tool_span_status(is_running, rec.is_error, matched_tel);
        let input_payload = format_redacted_arguments(&rec.arguments_json);
        let output_payload = raw_output
            .filter(|text| !text.trim().is_empty())
            .map(redact_diagnostic_payload);
        let error_message = rec.is_error.then(|| {
            output_payload
                .clone()
                .unwrap_or_else(|| "tool_error".to_owned())
        });
        let span_id = ids.next(rec.turn_index, &rec.tool_call_id);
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
        let title = turn_titles
            .get(&rec.turn_index)
            .cloned()
            .unwrap_or_default();
        let llm_span = build_llm_telemetry_span(session_id, rec, *seq, title);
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
    if let Some(status_span) = build_active_status_span(
        session_id,
        last_turn,
        last_title,
        active_status,
    ) {
        spans.push(status_span);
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
            push_work_missing_span(
                &mut spans,
                session_id,
                last_turn,
                Some(format!("receipt-{}", receipt.id)),
                &ws,
            );
        }
    }

    if !is_unassigned
        && let Some(ws) = agent.session_work_status(session_id)
        && !ws.missing_items.is_empty()
        && seen_work_ids.insert(ws.work_id.clone())
    {
        push_work_missing_span(&mut spans, session_id, last_turn, None, &ws);
    }

    if spans.len() > MAX_DIAGNOSTIC_SPANS {
        let drop_count = spans.len() - MAX_DIAGNOSTIC_SPANS;
        spans.drain(..drop_count);
    }
    spans
}
