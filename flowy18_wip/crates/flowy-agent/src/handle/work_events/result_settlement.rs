//! Durable Worker question-result commits and announcement batch reconciliation.

use flowy_agent_core::{
    AcceptanceQueue, ContentBlock, Engine, Message, MessageSource,
    QuestionResultRecord, Role, SessionRecord, SubmissionOutcome, TurnState,
    WorkContract,
};

use crate::handle::{
    AgentRuntime, HostState, lock, now_ms, work::receipt_matches_submission,
};

use super::batch_synthesis::{batch_needs_stage_synthesis, result_for_event};
use super::deliverable_verification::{
    confirmed_final_assistant_body, extract_result_evidence,
    has_later_visible_user, is_result_deliverable_to_chat,
    origin_resolves_to_visible_user_turn, submission_message_slice,
    verify_submission_deliverables,
};
use super::inbox::{WorkEvent, WorkEventKind};
use super::text_sanitization::sanitize_user_facing_text;

pub(in crate::handle) struct CommitResultInput<'a> {
    pub(in crate::handle) router_id: &'a str,
    pub(in crate::handle) worker_id: &'a str,
    pub(in crate::handle) receipt_id: Option<&'a str>,
    pub(in crate::handle) attempt_id: Option<&'a str>,
    pub(in crate::handle) submission_id: Option<&'a str>,
    pub(in crate::handle) is_error: bool,
    pub(in crate::handle) error_body: Option<&'a str>,
}

pub(in crate::handle) struct CommitResultOutcome {
    pub(in crate::handle) record: QuestionResultRecord,
}

pub(in crate::handle) fn commit_worker_question_result(
    engine: &Engine,
    state: &HostState,
    input: CommitResultInput<'_>,
) -> std::io::Result<Option<CommitResultOutcome>> {
    let (Some(mut worker_rec), Some(router_rec)) = (
        engine.session(input.worker_id),
        engine.session(input.router_id),
    ) else {
        return Ok(None);
    };
    if worker_rec.root_session_id.as_deref() != Some(input.router_id) {
        return Ok(None);
    }
    if worker_rec.status == TurnState::WaitingForUser
        || !worker_rec.pending_cards.is_empty()
        || lock(&state.live).get(input.worker_id).is_some_and(|s| {
            matches!(s.status, crate::handle::TurnStatus::DeliveryFailed)
        })
    {
        return Ok(None);
    }

    let effective_receipt_id = input
        .receipt_id
        .map(str::to_owned)
        .or_else(|| {
            input.submission_id.and_then(|sub| {
                worker_rec
                    .submission_attributions
                    .get(sub)
                    .and_then(|a| a.receipt_id.clone())
            })
        })
        .or_else(|| {
            lock(&state.live)
                .get(input.worker_id)
                .and_then(|s| s.active_dispatch_receipt_id.clone())
        });

    let queue = AcceptanceQueue::new(state.root.clone());
    let receipt_record = effective_receipt_id
        .as_deref()
        .and_then(|rid| queue.get(rid).ok().flatten());

    let bound = receipt_record.as_ref().filter(|receipt| {
        input.submission_id.is_some_and(|sub| {
            receipt_matches_submission(&worker_rec, sub, receipt)
        }) && input.attempt_id.is_none_or(|attempt| {
            receipt.last_attempt_id.as_deref() == Some(attempt)
        })
    });
    let active = worker_rec.work_contract.as_ref().map(|c| c.revision);
    let revision = input.submission_id.map_or(active, |sub| {
        worker_rec
            .submission_revisions
            .get(sub)
            .copied()
            .or_else(|| bound.and_then(|r| r.expected_task_version))
    });
    let contract_revision = revision.unwrap_or_default();
    let historical = input.submission_id.filter(|_| {
        revision.is_none()
            || contract_revision
                != active.unwrap_or_else(|| worker_rec.current_task_version())
    });
    if historical.is_some() {
        // The journal omits empty lists, including on legacy receipts.
        // Scope only this session snapshot, never the live Work contract.
        worker_rec.work_contract = bound
            .filter(|r| !r.expected_deliverables.is_empty())
            .map(|r| WorkContract {
                revision: contract_revision,
                required_items: r.expected_deliverables.clone(),
                ..WorkContract::default()
            });
    }
    let previous =
        historical.and_then(|sub| worker_rec.submission_outcomes.get(sub));

    let live_lines = lock(&state.live)
        .get(input.worker_id)
        .map(|s| s.projection.lines.clone());
    let slice =
        submission_message_slice(&worker_rec.messages, input.submission_id);
    let mut verified = verify_submission_deliverables(
        &worker_rec,
        state.artifact_store.get(),
        input.submission_id,
        None,
        false,
        true,
    );
    // A dispatch can add requirements to an existing contract. Its list
    // alone cannot supersede the submission's persisted missing items.
    let update_partial = match previous {
        Some(SubmissionOutcome::Partial { missing }) => {
            let mut combined = Vec::new();
            for item in missing.iter().chain(&verified.missing_items) {
                if !combined.contains(item) {
                    combined.push(item.clone());
                }
            }
            verified.missing_items = combined;
            worker_rec.work_contract.is_some()
                && verified.missing_items != *missing
        }
        Some(SubmissionOutcome::Failed { .. } | SubmissionOutcome::Aborted) => {
            false
        }
        None | Some(SubmissionOutcome::Completed) => true,
    };
    let (extracted_body, artifact_ids, effective_is_error, contract_missing) =
        if input.is_error {
            let msg = input
                .error_body
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("chat.status_error");
            (msg.to_owned(), Vec::new(), true, Vec::new())
        } else {
            let final_body = confirmed_final_assistant_body(
                slice,
                live_lines.as_deref(),
                input.submission_id.is_none(),
            )
            .unwrap_or_default();
            let has_usable = !final_body.trim().is_empty()
                || !verified.matched_artifact_ids.is_empty();
            if has_usable {
                if !verified.missing_items.is_empty()
                    && update_partial
                    && let Some(sub) = input.submission_id
                {
                    let _ = engine.set_submission_outcome(
                        input.worker_id,
                        sub,
                        SubmissionOutcome::Partial {
                            missing: verified.missing_items.clone(),
                        },
                    );
                }
                (
                    final_body,
                    verified.matched_artifact_ids,
                    false,
                    verified.missing_items,
                )
            } else {
                if historical.is_some() && worker_rec.work_contract.is_none() {
                    return Ok(None);
                }
                if previous.is_none()
                    && let Some(sub) = input.submission_id
                {
                    let already_failed = matches!(
                        worker_rec.submission_outcomes.get(sub),
                        Some(SubmissionOutcome::Failed { .. })
                    );
                    if !already_failed {
                        let _ = engine.set_submission_outcome(
                            input.worker_id,
                            sub,
                            SubmissionOutcome::Failed {
                                message: "MISSING_DELIVERABLE".to_owned(),
                            },
                        );
                    }
                }
                (
                    "chat.result_missing_deliverable".to_owned(),
                    Vec::new(),
                    true,
                    verified.missing_items,
                )
            }
        };
    if extracted_body.trim().is_empty() && artifact_ids.is_empty() {
        return Ok(None);
    }

    let origin_message_id = input
        .submission_id
        .and_then(|sub| {
            worker_rec
                .submission_attributions
                .get(sub)
                .and_then(|a| a.origin_message_id.clone())
        })
        .or_else(|| {
            effective_receipt_id.as_deref().and_then(|rid| {
                worker_rec
                    .receipt_attributions
                    .get(rid)
                    .and_then(|a| a.origin_message_id.clone())
            })
        })
        .or_else(|| {
            receipt_record
                .as_ref()
                .and_then(|r| r.origin_message_id.clone())
        })
        .or_else(|| {
            router_rec
                .dispatch_requests
                .values()
                .find(|d| {
                    d.worker_id == input.worker_id
                        && effective_receipt_id
                            .as_deref()
                            .is_none_or(|rid| d.receipt_id == rid)
                })
                .and_then(|d| d.origin_message_id.clone())
        });
    let origin_resolved = origin_resolves_to_visible_user_turn(
        &router_rec,
        origin_message_id.as_deref(),
    );
    let result_key = effective_receipt_id
        .as_ref()
        .map(|rid| format!("receipt:{rid}"))
        .or_else(|| input.submission_id.map(|sub| format!("sub:{sub}")))
        .unwrap_or_else(|| format!("worker:{}", input.worker_id));
    let _has_later =
        has_later_visible_user(&router_rec, origin_message_id.as_deref());
    let (sources, data_timestamp, mut missing_items) = if effective_is_error {
        (Vec::new(), None, contract_missing)
    } else {
        let (s, ts, mut items) = extract_result_evidence(&extracted_body);
        for m in contract_missing {
            if !items.contains(&m) {
                items.push(m);
            }
        }
        (s, ts, items)
    };
    for m in &mut missing_items {
        *m = m.trim().to_owned();
    }
    let worker_title = worker_rec.title.trim().to_owned();
    let record = QuestionResultRecord {
        result_key,
        origin_message_id,
        worker_id: input.worker_id.to_owned(),
        worker_title,
        receipt_id: effective_receipt_id,
        attempt_id: input.attempt_id.map(str::to_owned).or_else(|| {
            receipt_record.and_then(|r| r.lease.map(|l| l.attempt_id))
        }),
        submission_id: input.submission_id.map(str::to_owned),
        contract_revision,
        body: extracted_body,
        sources,
        data_timestamp,
        missing_items,
        artifact_ids,
        is_error: effective_is_error,
        updated_at_ms: now_ms(),
        // Post-S2 commits must never be tagged `legacy_fallback = true` when
        // attribution is missing or unresolvable.
        legacy_fallback: false,
        // S2: Only results whose `origin_message_id` resolves to an existing
        // visible user message in `router_rec` may project directly into chat;
        // unattributed results stay persisted for Worker/task inspection.
        delivered_to_chat: origin_resolved,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    if engine.record_question_result(input.router_id, record.clone())? {
        if !origin_resolved {
            tracing::warn!(
                target: "flowy.timeline",
                event = "worker_result_unattributed",
                work_id = %record.worker_id,
                root_session_id = %input.router_id,
                result_key = %record.result_key,
                submission_id = record.submission_id.as_deref().unwrap_or(""),
                origin_message_id = record.origin_message_id.as_deref().unwrap_or(""),
                "persisted worker question result without resolvable router user origin; withheld from chat projection"
            );
        }
        tracing::info!(
            target: "flowy.timeline",
            event = "worker_committed",
            work_id = %record.worker_id,
            submission_id = record.submission_id.as_deref().unwrap_or(""),
            origin_message_id = record.origin_message_id.as_deref().unwrap_or(""),
            root_session_id = %input.router_id,
            contract_revision = record.contract_revision,
            is_error = record.is_error,
            result_key = %record.result_key,
            delivered_to_chat = record.delivered_to_chat,
            "committed worker question result directly for origin"
        );
        if record.delivered_to_chat {
            state.stream_changed(input.router_id);
        }
        return Ok(Some(CommitResultOutcome { record }));
    }
    // A rejected stale revision is distinct from re-delivering the same saved result.
    let saved = engine
        .with_session(input.router_id, |session| {
            session
                .question_results
                .iter()
                .find(|saved| {
                    saved.result_key == record.result_key
                        && saved.worker_id == record.worker_id
                        && saved.submission_id == record.submission_id
                        && saved.contract_revision == record.contract_revision
                })
                .cloned()
        })
        .flatten();
    Ok(saved.map(|record| CommitResultOutcome { record }))
}

pub(super) fn engine_last_error_is_deterministic(
    harness: &AgentRuntime,
    router_id: &str,
) -> bool {
    let Some(engine) = lock(&harness.engine).clone() else {
        return false;
    };
    engine
        .session(router_id)
        .is_some_and(|rec| match &rec.status {
            TurnState::Error { message } => {
                flowy_agent_core::classify_failure(message)
                    == flowy_agent_core::FailureClass::Deterministic
            }
            _ => false,
        })
}

/// Resolve the localized error i18n key for a failed Worker submission so
/// deterministic turn-cap truncations carry `chat.error_turn_limit_reached`
/// across both live delivery and fallback settlement.
pub(in crate::handle) fn worker_failure_error_key(
    engine: &Engine,
    worker_id: &str,
    submission_id: Option<&str>,
) -> &'static str {
    let Some(rec) = engine.session(worker_id) else {
        return "chat.status_error";
    };
    let raw = raw_failure_text(&rec, submission_id);
    if raw.to_ascii_lowercase().contains("max_tool_turns_reached") {
        "chat.error_turn_limit_reached"
    } else {
        "chat.status_error"
    }
}

/// Facts the router reads when a worker stops. The chat status stays an i18n
/// key; this line is the evidence body.
pub(in crate::handle) fn worker_failure_evidence(
    engine: &Engine,
    worker_id: &str,
    submission_id: Option<&str>,
    book_generation: u64,
) -> String {
    let Some(rec) = engine.session(worker_id) else {
        return "chat.status_error".to_owned();
    };
    let raw = raw_failure_text(&rec, submission_id);
    let tool_error = last_tool_error(&rec.messages);
    let shown = displayed_failure(&raw, &tool_error);
    let error = if shown.is_empty() {
        worker_failure_error_key(engine, worker_id, submission_id)
    } else {
        shown.as_str()
    };
    let goal = rec
        .work_contract
        .as_ref()
        .and_then(|contract| contract.goal_capability.as_deref())
        .unwrap_or("-");
    let succeeded =
        super::goal_belief::succeeded_tool_names(&rec.messages).join(",");
    failure_evidence_line(
        goal,
        &last_tool_name(&rec.messages),
        book_generation,
        &succeeded,
        error,
    )
}

pub(super) fn failure_evidence_line(
    goal: &str,
    last_tool: &str,
    book_generation: u64,
    succeeded: &str,
    error: &str,
) -> String {
    let error: String = error.chars().take(400).collect();
    let last_tool = if last_tool.is_empty() { "-" } else { last_tool };
    format!(
        "goal={goal} last_tool={last_tool} book_generation={book_generation} succeeded=[{succeeded}] error={error}"
    )
}

fn raw_failure_text(
    rec: &SessionRecord,
    submission_id: Option<&str>,
) -> String {
    let submitted =
        submission_id.and_then(|sub| match rec.submission_outcomes.get(sub) {
            Some(flowy_agent_core::SubmissionOutcome::Failed { message }) => {
                Some(message.clone())
            }
            _ => None,
        });
    let status = match &rec.status {
        TurnState::Error { message } => Some(message.clone()),
        _ => None,
    };
    submitted.or(status).unwrap_or_default()
}

fn displayed_failure(loop_error: &str, tool_error: &str) -> String {
    if loop_error
        .to_ascii_lowercase()
        .contains("cycle_guard_tripped")
        && !tool_error.is_empty()
    {
        format!("{tool_error} | {loop_error}")
    } else {
        loop_error.to_owned()
    }
}

fn last_tool_error(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find_map(|message| {
            message.content.iter().rev().find_map(|block| match block {
                ContentBlock::ToolResult {
                    is_error: Some(true),
                    content,
                    ..
                } => content
                    .iter()
                    .find_map(ContentBlock::as_text)
                    .map(str::to_owned),
                _ => None,
            })
        })
        .unwrap_or_default()
}

fn last_tool_name(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find_map(|message| {
            message.content.iter().rev().find_map(|block| match block {
                ContentBlock::ToolCall { name, .. } => Some(name.clone()),
                _ => None,
            })
        })
        .unwrap_or_default()
}

pub(super) fn reconcile_successful_announcement(
    harness: &AgentRuntime,
    engine: &Engine,
    router_id: &str,
    batch: &[WorkEvent],
    reply_submission: Option<&str>,
) {
    let Some(router_rec) = engine.session(router_id) else {
        return;
    };
    let batch_msgs: Vec<&Message> = reply_submission
        .and_then(|submission| {
            router_rec.messages.iter().position(|message| {
                message.id == submission
                    && matches!(
                        &message.source,
                        MessageSource::SystemEvent { event_kind }
                        if event_kind == "work_event_batch"
                    )
            })
        })
        .map_or_default(|start| {
            router_rec.messages[start + 1..]
                .iter()
                .take_while(|message| message.role != Role::User)
                .collect()
        });
    let wrong_tool_or_error = batch_msgs.iter().any(|message| {
        message.content.iter().any(|block| match block {
            flowy_agent_core::ContentBlock::ToolCall { name, .. } => {
                matches!(
                    name.as_str(),
                    "dispatch_work"
                        | "control_work"
                        | "ask_user_choice"
                        | "manage_work"
                )
            }
            flowy_agent_core::ContentBlock::ToolResult {
                is_error: Some(true),
                ..
            } => true,
            _ => false,
        })
    });
    let reply = if wrong_tool_or_error {
        None
    } else {
        batch_msgs.iter().copied().rfind(|message| {
            message.role == Role::Assistant
                && !message.content.iter().any(|block| {
                    matches!(
                        block,
                        flowy_agent_core::ContentBlock::ToolCall { .. }
                    )
                })
        })
    };
    let mut keys_for_slot = Vec::new();
    let mut grouped: Vec<(Option<String>, String, u32)> = Vec::new();
    for ev in batch {
        if !matches!(ev.kind, WorkEventKind::Completed | WorkEventKind::Failed)
        {
            continue;
        }
        let current_ver = engine.current_task_version(&ev.worker_id);
        if ev
            .contract_revision
            .is_some_and(|ev_ver| current_ver.is_some_and(|cur| ev_ver < cur))
        {
            continue;
        }
        let Some(rec) = result_for_event(&router_rec, ev) else {
            continue;
        };
        if current_ver.is_some_and(|cur| rec.contract_revision < cur) {
            continue;
        }
        if !is_result_deliverable_to_chat(&router_rec, rec) {
            continue;
        }
        keys_for_slot.push(rec.result_key.clone());
        if !rec.legacy_fallback {
            grouped.push((
                rec.origin_message_id.clone(),
                rec.result_key.clone(),
                rec.contract_revision,
            ));
        }
    }

    let summary_text = reply
        .map(|m| sanitize_user_facing_text(&m.text()))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let needs_synthesis = batch_needs_stage_synthesis(
        &harness.child_works(router_id),
        Some(&router_rec),
        batch,
    );
    let single_origin = grouped
        .first()
        .and_then(|(origin, _, _)| origin.clone())
        .filter(|first_origin| {
            origin_resolves_to_visible_user_turn(
                &router_rec,
                Some(first_origin.as_str()),
            ) && grouped
                .iter()
                .all(|(o, _, _)| o.as_deref() == Some(first_origin.as_str()))
        });
    let summary_grounded = summary_text
        .as_deref()
        .zip(single_origin.as_deref())
        .is_some_and(|(summary, origin_id)| {
            let group_recs: Vec<&QuestionResultRecord> = router_rec
                .question_results
                .iter()
                .filter(|r| {
                    r.origin_message_id.as_deref() == Some(origin_id)
                        && !r.legacy_fallback
                        && !r.is_error
                })
                .collect();
            if group_recs.is_empty() {
                return false;
            }
            let store = harness.state.artifact_store.get();
            let claimed_files =
                crate::verify::extract_explicit_filenames(summary);
            claimed_files.iter().all(|fname| {
                let low = fname.to_ascii_lowercase();
                group_recs.iter().any(|r| {
                    r.body.to_ascii_lowercase().contains(&low)
                        || r.sources
                            .iter()
                            .any(|s| s.to_ascii_lowercase().contains(&low))
                        || store.is_some_and(|s| {
                            r.artifact_ids.iter().any(|aid| {
                                s.get(aid).ok().flatten().is_some_and(|item| {
                                    item.manifest
                                        .original_basename
                                        .eq_ignore_ascii_case(fname)
                                        || item
                                            .manifest
                                            .receipt
                                            .display_name
                                            .eq_ignore_ascii_case(fname)
                                        || item
                                            .manifest
                                            .source_relative_path
                                            .to_ascii_lowercase()
                                            .ends_with(&low)
                                })
                            })
                        })
                })
            })
        });
    let mut summary_saved = false;
    if needs_synthesis
        && summary_grounded
        && let (Some(origin_id), Some(summary)) = (single_origin, summary_text)
    {
        let mut expected_revs: Vec<(String, u32)> = router_rec
            .question_results
            .iter()
            .filter(|r| {
                r.origin_message_id.as_deref() == Some(origin_id.as_str())
                    && !r.legacy_fallback
            })
            .filter_map(|r| {
                let cur = engine.current_task_version(&r.worker_id);
                cur.is_none_or(|c| r.contract_revision >= c)
                    .then(|| (r.result_key.clone(), r.contract_revision))
            })
            .collect();
        for (_, key, rev) in &grouped {
            if !expected_revs.iter().any(|(k, _)| k == key) {
                expected_revs.push((key.clone(), *rev));
            }
        }
        if !expected_revs.is_empty()
            && engine
                .record_question_summary(
                    router_id,
                    &origin_id,
                    &expected_revs,
                    summary,
                )
                .unwrap_or(false)
        {
            summary_saved = true;
            harness.state.stream_changed(router_id);
        }
    }
    if !keys_for_slot.is_empty() {
        let _ = engine.mark_question_results_delivered(
            router_id,
            &keys_for_slot,
            false,
            None,
        );
        harness.state.stream_changed(router_id);
    }
    tracing::info!(
        target: "flowy.timeline",
        event = "work_event_batch_reconciled",
        root_session_id = %router_id,
        summary_saved,
        delivered_to_slot = keys_for_slot.len(),
        "reconciled WorkEventBatch delivery"
    );
}

#[cfg(test)]
mod tests {
    use super::{displayed_failure, failure_evidence_line};

    #[test]
    fn a_stopped_worker_reports_the_watchdog_not_the_status_key() {
        let line = failure_evidence_line(
            "assemble_run",
            "powershell",
            0,
            "powershell,glob,read_file",
            "CYCLE_GUARD_TRIPPED: zero-commit stall watchdog tripped after 10/10 steps at committed_wal_seq=0",
        );
        assert!(line.contains("goal=assemble_run"));
        assert!(line.contains("last_tool=powershell"));
        assert!(line.contains("book_generation=0"));
        assert!(line.contains("CYCLE_GUARD_TRIPPED"));
        assert!(!line.contains("chat.status_error"));
    }

    #[test]
    fn a_cycle_guard_keeps_the_book_fault_in_front() {
        let shown = displayed_failure(
            "CYCLE_GUARD_TRIPPED: consecutive all-error turns reached 4/4",
            "Error: missing: no plan plan-rebirth-120s-01. known plans: plan-rebirth-120s",
        );
        assert!(shown.starts_with("Error: missing"));
        assert!(shown.contains("plan-rebirth-120s"));
        assert!(shown.contains("CYCLE_GUARD_TRIPPED"));
    }
}

#[cfg(test)]
mod recovery_tests;
