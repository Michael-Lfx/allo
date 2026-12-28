//! Multi-step open-goal continuation wakeups and read-only file disambiguation parking.

use std::fmt::Write as _;
use std::sync::Arc;

use flowy_agent_core::{
    AcceptedMessage, Engine, GoalPhase, GoalStep, MessageSource, OpenGoal,
    PendingCard, QuestionResultRecord, Role, SessionRecord, SubmissionOutcome,
    TurnState,
};

use crate::handle::observer::persist_index;
use crate::handle::{
    AgentRuntime, ChatLine, HostState, ResumedSubmission, lock, now_ms,
};

use super::deliverable_verification::{
    is_result_deliverable_to_chat, is_visible_user_prompt,
};
use super::inbox::{WorkEvent, WorkEventKind};

fn later_user_message(record: &SessionRecord, origin_message_id: &str) -> bool {
    let Some(pos) = record
        .messages
        .iter()
        .position(|message| message.id == origin_message_id)
    else {
        return false;
    };
    record.messages[pos + 1..].iter().any(|message| {
        message.role == Role::User && message.source == MessageSource::User
    })
}

fn consumed(goal: &OpenGoal) -> bool {
    goal.steps.last().is_some_and(|step| {
        if let Some(id) = step.current_receipt() {
            goal.continued_through_receipt_id.as_deref() == Some(id)
        } else {
            goal.continued_through_work_id.as_ref() == Some(&step.work_id)
        }
    })
}

/// A correction replaces the last dispatch it was issued against. Later
/// plain dispatches on that worker must not adopt a prior correction.
fn apply_corrections(
    goal: &mut OpenGoal,
    workers: &[SessionRecord],
    receipts: &[AcceptedMessage],
) -> bool {
    let mut pending = false;
    for worker in workers {
        if !goal.steps.iter().any(|s| s.work_id == worker.id) {
            continue;
        }
        let Some(revision) = worker.revision_ledger.iter().rev().find(|rev| {
            rev.origin_message_id.as_ref() == Some(&goal.origin_message_id)
                && rev.status != flowy_agent_core::CorrectionStatus::Superseded
        }) else {
            continue;
        };
        // The next dispatch may already exist when the first wake arrives.
        // Associate the correction with the last prior dispatch, not the
        // worker's last dispatch as of this wake.
        let before = if let Some(id) = &revision.receipt_id {
            if goal.steps.iter().any(|s| {
                s.work_id == worker.id
                    && s.revision_receipt_id.as_ref() == Some(id)
                    && s.task_version == Some(revision.target_version)
            }) {
                // Already bound. Validate the outcome even when this
                // correction itself is no longer in the terminal journal.
                continue;
            }
            let Some(end) = receipts.iter().position(|r| r.id == *id) else {
                goal.phase = GoalPhase::Blocked;
                return true;
            };
            &receipts[..end]
        } else {
            receipts
        };
        let target = goal.steps.iter().rposition(|s| {
            s.work_id == worker.id
                && before.iter().any(|r| Some(&r.id) == s.receipt_id.as_ref())
        });
        let step = if let Some(index) = target {
            &mut goal.steps[index]
        } else {
            // No earlier receipt remains. A unique, already verified
            // predecessor with a lower version still identifies the target.
            let mut prior =
                goal.steps.iter_mut().filter(|s| s.work_id == worker.id);
            let (Some(only), None) = (prior.next(), prior.next()) else {
                goal.phase = GoalPhase::Blocked;
                return true;
            };
            if receipts
                .iter()
                .any(|r| Some(&r.id) == only.receipt_id.as_ref())
            {
                // The visible dispatch followed the correction.
                continue;
            }
            if only.task_version.is_none() || only.failure_sig.is_none() {
                goal.phase = GoalPhase::Blocked;
                return true;
            }
            only
        };
        if revision.target_version <= step.task_version.unwrap_or(0) {
            continue;
        }
        if let Some(id) = &revision.receipt_id {
            step.revision_receipt_id = Some(id.clone());
            step.task_version = Some(revision.target_version);
            step.brief_hash =
                flowy_agent_core::brief_fingerprint(&revision.brief);
            step.brief_preview = clip_chars(revision.brief.trim(), 180);
        } else {
            pending = true;
        }
        step.failure_sig = None;
        step.displaced_result = None;
        goal.continued_through_work_id = None;
        goal.continued_through_receipt_id = None;
    }
    pending
}

fn matching_result<'a>(
    origin: &str,
    step: &'a GoalStep,
    results: &'a [QuestionResultRecord],
) -> Option<&'a QuestionResultRecord> {
    let id = step.current_receipt()?;
    results
        .iter()
        .chain(step.displaced_result.as_deref())
        .find(|r| {
            r.worker_id == step.work_id
                && r.origin_message_id.as_deref() == Some(origin)
                && r.receipt_id.as_deref() == Some(id)
                && step
                    .task_version
                    .is_none_or(|version| version == r.contract_revision)
        })
}

/// Ordinary terminal receipts age out of a shared journal. Reconfirm a
/// previously verified success from both sides of its durable submission
/// binding. An absent receipt alone cannot establish a terminal outcome.
fn compacted_success(
    origin: &str,
    step: &GoalStep,
    worker: &SessionRecord,
    results: &[QuestionResultRecord],
) -> bool {
    let Some(result) = matching_result(origin, step, results) else {
        return false;
    };
    let (Some(root), Some(sub), Some(attempt), Some(version)) = (
        worker.root_session_id.as_ref(),
        result.submission_id.as_ref(),
        result.attempt_id.as_ref(),
        step.task_version,
    ) else {
        return false;
    };
    step.failure_sig.as_deref() == Some("")
        && !result.is_error
        && result.missing_items.is_empty()
        && worker.submission_revisions.get(sub) == Some(&version)
        && matches!(
            worker.submission_outcomes.get(sub),
            Some(SubmissionOutcome::Completed)
        )
        && worker.submission_attributions.get(sub).is_some_and(|attr| {
            attr.receipt_id == result.receipt_id
                && attr.origin_message_id == result.origin_message_id
                && attr.router_session_id.as_ref() == Some(root)
                && attr.attempt_id.as_ref() == Some(attempt)
        })
}

/// A worker can accept a new brief without changing its session id. Neither
/// its current status nor its last answer proves anything about this receipt.
fn step_outcome(
    origin: &str,
    step: &mut GoalStep,
    receipts: &[AcceptedMessage],
    workers: &[SessionRecord],
    results: &[QuestionResultRecord],
) -> Option<String> {
    let id = step.current_receipt()?;
    let worker = workers.iter().find(|w| w.id == step.work_id);
    let Some(receipt) = receipts.iter().find(|r| r.id == id) else {
        return Some(
            if worker
                .is_some_and(|w| compacted_success(origin, step, w, results))
            {
                String::new()
            } else {
                "stopped".into()
            },
        );
    };
    let worker = worker?;
    if receipt.origin_message_id.as_deref() != Some(origin)
        || receipt.router_session_id != worker.root_session_id
        || receipt
            .target_session_id
            .as_ref()
            .or(receipt.session_hint.as_ref())
            != Some(&worker.id)
    {
        return None;
    }
    if receipt.cancelled || receipt.quarantined || receipt.needs_verification {
        return Some("stopped".into());
    }
    if receipt.completed_at_ms.is_none() && !receipt.dead {
        return None;
    }
    let sub = receipt.submission_id.as_ref()?;
    let attr = worker.submission_attributions.get(sub)?;
    if attr.receipt_id.as_ref() != Some(&receipt.id)
        || attr.origin_message_id != receipt.origin_message_id
        || attr.router_session_id != receipt.router_session_id
        || attr.attempt_id.as_ref().is_some_and(|attempt| {
            Some(attempt) != receipt.last_attempt_id.as_ref()
        })
    {
        return None;
    }
    let version = worker.submission_revisions.get(sub).copied();
    if let (Some(expected), Some(actual)) = (step.task_version, version)
        && expected != actual
    {
        return None;
    }
    if step.task_version.is_none() {
        step.task_version = version;
    }
    let outcome = worker.submission_outcomes.get(sub)?;
    if matches!(outcome, SubmissionOutcome::Aborted) {
        return Some("stopped".into());
    }
    let result = matching_result(origin, step, results);
    if let Some(result) = result {
        if result.submission_id.as_ref() != Some(sub)
            || result.attempt_id.as_ref().is_some_and(|attempt| {
                Some(attempt) != receipt.last_attempt_id.as_ref()
            })
        {
            return None;
        }
        if result.is_error {
            return Some(format!(
                "failed:{}",
                clip_chars(result.body.trim(), 120)
            ));
        }
        if !result.missing_items.is_empty() {
            return Some(format!(
                "partial:{}",
                clip_chars(&result.missing_items.join(","), 180)
            ));
        }
    }
    match outcome {
        SubmissionOutcome::Completed if !receipt.dead => {
            result.map(|_| String::new())
        }
        SubmissionOutcome::Partial { missing } => {
            Some(format!("partial:{}", clip_chars(&missing.join(","), 180)))
        }
        SubmissionOutcome::Failed { .. } | SubmissionOutcome::Completed => {
            Some("failed".into())
        }
        SubmissionOutcome::Aborted => Some("stopped".into()),
    }
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn format_goal_continuation(
    record: &SessionRecord,
    goal: &flowy_agent_core::OpenGoal,
) -> String {
    let mut out = String::from(
        "[GoalContinuation]\nThe user's request is still open. Dispatch the next background step that advances it. Reuse constraints the user already gave; do not ask them to restate those constraints. Do not repeat a brief listed below. Set completes_request to false when the step is still only a prerequisite, and true only when that step finishes the request. If the request is already met, impossible, or you cannot proceed, say in one sentence where it stopped and do not dispatch.\n\nRequest:\n",
    );
    out.push_str(&clip_chars(&goal.objective, 1_200));
    out.push_str("\n\nSteps already dispatched:\n");
    for (index, step) in goal.steps.iter().enumerate() {
        let outcome = match step.failure_sig.as_deref() {
            Some("") => "completed",
            Some("stopped") => "stopped",
            Some(sig) => sig,
            None => "running",
        };
        let evidence = matching_result(
            &goal.origin_message_id,
            step,
            &record.question_results,
        )
        .map_or_default(|result| clip_chars(result.body.trim(), 240));
        let _ = writeln!(
            out,
            "{}. brief: {}\n   outcome: {outcome}\n   evidence: {evidence}",
            index + 1,
            clip_chars(&step.brief_preview, 180),
        );
    }
    clip_chars(&out, 3_500)
}

/// The last *settling* worker need not be the last dispatched worker.
pub(in crate::handle) fn worker_goal_needs_wake(
    engine: &Engine,
    router_id: &str,
    worker_id: &str,
) -> bool {
    let Some(record) = engine.session(router_id) else {
        return false;
    };
    record.open_goals.iter().any(|goal| {
        goal.phase == GoalPhase::Active
            && goal.steps.iter().any(|step| step.work_id == worker_id)
            && (!consumed(goal) || engine.with_session(worker_id, |worker| {
                worker.revision_ledger.iter().any(|entry| {
                    entry.origin_message_id.as_ref() == Some(&goal.origin_message_id)
                        && entry.status != flowy_agent_core::CorrectionStatus::Superseded
                        && !goal.steps.iter().any(|step| step.revision_receipt_id == entry.receipt_id)
                })
            }).unwrap_or(false))
    }) || record.question_results.iter().any(|r| {
        r.worker_id == worker_id && r.receipt_id.is_some()
            && !r.missing_items.is_empty()
            && r.origin_message_id.as_ref().is_some_and(|origin| {
                !record.open_goals.iter().any(|goal| goal.origin_message_id == *origin)
            })
            && engine.with_session(worker_id, |worker| {
                crate::handle::router::single_step_gap(worker, r)
            }).unwrap_or(false)
    })
}

fn continuation_id(router_id: &str, goal: &OpenGoal) -> Option<u128> {
    use sha2::{Digest as _, Sha256};
    let mut hash = Sha256::new();
    for id in ["goal-continuation-v1", router_id, &goal.origin_message_id]
        .into_iter()
        .chain(
            goal.steps
                .iter()
                .map(GoalStep::current_receipt)
                .collect::<Option<Vec<_>>>()?,
        )
    {
        hash.update(id.as_bytes());
        hash.update([0]);
    }
    Some(u128::from_le_bytes(hash.finalize()[..16].try_into().ok()?))
}

fn load_goal_receipts(
    queue: &flowy_agent_core::AcceptanceQueue,
    router_id: &str,
    workers: &[SessionRecord],
    open_goals: &[OpenGoal],
) -> std::io::Result<Vec<AcceptedMessage>> {
    let mut roots = Vec::with_capacity(1 + workers.len());
    roots.push(router_id);
    roots.extend(workers.iter().map(|worker| worker.id.as_str()));
    let mut receipt_ids: Vec<&str> = workers
        .iter()
        .flat_map(|worker| worker.revision_ledger.iter())
        .filter_map(|rev| rev.receipt_id.as_deref())
        .collect();
    for goal in open_goals {
        for step in &goal.steps {
            if let Some(id) = step.receipt_id.as_deref() {
                receipt_ids.push(id);
            }
            if let Some(id) = step.revision_receipt_id.as_deref() {
                receipt_ids.push(id);
            }
        }
    }
    queue.receipts_for_roots(&roots, &receipt_ids)
}

impl AgentRuntime {
    /// Called under the dispatch lock. On new work preserve proven results
    /// before a reused worker can overwrite the (origin, worker) result slot.
    /// A replay only repairs registrations and never settles another turn.
    pub(in crate::handle) fn reconcile_dispatch_steps(
        &self,
        engine: &Engine,
        router_id: &str,
        queue: &flowy_agent_core::AcceptanceQueue,
        new_dispatch: bool,
    ) -> Result<(), &'static str> {
        let workers = engine.child_sessions(router_id);
        let open_goals = engine
            .with_session(router_id, |record| record.open_goals.clone())
            .unwrap_or_default();
        let receipts =
            load_goal_receipts(queue, router_id, &workers, &open_goals)
                .map_err(|_| "STORAGE_ERROR")?;
        engine
            .update_open_goals(router_id, |record| {
                if new_dispatch {
                    refresh_goals(record, &receipts, &workers)
                } else {
                    crate::handle::router::recover_goal_steps(
                        record, &receipts, &workers,
                    )
                }
            })
            .map(|_| ())
            .map_err(|_| {
                self.state.report_storage_error();
                "STORAGE_ERROR"
            })
    }
}

fn refresh_goals(
    record: &mut SessionRecord,
    receipts: &[AcceptedMessage],
    workers: &[SessionRecord],
) -> bool {
    let previous = record.open_goals.clone();
    crate::handle::router::recover_goal_steps(record, receipts, workers);
    for goal in &mut record.open_goals {
        if goal.phase != GoalPhase::Active {
            continue;
        }
        if apply_corrections(goal, workers, receipts) {
            continue;
        }
        for step in &mut goal.steps {
            step.failure_sig = step_outcome(
                &goal.origin_message_id,
                step,
                receipts,
                workers,
                &record.question_results,
            );
        }
        if goal
            .steps
            .iter()
            .any(|step| step.failure_sig.as_deref() == Some("stopped"))
        {
            goal.phase = GoalPhase::Blocked;
            continue;
        }
        if goal.steps.iter().any(|step| step.failure_sig.is_none()) {
            continue;
        }
        if goal.steps.last().is_some_and(|step| step.completes_request)
            && goal
                .steps
                .iter()
                .all(|step| step.failure_sig.as_deref() == Some(""))
        {
            goal.phase = GoalPhase::Done;
        } else if goal.continuations_used >= goal.budget {
            goal.phase = GoalPhase::Blocked;
        }
    }
    previous != record.open_goals
}

fn mark_consumed(record: &mut SessionRecord, goal: &OpenGoal) -> bool {
    let Some(entry) = record.open_goals.iter_mut().find(|g| *g == goal) else {
        return false;
    };
    entry.continued_through_receipt_id = entry
        .steps
        .last()
        .and_then(GoalStep::current_receipt)
        .map(str::to_owned);
    entry.continued_through_work_id = None;
    true
}

fn goal_scope(
    root: &std::path::Path,
    record: &SessionRecord,
    goal: &OpenGoal,
) -> Option<flowy_agent_core::TurnScope> {
    use crate::handle::router::space_state;
    let origin = goal.origin_message_id.as_str();
    let position = record
        .messages
        .iter()
        .position(|msg| msg.id == origin && is_visible_user_prompt(msg))?;
    if let Some(boundary) =
        space_state::resolve_outbound_fold_boundary(root, &record.id).ok()?
    {
        let end = record
            .messages
            .iter()
            .position(|message| message.id == boundary)?;
        if position <= end {
            return None;
        }
    }
    let scope =
        space_state::recover_card_resume_turn_scope(root, record, Some(origin))
            .ok()??;
    let outbound = space_state::outbound_scope_for_origin(
        &scope.origin,
        scope.workspace.as_ref().map(|ws| ws.root.as_path()),
    );
    if space_state::message_recorded_scope_mismatch(record, origin, &outbound) {
        return None;
    }
    Some(scope)
}

fn interrupted(
    record: &SessionRecord,
    goal: &OpenGoal,
    receipts: &[AcceptedMessage],
) -> bool {
    record.status == TurnState::Stopped
        || !record.pending_router_followups.is_empty()
        || later_user_message(record, &goal.origin_message_id)
        || receipts.iter().any(|receipt| {
            if !receipt.strict_target
                || receipt.session_hint.as_ref() != Some(&record.id)
                || receipt.completed_at_ms.is_some()
                || receipt.cancelled
            {
                return false;
            }
            // A deferred Router prompt can contain a stop before it enters
            // the FIFO. Only a terminal, unambiguous failure demonstrably
            // older than the first dispatch can be ignored.
            if !receipt.dead
                || receipt.quarantined
                || receipt.needs_verification
                || !receipt.pending_effects.is_empty()
            {
                return true;
            }
            let first = goal
                .steps
                .first()
                .and_then(|step| step.receipt_id.as_ref())
                .and_then(|id| receipts.iter().find(|r| &r.id == id));
            first.is_none_or(|r| {
                receipt.created_at_ms >= r.created_at_ms
                    || receipt
                        .taken_at_ms
                        .is_none_or(|at| at >= r.created_at_ms)
            })
        })
}

fn dispatch_scope(
    root: &std::path::Path,
    record: &SessionRecord,
    goal: &OpenGoal,
    workers: &[SessionRecord],
    receipts: &[AcceptedMessage],
) -> Option<flowy_agent_core::TurnScope> {
    use crate::handle::router::space_state;
    if interrupted(record, goal, receipts) {
        return None;
    }
    let scope = goal_scope(root, record, goal)?;
    let outbound = space_state::outbound_scope_for_origin(
        &scope.origin,
        scope.workspace.as_ref().map(|ws| ws.root.as_path()),
    );
    for step in &goal.steps {
        let worker = workers.iter().find(|w| w.id == step.work_id)?;
        if !space_state::session_record_matches_scope(worker, &outbound)
            || worker.worker_provenance
                != flowy_agent_core::WorkerProvenance::Interactive
        {
            return None;
        }
    }
    Some(scope)
}

mod progress;

pub(super) fn schedule_goal_continuation(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
) {
    if !harness.can_execute_router(router_id) {
        return;
    }
    drive_goal(
        harness,
        router_id,
        #[cfg(test)]
        None,
    );
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Interruption {
    BeforeSubmit,
    BeforeCursor,
}

fn drive_goal(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    #[cfg(test)] interrupt: Option<Interruption>,
) {
    drive_selected_goal(
        harness,
        router_id,
        None,
        #[cfg(test)]
        interrupt,
    );
}

fn drive_selected_goal(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    selected: Option<&progress::ProgressTarget>,
    #[cfg(test)] interrupt: Option<Interruption>,
) {
    let Some(engine) = lock(&harness.engine).clone() else {
        return;
    };
    let Some(snapshot) = engine.session(router_id) else {
        return;
    };
    if !snapshot
        .open_goals
        .iter()
        .any(|g| g.phase == GoalPhase::Active)
        && !snapshot
            .question_results
            .iter()
            .any(|r| !r.missing_items.is_empty())
    {
        return;
    }
    let pre_staged = harness.pre_stage_worker_providers(Some(router_id));
    // Serialize with cancellation, corrections, new dispatches and submissions.
    // Submit the same deterministic turn after an interruption. No reservation
    // can be mistaken for delivery and there is no late rollback to race.
    let _dispatch = lock(&harness.state.dispatch);
    if lock(&harness.state.router_inboxes)
        .get(router_id)
        .is_some_and(|inbox| {
            inbox.announcement_in_flight || !inbox.events.is_empty()
        })
        || harness.is_session_busy_or_active(router_id)
        || harness.is_blocking_waiting_for_user(router_id)
        || harness
            .state
            .shutdown_requested
            .load(std::sync::atomic::Ordering::Acquire)
    {
        return;
    }
    let Some(current) = engine.session(router_id) else {
        return;
    };
    if current.archived
        || !current.pending_router_followups.is_empty()
        || selected.is_some_and(|target| {
            harness
                .state
                .context_generation
                .load(std::sync::atomic::Ordering::Acquire)
                != target.generation
                || harness.state.permission_epoch(router_id)
                    != target.permission_epoch
                || !current.open_goals.contains(&target.goal)
                || lock(&harness.state.active).as_deref() != Some(router_id)
                || current
                    .submission_scopes
                    .get(&target.goal.origin_message_id)
                    .and_then(crate::turn_context_scope_key)
                    .as_ref()
                    != Some(&target.scope)
        })
    {
        return;
    }
    let workers = engine.child_sessions(router_id);
    let queue =
        flowy_agent_core::AcceptanceQueue::new(harness.state.root.clone());
    let Ok(receipts) =
        load_goal_receipts(&queue, router_id, &workers, &current.open_goals)
    else {
        return;
    };
    if engine
        .update_open_goals(router_id, |record| {
            refresh_goals(record, &receipts, &workers)
        })
        .is_err()
    {
        harness.state.report_storage_error();
        return;
    }
    let Some(record) = engine.session(router_id) else {
        return;
    };
    for goal in &record.open_goals {
        if selected.is_some_and(|target| {
            target.goal.origin_message_id != goal.origin_message_id
        }) || goal.phase != GoalPhase::Active
            || consumed(goal)
            || super::result_settlement::reviewed_text_gap(
                &record, goal, &receipts,
            )
            || goal.steps.is_empty()
            || goal.steps.iter().any(|s| s.failure_sig.is_none())
            || workers.iter().any(|worker| {
                goal.steps.iter().any(|step| step.work_id == worker.id)
                    && (worker.status.is_busy()
                        || worker.status == TurnState::WaitingForUser
                        || !worker.pending_cards.is_empty())
            })
        {
            continue;
        }
        let Some(submission) = continuation_id(router_id, goal) else {
            continue;
        };
        let submitted =
            engine.submitted_session(submission).as_deref() == Some(router_id);
        if !submitted {
            let Some(scope) = dispatch_scope(
                &harness.state.root,
                &record,
                goal,
                &workers,
                &receipts,
            ) else {
                let blocked = engine.update_open_goals(router_id, |current| {
                    let Some(entry) =
                        current.open_goals.iter_mut().find(|g| *g == goal)
                    else {
                        return false;
                    };
                    entry.phase = GoalPhase::Blocked;
                    true
                });
                match blocked {
                    Ok(true) => {
                        progress::notify_blocked(&harness.state, router_id);
                    }
                    Err(_) => harness.state.report_storage_error(),
                    Ok(false) => {}
                }
                continue;
            };
            #[cfg(test)]
            if interrupt == Some(Interruption::BeforeSubmit) {
                return;
            }
            let prompt = format_goal_continuation(&record, goal);
            let result = harness.submit_message_targeted_locked(
                Some(router_id),
                &prompt,
                Some(submission),
                None,
                None,
                Some(ResumedSubmission {
                    skip_contract_evolve: true,
                    model_prompt_override: Some(prompt.clone()),
                    display_text_override: Some(String::new()),
                    skip_push_user_line: true,
                    prompt_source: MessageSource::SystemEvent {
                        event_kind: "goal_continuation".to_owned(),
                    },
                    is_router_announcement: false,
                    bypass_busy_queue: true,
                    origin_message_id: Some(goal.origin_message_id.clone()),
                    turn_scope: Some(scope),
                    pre_staged,
                    ..ResumedSubmission::default()
                }),
            );
            if result.is_err() {
                return;
            }
        }
        #[cfg(test)]
        if interrupt == Some(Interruption::BeforeCursor) {
            return;
        }
        if engine
            .update_open_goals(router_id, |current| {
                mark_consumed(current, goal)
            })
            .is_err()
        {
            harness.state.report_storage_error();
        }
        return;
    }
}

pub(in crate::handle) fn try_park_readonly_disambiguation_for_worker(
    engine: &Engine,
    state: &HostState,
    router_id: &str,
    worker_id: &str,
    submission_id: Option<&str>,
    result_key: Option<&str>,
) -> bool {
    let Some(router) = engine.session(router_id) else {
        return false;
    };
    let Some(worker) = engine.session(worker_id) else {
        return false;
    };
    if worker.target_candidates.is_empty()
        || worker.scoped_target_lock.is_some()
    {
        return false;
    }
    let origin_id = submission_id
        .and_then(|sub| worker.submission_attributions.get(sub))
        .and_then(|entry| entry.origin_message_id.clone())
        .or_else(|| {
            let mut origins = worker
                .target_candidates
                .values()
                .filter_map(|candidate| candidate.origin_message_id.as_ref());
            let first = origins.next()?;
            origins.all(|origin| origin == first).then(|| first.clone())
        });
    if let Some(ref oid) = origin_id
        && (router.resolved_target_locks.contains_key(oid)
            || router.pending_cards.iter().any(|card| {
                router.card_origins.get(card.card_id()).map(String::as_str)
                    == Some(oid.as_str())
            }))
    {
        return false;
    }
    let Some(origin) = origin_id.as_deref() else {
        return false;
    };
    let Some(prompt_message) = router.messages.iter().find(|message| {
        is_visible_user_prompt(message)
            && (message.id == origin
                || router
                    .submission_attributions
                    .get(&message.id)
                    .and_then(|entry| entry.origin_message_id.as_deref())
                    == Some(origin))
    }) else {
        return false;
    };
    let prompt_text = prompt_message.text();
    if prompt_text.trim().is_empty()
        || !crate::handle::target_scope::prompt_has_edit_intent(&prompt_text)
    {
        return false;
    }
    let cands: Vec<_> = worker
        .target_candidates
        .values()
        .filter(|candidate| {
            candidate.origin_message_id.as_deref() == Some(origin)
        })
        .cloned()
        .collect();
    let Some((_basename, mut group)) =
        crate::handle::target_scope::find_ambiguous_candidate_group(
            &cands,
            Some(&prompt_text),
        )
    else {
        return false;
    };
    if let flowy_agent_core::SessionOrigin::Project {
        project_id: Some(ref pid),
    } = worker.origin
        && !pid.trim().is_empty()
    {
        for cand in &mut group {
            if cand.project_id.is_none() {
                cand.project_id = Some(pid.trim().to_owned());
            }
        }
    }
    let _ = engine.record_target_candidates(router_id, group.clone());
    let now = now_ms();
    let card_id = format!("choice-{now}-{}", crate::handle::next_stamp());
    let options = group
        .iter()
        .map(|c| flowy_agent_core::DisambiguationOption {
            object_id: c.candidate_id.clone(),
            label: c.rel_path.clone(),
            anchor_summary: c.rel_path.clone(),
            extension: std::path::Path::new(&c.rel_path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned(),
        })
        .collect();
    let card = PendingCard::Disambiguation {
        card_id,
        created_at_ms: now,
        prompt: prompt_text,
        impact_boundary: "仅修改你选中的这 1 个文件，其他同名文件保持原样"
            .to_owned(),
        options,
        allow_multi: false,
        dispatch_receipt_id: None,
        submission: None,
    };
    if engine
        .park_pending_card_with_origin(router_id, card, None, origin_id)
        .is_err()
    {
        return false;
    }
    if let Some(key) = result_key
        && router.question_results.iter().any(|rec| {
            rec.result_key == key && is_result_deliverable_to_chat(&router, rec)
        })
    {
        let _ = engine.mark_question_results_delivered(
            router_id,
            &[key.to_owned()],
            false,
            None,
        );
    }
    if let Some(live) = lock(&state.live).get_mut(router_id) {
        live.status = crate::handle::TurnStatus::WaitingForUser;
        live.updated_at = now;
        let already_waiting = matches!(
            live.projection.lines.last(),
            Some(ChatLine::Status { text })
                if text == crate::handle::TurnStatus::WaitingForUser.key()
        );
        if !already_waiting {
            live.projection.lines.push(ChatLine::Status {
                text: crate::handle::TurnStatus::WaitingForUser.key().into(),
            });
        }
    }
    let _ = persist_index(state);
    state.push_update(crate::handle::AgentUpdate::Session {
        id: router_id.to_owned(),
    });
    state.push_update(crate::handle::AgentUpdate::Sessions);
    true
}

#[cfg(test)]
#[path = "../router_tests/goal_receipts.rs"]
mod goal_receipts;

/// If a settled `ReadOnly` Worker discovered `>= 2` same-basename regular
/// workspace files for an originating user prompt expressing modification
/// intent, park a [`PendingCard::Disambiguation`] directly on the Router
/// anchored to `origin_message_id` (0 premature writes, skips unnecessary
/// `[WorkEventBatch]` LLM turn).
pub(super) fn park_readonly_file_disambiguations(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    drained: &mut Vec<WorkEvent>,
) {
    let Some(engine) = lock(&harness.engine).clone() else {
        return;
    };
    drained.retain(|event| {
        if event.kind != WorkEventKind::Completed {
            return true;
        }
        if event.contract_revision.is_some_and(|ev_ver| {
            engine
                .current_task_version(&event.worker_id)
                .is_some_and(|cur| ev_ver < cur)
        }) {
            return true;
        }
        !try_park_readonly_disambiguation_for_worker(
            &engine,
            &harness.state,
            router_id,
            &event.worker_id,
            event.submission_id.as_deref(),
            event.result_key.as_deref(),
        )
    });
}
