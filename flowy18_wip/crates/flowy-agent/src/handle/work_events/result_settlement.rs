//! Durable Worker question-result commits and announcement batch reconciliation.

use std::borrow::Cow;

use flowy_agent_core::{
    AcceptanceQueue, ContentBlock, Engine, Message, MessageSource,
    QuestionResultRecord, Role, SessionRecord, SubmissionOutcome, TurnState,
    WorkContract,
};

use crate::handle::{
    AgentRuntime, HostState, lock, now_ms,
    router::space_state,
    work::{latest_session_submission_id, receipt_matches_submission},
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

// The current Router window may have changed since dispatch. Compare only
// the original message's durable scope with the owning Worker's scope.
fn router_scope_matches(
    router: &SessionRecord,
    message_id: &str,
    worker: &SessionRecord,
) -> bool {
    let scope = space_state::outbound_scope_for_origin(
        &worker.origin,
        worker.workspace.as_ref().map(|ws| ws.root.as_path()),
    );
    recorded_scope_matches(router, message_id, &scope)
}

pub(super) fn recorded_scope_matches(
    router: &SessionRecord,
    message_id: &str,
    scope: &flowy_agent_core::OutboundContextScope,
) -> bool {
    let recorded = router.submission_scopes.get(message_id);
    if recorded.is_none() && router.turn_context_scopes.is_empty() {
        return true;
    }
    !space_state::message_recorded_scope_mismatch(router, message_id, scope)
        && recorded.is_none_or(|r| {
            *scope
                == space_state::outbound_scope_for_origin(
                    &r.origin,
                    r.workspace.as_ref().map(|ws| ws.root.as_path()),
                )
        })
}

// The prompt bounds one submission. Late messages can still carry a
// different turn id inside that window. Untagged histories match each other.
fn messages_for_turn(slice: &[Message]) -> Cow<'_, [Message]> {
    let Some(anchor) = slice.first() else {
        return Cow::Borrowed(slice);
    };
    let same_turn = |message: &Message| message.turn_id == anchor.turn_id;
    if slice.iter().all(same_turn) {
        Cow::Borrowed(slice)
    } else {
        Cow::Owned(slice.iter().filter(|m| same_turn(m)).cloned().collect())
    }
}

pub(in crate::handle) fn commit_worker_question_result(
    engine: &Engine,
    state: &HostState,
    input: CommitResultInput<'_>,
) -> std::io::Result<Option<CommitResultOutcome>> {
    commit_result(engine, state, input, false)
}

pub(in crate::handle) fn commit_result(
    engine: &Engine,
    state: &HostState,
    input: CommitResultInput<'_>,
    recovered: bool,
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

    // A callback identifies a submission. Neither the active lease nor a
    // dispatch for some other question is a substitute for that identity.
    let Some(sub) = input.submission_id.filter(|sub| !sub.is_empty()) else {
        return Ok(None);
    };
    let slice = submission_message_slice(&worker_rec.messages, Some(sub));
    let attribution = worker_rec.submission_attributions.get(sub);
    let message_receipt =
        slice.first().and_then(|m| m.dispatch_receipt_id.as_deref());
    let receipt_id = input
        .receipt_id
        .or_else(|| attribution.and_then(|a| a.receipt_id.as_deref()))
        .or(message_receipt);
    let receipt = receipt_id
        .map(|id| AcceptanceQueue::new(state.root.clone()).get(id))
        .transpose()?
        .flatten();
    let bound = receipt.as_ref();
    if !recovered
        && let (Some(id), Some(attempt)) = (receipt_id, input.attempt_id)
    {
        let store = state
            .work_pool
            .existing_runtime_store()
            .map_err(std::io::Error::other)?
            .ok_or_else(|| std::io::Error::other("missing Work store"))?;
        let row = store
            .get_intake(
                &flowy_agent_store::ReceiptId::new(id)
                    .map_err(std::io::Error::other)?,
            )
            .map_err(std::io::Error::other)?;
        if row.is_none_or(|r| {
            r.root_session_id != input.router_id
                || r.session_id
                    .as_ref()
                    .map(flowy_agent_store::SessionId::as_str)
                    != Some(input.worker_id)
                || r.attempt_id
                    .as_ref()
                    .map(flowy_agent_store::AttemptId::as_str)
                    != Some(attempt)
                || r.submission_id.as_deref() != Some(sub)
                || matches!(
                    r.status,
                    flowy_agent_store::IntakeStatus::Cancelled
                        | flowy_agent_store::IntakeStatus::NeedsVerification
                )
        }) {
            return Ok(None);
        }
    }
    let _plan_guard = bound
        .filter(|r| r.is_assignment())
        .map(|_| lock(&state.dispatch));
    if let Some(r) = bound
        && !crate::handle::router_tasks::settlement::may_publish(
            state,
            engine,
            r,
            input.worker_id,
            sub,
            recovered,
        )
    {
        return Ok(None);
    }
    let attempt = bound.and_then(|r| r.last_attempt_id.as_deref());
    let resumed = bound.is_some_and(|r| {
        message_receipt == Some(r.id.as_str())
            && crate::handle::work::confirmed_card_resume(&worker_rec, sub, r)
    });
    let invalid_receipt = receipt_id.is_some()
        && bound.is_none_or(|r| {
            r.cancelled
                || attempt.is_none()
                || !(resumed || receipt_matches_submission(&worker_rec, sub, r))
        });
    let scoped = super::goal_belief::submission_scope_matches(&worker_rec, sub);
    // Unscoped historical snapshots still support recovery of the original
    // text and formal file checks. They cannot prove a current prose gap.
    let unscoped_history = worker_rec.origin
        == flowy_agent_core::SessionOrigin::Unknown
        && !worker_rec.submission_scopes.contains_key(sub)
        && worker_rec.turn_context_scopes.is_empty();
    if invalid_receipt
        || (!scoped && !unscoped_history)
        || message_receipt.is_some_and(|id| Some(id) != receipt_id)
        || input
            .attempt_id
            .is_some_and(|id| resumed || Some(id) != attempt)
        || attribution
            .and_then(|a| a.router_session_id.as_deref())
            .is_some_and(|id| id != input.router_id)
        || (slice.is_empty() && bound.is_none())
    {
        return Ok(None);
    }
    let receipt_attr =
        receipt_id.and_then(|id| worker_rec.receipt_attributions.get(id));
    let dispatch = receipt_id.and_then(|id| {
        router_rec
            .dispatch_requests
            .values()
            .find(|d| d.receipt_id == id)
    });
    let origins = [
        attribution.and_then(|a| a.origin_message_id.as_deref()),
        bound.and_then(|r| r.origin_message_id.as_deref()),
        receipt_attr.and_then(|a| a.origin_message_id.as_deref()),
        dispatch.and_then(|d| d.origin_message_id.as_deref()),
    ];
    let origin = origins.into_iter().flatten().next();
    if origins.into_iter().flatten().any(|id| Some(id) != origin)
        || origin.is_some_and(|id| {
            !router_scope_matches(&router_rec, id, &worker_rec)
        })
        || dispatch.is_some_and(|d| d.worker_id != input.worker_id)
        || receipt_attr
            .and_then(|a| a.router_session_id.as_deref())
            .is_some_and(|id| id != input.router_id)
    {
        return Ok(None);
    }
    let revision = worker_rec
        .submission_revisions
        .get(sub)
        .copied()
        .or_else(|| bound.and_then(|r| r.expected_task_version));
    let contract_revision = revision.unwrap_or_default();
    let current = worker_rec.current_task_version();
    let historical = input.submission_id.filter(|_| {
        revision.is_none()
            || contract_revision != current
            || worker_rec
                .work_contract
                .as_ref()
                .is_some_and(|c| c.revision != contract_revision)
    });
    let latest = latest_session_submission_id(&worker_rec);
    let latest_turn = latest.as_deref() == Some(sub);
    if !latest_turn
        && origin.is_some()
        && latest
            .as_deref()
            .and_then(|id| worker_rec.submission_attributions.get(id))
            .and_then(|a| a.origin_message_id.as_deref())
            == origin
    {
        return Ok(None);
    }
    let result_key = receipt_id
        .map_or_else(|| format!("sub:{sub}"), |id| format!("receipt:{id}"));
    // Other origins may still need their own historical result on restart.
    // A prior callback for this same slot cannot revise a saved verdict, even
    // while its replacement has no result yet.
    if router_rec.question_results.iter().any(|r| {
        r.worker_id == input.worker_id
            && (r.result_key == result_key
                || (origin.is_some()
                    && r.origin_message_id.as_deref() == origin))
            && (historical.is_some()
                || !latest_turn
                || r.contract_revision > contract_revision
                || (r.receipt_id.is_some() && bound.is_none())
                || (r.submission_id.as_deref() == Some(sub)
                    && (r.result_key != result_key
                        || (!r.is_error && input.is_error))))
    }) {
        return Ok(None);
    }
    let origin_message_id = origin.map(str::to_owned);
    let origin_resolved =
        origin_resolves_to_visible_user_turn(&router_rec, origin);
    let effective_receipt_id = receipt_id.map(str::to_owned);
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

    let can_report_text_gap = scoped
        && historical.is_none()
        && latest_turn
        && origin_resolved
        && bound.is_some_and(|r| r.expected_deliverables.is_empty())
        && worker_rec
            .work_contract
            .as_ref()
            .is_none_or(|c| c.required_items.is_empty())
        && matches!(
            worker_rec.submission_outcomes.get(sub),
            Some(SubmissionOutcome::Completed)
        );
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
            let turn = messages_for_turn(slice);
            let final_body = confirmed_final_assistant_body(&turn, None, false)
                .unwrap_or_default();
            let has_usable = !final_body.trim().is_empty()
                || !verified.matched_artifact_ids.is_empty();
            if has_usable {
                if !verified.missing_items.is_empty() && update_partial {
                    engine.set_submission_outcome(
                        input.worker_id,
                        sub,
                        SubmissionOutcome::Partial {
                            missing: verified.missing_items.clone(),
                        },
                    )?;
                }
                (
                    final_body,
                    verified.matched_artifact_ids,
                    false,
                    verified.missing_items,
                )
            } else {
                // Conflicting text alone is not a failed delivery by this turn.
                if turn.len() != slice.len()
                    || (historical.is_some()
                        && worker_rec.work_contract.is_none())
                {
                    return Ok(None);
                }
                if previous.is_none()
                    && !matches!(
                        worker_rec.submission_outcomes.get(sub),
                        Some(SubmissionOutcome::Failed { .. })
                    )
                {
                    engine.set_submission_outcome(
                        input.worker_id,
                        sub,
                        SubmissionOutcome::Failed {
                            message: "MISSING_DELIVERABLE".to_owned(),
                        },
                    )?;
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
    if can_report_text_gap
        && !effective_is_error
        && artifact_ids.is_empty()
        && !missing_items.is_empty()
    {
        engine.set_submission_outcome(
            input.worker_id,
            sub,
            SubmissionOutcome::Partial {
                missing: missing_items.clone(),
            },
        )?;
    }
    let worker_title = worker_rec.title.trim().to_owned();
    let record = QuestionResultRecord {
        result_key,
        origin_message_id,
        worker_id: input.worker_id.to_owned(),
        worker_title,
        receipt_id: effective_receipt_id,
        attempt_id: attempt.filter(|_| !resumed).map(str::to_owned),
        submission_id: Some(sub.to_owned()),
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
    failure_reason_key(&raw).unwrap_or("chat.status_error")
}

pub(in crate::handle) fn failure_reason_key(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.starts_with("cycle_guard_tripped: zero-commit stall") {
        Some("chat.error_stalled")
    } else if lower.starts_with("cycle_guard_tripped:") {
        Some("chat.error_cycle")
    } else if lower.contains("max_tool_turns_reached") {
        Some("chat.error_turn_limit_reached")
    } else {
        None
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
    let messages =
        super::goal_belief::submission_tool_messages(&rec, submission_id);
    let tool_error = last_tool_error(messages);
    let shown = displayed_failure(&raw, &tool_error);
    let error = if shown.is_empty() {
        worker_failure_error_key(engine, worker_id, submission_id)
    } else {
        shown.as_str()
    };
    let goal = super::goal_belief::submission_goal(
        engine,
        &rec,
        submission_id,
        rec.work_contract
            .iter()
            .filter_map(|contract| contract.goal_capability.as_deref())
            .chain(messages.iter().flat_map(|m| &m.content).filter_map(
                |block| match block {
                    ContentBlock::ToolCall { name, .. } => Some(name.as_str()),
                    _ => None,
                },
            )),
    )
    .unwrap_or("-");
    let succeeded =
        super::goal_belief::succeeded_tool_names(&rec, submission_id).join(",");
    failure_evidence_line(
        goal,
        &last_tool_name(messages),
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

pub(in crate::handle) fn raw_failure_text(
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
        TurnState::Error { message }
            if latest_session_submission_id(rec).as_deref()
                == submission_id =>
        {
            Some(message.clone())
        }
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

// A confirmed choice already reviewed the original text gap. A successful
// final dispatch from that exact confirmation must not ask the same question
// again. This does not certify the prior answer or close the goal.
pub(super) fn reviewed_text_gap(
    router: &SessionRecord,
    goal: &flowy_agent_core::OpenGoal,
    receipts: &[flowy_agent_core::AcceptedMessage],
) -> bool {
    let [first, last] = goal.steps.as_slice() else {
        return false;
    };
    let (Some(initial), Some(final_id)) =
        (first.current_receipt(), last.current_receipt())
    else {
        return false;
    };
    let Some(original) = receipts.iter().find(|r| r.id == initial) else {
        return false;
    };
    if !first.completes_request
        || !last.completes_request
        || goal.continued_through_receipt_id.as_deref() != Some(initial)
        || last.failure_sig.as_deref() != Some("")
        || !original.expected_deliverables.is_empty()
        || !original.expected_write_paths.is_empty()
        || original.last_attempt_id.is_none()
        || original.submission_id.is_none()
    {
        return false;
    }
    let gap = router
        .question_results
        .iter()
        .chain(first.displaced_result.as_deref())
        .any(|r| {
            r.receipt_id.as_deref() == Some(initial)
                && r.attempt_id == original.last_attempt_id
                && r.submission_id == original.submission_id
                && r.origin_message_id.as_ref() == Some(&goal.origin_message_id)
                && r.worker_id == first.work_id
                && Some(r.contract_revision) == first.task_version
                && !r.is_error
                && r.artifact_ids.is_empty()
                && r.missing_items.len() == 1
        });
    if !gap {
        return false;
    }
    for (sub, attr) in &router.submission_attributions {
        let Some(card) = attr
            .dispatch_identity
            .as_deref()
            .and_then(|id| id.strip_prefix("resume:"))
        else {
            continue;
        };
        if attr.origin_message_id.as_ref() != Some(&goal.origin_message_id)
            || !router.consumed_card_resolutions.contains(card)
            || router.card_origins.get(card) != Some(&goal.origin_message_id)
        {
            continue;
        }
        let turn = submission_message_slice(&router.messages, Some(sub));
        let Some(anchor) = turn.first().filter(|m| {
            m.turn_id.is_some() && matches!(m.source, MessageSource::CardResume)
        }) else {
            continue;
        };
        for result in turn.iter().filter(|m| {
            m.turn_id == anchor.turn_id && matches!(&m.source, MessageSource::Tool { tool } if tool == "dispatch_work")
        }) {
            if result.content.iter().any(|block| {
                let ContentBlock::ToolResult { content, is_error, .. } = block else { return false; };
                *is_error != Some(true) && content.iter().filter_map(ContentBlock::as_text)
                    .filter_map(|text| serde_json::from_str::<crate::handle::router::DispatchWorkResult>(text).ok())
                    .any(|sent| !sent.deduplicated && sent.work_id == last.work_id && sent.receipt_id == final_id)
            }) {
                return true;
            }
        }
    }
    false
}

pub(super) fn reconcile_successful_announcement(
    harness: &AgentRuntime,
    engine: &Engine,
    router_id: &str,
    batch: &[WorkEvent],
    evidence: &[QuestionResultRecord],
    reply_submission: Option<&str>,
) {
    let Some(router_rec) = engine.session(router_id) else {
        return;
    };
    let Some(submission) = reply_submission else {
        return;
    };
    let batch_turn =
        submission_message_slice(&router_rec.messages, Some(submission));
    if !matches!(batch_turn.first().map(|m| &m.source),
        Some(MessageSource::SystemEvent { event_kind }) if event_kind == "work_event_batch"
    ) {
        return;
    }
    // A summary belongs to the exact set sent to the Router. One surviving
    // member cannot authorize a replacement that arrived during the request.
    if evidence.is_empty()
        || evidence.iter().any(|record| {
            record.legacy_fallback
                || record.submission_id.is_none()
                || !is_result_deliverable_to_chat(&router_rec, record)
                || !router_rec.question_results.contains(record)
                || !engine
                    .with_session(&record.worker_id, |worker| {
                        worker.root_session_id.as_deref() == Some(router_id)
                            && record.contract_revision != 0
                            && worker.current_task_version()
                                == record.contract_revision
                            && record.origin_message_id.as_deref().is_some_and(
                                |origin| {
                                    router_scope_matches(
                                        &router_rec,
                                        origin,
                                        worker,
                                    )
                                },
                            )
                            && router_scope_matches(
                                &router_rec,
                                submission,
                                worker,
                            )
                    })
                    .unwrap_or(false)
        })
    {
        return;
    }
    let mut keys_for_slot = Vec::new();
    for ev in batch {
        if !matches!(ev.kind, WorkEventKind::Completed | WorkEventKind::Failed)
        {
            continue;
        }
        let Some(rec) =
            result_for_event(&router_rec, ev).filter(|r| evidence.contains(r))
        else {
            return;
        };
        keys_for_slot.push(rec.result_key.clone());
    }
    if keys_for_slot.is_empty() {
        return;
    }
    let batch_msgs = messages_for_turn(batch_turn);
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
        batch_msgs.iter().rfind(|message| {
            message.role == Role::Assistant
                && !message.content.iter().any(|block| {
                    matches!(
                        block,
                        flowy_agent_core::ContentBlock::ToolCall { .. }
                    )
                })
        })
    };
    let summary_text = reply
        .map(|m| sanitize_user_facing_text(&m.text()))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let needs_synthesis = batch_needs_stage_synthesis(
        &harness.child_works(router_id),
        Some(&router_rec),
        batch,
    );
    let single_origin = evidence
        .first()
        .and_then(|r| r.origin_message_id.as_deref())
        .filter(|&origin| {
            evidence
                .iter()
                .all(|r| r.origin_message_id.as_deref() == Some(origin))
                && router_rec
                    .question_results
                    .iter()
                    .filter(|r| {
                        r.origin_message_id.as_deref() == Some(origin)
                            && !r.legacy_fallback
                    })
                    .all(|r| evidence.contains(r))
        });
    let summary_grounded = summary_text
        .as_deref()
        .filter(|_| single_origin.is_some())
        .is_some_and(|summary| {
            let group_recs: Vec<_> =
                evidence.iter().filter(|r| !r.is_error).collect();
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
    let summary_saved = needs_synthesis
        && summary_grounded
        && single_origin.zip(summary_text).is_some_and(
            |(origin_id, summary)| {
                engine
                    .record_question_summary_for_results(
                        router_id, origin_id, evidence, summary,
                    )
                    .unwrap_or(false)
            },
        );
    let _ = engine.mark_question_results_delivered(
        router_id,
        &keys_for_slot,
        false,
        None,
    );
    harness.state.stream_changed(router_id);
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

#[cfg(test)]
mod order_tests;
