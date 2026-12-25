//! Autonomous acceptance queue drain loop, wakeup deadlines, and startup reconciliation.

use flowy_agent_core::SessionRole;

use super::effect_settlement::unsettled_effect_owner;
use super::retry_backoff::{monotonic_now_ms, probe_clock_jump};
use crate::handle::{
    AcceptanceQueue, AcceptedMessage, AgentRuntime, AgentUpdate, Arc, Engine,
    HostState, Ordering, ReceiptState, TurnStatus, lock, now_ms,
    submission_committed_in_session,
};

impl AgentRuntime {
    pub(in crate::handle) fn kick_autonomous_drain(self: &Arc<Self>) {
        if !self.state.autonomous_drain.load(Ordering::Acquire)
            || self.is_initializing()
        {
            return;
        }
        self.wake_plans();
        probe_clock_jump(&self.state.drain_sleep_until_ms);
        if self
            .state
            .drain_wakeup_scheduled
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let weak = Arc::downgrade(self);
        self.runtime.spawn(async move {
            let Some(harness) = weak.upgrade() else {
                return;
            };
            harness
                .state
                .drain_wakeup_scheduled
                .store(false, Ordering::Release);
            if !harness.state.autonomous_drain.load(Ordering::Acquire) {
                return;
            }
            probe_clock_jump(&harness.state.drain_sleep_until_ms);
            let max_slots = harness.max_concurrent_works();
            // Fill all currently available concurrency slots in a single pass
            // while bounding iterations in case multiple receipts immediately
            // settle (e.g. disambiguation cards) without occupying a slot.
            let max_passes = max_slots.saturating_add(16);
            for _ in 0..max_passes {
                let h = Arc::clone(&harness);
                match tokio::task::spawn_blocking(move || h.run_accepted_once())
                    .await
                {
                    Ok(Ok(Some(_))) => {}
                    Ok(Ok(None)) | Err(_) => break,
                    Ok(Err(error)) => {
                        tracing::warn!(
                            target: "flowy.acceptance",
                            error,
                            "autonomous drain could not start next receipt"
                        );
                        break;
                    }
                }
            }
            let delay_ms = harness.next_autonomous_wakeup_delay_ms();
            let Some(delay_ms) = delay_ms else {
                return;
            };
            probe_clock_jump(&harness.state.drain_sleep_until_ms);
            let target_ms = monotonic_now_ms().saturating_add(delay_ms).max(1);
            let mut scheduled = false;
            let mut observed =
                harness.state.drain_sleep_until_ms.load(Ordering::Acquire);
            while observed == 0 || target_ms < observed {
                match harness.state.drain_sleep_until_ms.compare_exchange_weak(
                    observed,
                    target_ms,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        scheduled = true;
                        break;
                    }
                    Err(actual) => observed = actual,
                }
            }
            if !scheduled {
                return;
            }
            let cancel = harness.state.drain_cancel.clone();
            let sleep_flag = Arc::clone(&harness.state);
            // Drop strong AgentRuntime reference before sleeping.
            drop(harness);
            tokio::select! {
                () = cancel.cancelled() => {
                    let _ = sleep_flag.drain_sleep_until_ms.compare_exchange(
                        target_ms,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    return;
                }
                () = tokio::time::sleep(
                    std::time::Duration::from_millis(delay_ms),
                ) => {
                    let _ = sleep_flag.drain_sleep_until_ms.compare_exchange(
                        target_ms,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    probe_clock_jump(&sleep_flag.drain_sleep_until_ms);
                }
            }
            if let Some(harness) = weak.upgrade() {
                harness.kick_autonomous_drain();
            }
        });
    }

    fn next_autonomous_wakeup_delay_ms(&self) -> Option<u64> {
        if !self.can_run_turns() {
            return None;
        }
        let Ok(Some(_receipt_store)) =
            flowy_agent_store::RuntimeStore::shared_receipt_store(
                &self.state.root,
                false,
            )
        else {
            return None;
        };
        let full = self.in_flight_work_count() >= self.max_concurrent_works();
        let engine = lock(&self.engine).clone();
        let active_claim_ids: std::collections::HashSet<String> =
            lock(&self.state.active_claims).keys().cloned().collect();
        let has_workspace_locks = !self.state.workspace_locks.is_empty();
        let now = now_ms();
        let queue_for_wakeup = AcceptanceQueue::new(self.state.root.clone());
        let store_for_wakeup = self.state.artifact_store.get();
        let receipts = queue_for_wakeup.active().ok()?;
        let verification_blocked: std::collections::HashSet<String> = receipts
            .iter()
            .filter_map(unsettled_effect_owner)
            .map(str::to_owned)
            .collect();
        let mut any_reaping_target = false;
        let next_ready = receipts
            .into_iter()
            .filter(|r| {
                if r.dead
                    || r.cancelled
                    || r.quarantined
                    || r.completed_at_ms.is_some()
                    || active_claim_ids.contains(&r.id)
                    || !self.receipt_ready_for_assignment(r)
                {
                    return false;
                }
                let explicit_target = r
                    .target_session_id
                    .as_deref()
                    .or(r.session_hint.as_deref());
                let resolved_primary = explicit_target
                    .is_none()
                    .then(|| self.resolve_unbound_router_readiness_target(r))
                    .flatten();
                let target = explicit_target.or(resolved_primary.as_deref());
                if full && !self.is_main_receipt(r, target) {
                    return false;
                }
                if target.is_none() && !self.can_send_new_session_route() {
                    return false;
                }
                if let Some(sid) = target {
                    if !self.is_session_route_allowed(sid)
                        || (r.strict_target
                            && verification_blocked.contains(sid))
                        || self.is_blocking_waiting_for_user(sid)
                    {
                        return false;
                    }
                    let live_busy = lock(&self.state.live)
                        .get(sid)
                        .is_some_and(|session| session.status.is_busy());
                    if live_busy {
                        // That session's own turn will kick drain upon exit.
                        return false;
                    }
                    if engine.as_ref().is_some_and(|eng| eng.is_active(sid)) {
                        any_reaping_target = true;
                        return true;
                    }
                }
                if has_workspace_locks && self.is_receipt_workspace_locked(r) {
                    // Directory write lock is held by a running turn; its drop
                    // calls `kick_autonomous_drain` immediately.
                    return false;
                }
                if let Some(eng) = &engine
                    && let Some(dep) =
                        crate::handle::work::effective_receipt_dependency(
                            eng, r,
                        )
                    && matches!(
                        crate::handle::work::evaluate_predecessor(
                            eng,
                            &self.state,
                            &queue_for_wakeup,
                            store_for_wakeup,
                            &dep,
                            None,
                        ),
                        crate::handle::work::PredecessorReadiness::Waiting
                    )
                {
                    let pred_live_busy = lock(&self.state.live)
                        .get(&dep.depends_on_work_id)
                        .is_some_and(|s| s.status.is_busy());
                    if pred_live_busy {
                        // Predecessor's completion kicks autonomous drain.
                        return false;
                    }
                    any_reaping_target = true;
                    return true;
                }
                true
            })
            .map(|r| {
                let avail = r.available_at_ms.unwrap_or(0);
                let lease_exp = r.lease.as_ref().map_or(0, |l| l.expires_at_ms);
                let ready_at = avail.max(lease_exp);
                if ready_at <= now
                    && let Some(engine) = &engine
                    && let Some(sid) = r.target_session_id.as_deref()
                    && let Some(submission) = r.submission_id.as_deref()
                    && engine
                        .with_session(sid, |record| {
                            submission_committed_in_session(record, submission)
                        })
                        .unwrap_or(false)
                {
                    return now.saturating_add(1_000);
                }
                ready_at
            })
            .min()?;
        if any_reaping_target || next_ready <= now {
            Some(30)
        } else {
            Some(next_ready.saturating_sub(now).clamp(20, 30_000))
        }
    }

    pub(in crate::handle) fn fail_dependency_receipt_at_claim(
        self: &Arc<Self>,
        queue: &AcceptanceQueue,
        engine: &Engine,
        claimed: &AcceptedMessage,
        attempt_id: &str,
        reason: &str,
    ) {
        let now = now_ms();
        let note = flowy_agent_core::RetryBlockNote {
            failure_class: flowy_agent_core::FailureClass::Deterministic,
            needs_verification: false,
            error: reason.to_owned(),
        };
        let buried = queue
            .give_up_with_note(&claimed.id, attempt_id, note, now)
            .unwrap_or(false);
        if buried {
            self.state.work_pool.settle_task_status(
                &claimed.id,
                flowy_agent_store::WorkQueueStatus::Failed,
            );
            self.state.push_update(AgentUpdate::Receipt {
                id: claimed.id.clone(),
                state: ReceiptState::Dead,
            });
        }
        let target_session = claimed
            .target_session_id
            .as_deref()
            .or(claimed.session_hint.as_deref());
        let Some(sid) = target_session else {
            return;
        };
        let root_id = claimed
            .router_session_id
            .clone()
            .or_else(|| engine.session(sid).and_then(|s| s.root_session_id));
        if let Some(live) = lock(&self.state.live).get_mut(sid) {
            live.status = TurnStatus::Error {
                message: "chat.status_error".into(),
            };
            live.turn_started_at = None;
            live.updated_at = now;
            let status_line = crate::projection::ChatLine::Status {
                text: "chat.status_error".into(),
            };
            if live.projection.lines.last() != Some(&status_line) {
                live.projection.lines.push(status_line);
            }
        }
        self.state
            .push_update(AgentUpdate::Session { id: sid.to_owned() });
        if let Some(root_id) = root_id
            && root_id != sid
            && engine
                .with_session(&root_id, |router| {
                    crate::handle::work_events::origin_resolves_to_visible_user_turn(
                        router,
                        claimed.origin_message_id.as_deref(),
                    )
                })
                .unwrap_or(false)
        {
            crate::handle::work_events::push_worker_work_event(
                &self.state,
                &root_id,
                crate::handle::work_events::WorkEvent {
                    worker_id: sid.to_owned(),
                    submission_id: None,
                    contract_revision: engine.current_task_version(sid),
                    origin_message_id: claimed.origin_message_id.clone(),
                    result_key: None,
                    kind: crate::handle::work_events::WorkEventKind::Failed,
                    observed_at_ms: now,
                },
                Some(engine),
            );
            crate::handle::work_events::schedule_router_inbox_flush(self, &root_id);
        }
    }
}

pub(in crate::handle) fn push_reconciled_receipt_updates(
    state: &HostState,
    events: Vec<(String, ReceiptState)>,
) {
    for (id, receipt_state) in events {
        if receipt_state == ReceiptState::Quarantined {
            let mut seen = lock(&state.notified_quarantined);
            if !seen.insert(id.clone()) {
                continue;
            }
        }
        state.push_update(AgentUpdate::Receipt {
            id,
            state: receipt_state,
        });
    }
}

/// Reconcile any previously bound receipt whose engine turn already committed
/// on disk before the process could append `Completed` to the journal, and
/// surface quarantined receipts detected during journal replay.
pub(in crate::handle) fn reconcile_committed_acceptances(
    state: &HostState,
    engine: &Engine,
    live_attempts: &[(String, String)],
    awaiting_result: &mut std::collections::BTreeSet<String>,
) -> Vec<(String, ReceiptState)> {
    let mut reconciled = Vec::new();
    let Ok(Some(_receipt_store)) =
        flowy_agent_store::RuntimeStore::shared_receipt_store(
            &state.root,
            false,
        )
    else {
        return reconciled;
    };
    let queue = AcceptanceQueue::new(state.root.clone());
    let Ok(receipts) = queue.reconciliation_receipts() else {
        return reconciled;
    };
    let now = now_ms();
    let mut durable_history = std::cell::OnceCell::new();
    let pool_status_for_record = |record: &flowy_agent_core::SessionRecord,
                                  sub: &str| {
        use flowy_agent_core::SubmissionOutcome;
        let failed_outcome = match record.submission_outcomes.get(sub) {
            Some(SubmissionOutcome::Partial { .. }) => {
                !crate::handle::submit::committed_partial_worker(record, sub)
            }
            Some(
                SubmissionOutcome::Failed { .. } | SubmissionOutcome::Aborted,
            ) => true,
            _ => false,
        };
        if failed_outcome {
            flowy_agent_store::WorkQueueStatus::Failed
        } else {
            flowy_agent_store::WorkQueueStatus::Completed
        }
    };
    let pool_status_for_completed = |receipt: &AcceptedMessage| {
        receipt
            .target_session_id
            .as_deref()
            .and_then(|sid| engine.session(sid))
            .zip(receipt.submission_id.as_deref())
            .map_or(
                flowy_agent_store::WorkQueueStatus::Completed,
                |(rec, sub)| pool_status_for_record(&rec, sub),
            )
    };
    let assignment_pool_status = |record: &flowy_agent_core::SessionRecord,
                                  sub: &str| {
        use flowy_agent_core::SubmissionOutcome;
        match record.submission_outcomes.get(sub) {
            Some(SubmissionOutcome::Aborted) => {
                flowy_agent_store::WorkQueueStatus::Cancelled
            }
            Some(SubmissionOutcome::Failed { .. }) => {
                flowy_agent_store::WorkQueueStatus::Failed
            }
            _ => flowy_agent_store::WorkQueueStatus::Completed,
        }
    };
    let active_work_intake =
        |receipt_id: &str| -> Option<flowy_agent_store::IntakeRecord> {
            let rid = flowy_agent_store::ReceiptId::new(receipt_id).ok()?;
            state
                .work_pool
                .existing_runtime_store()
                .ok()
                .flatten()
                .and_then(|store| store.get_intake(&rid).ok().flatten())
                .filter(|row| {
                    row.kind == flowy_agent_store::IntakeKind::Work
                        && !row.is_legacy_work_scope()
                        && matches!(
                            row.status,
                            flowy_agent_store::IntakeStatus::Claimed
                                | flowy_agent_store::IntakeStatus::Running
                        )
                })
        };
    let verified_ordinary_work_status =
        |durable_history: &std::cell::OnceCell<
            std::io::Result<flowy_agent_core::SessionIndex>,
        >,
         receipt: &AcceptedMessage,
         intake: &flowy_agent_store::IntakeRecord,
         attempt_id: &str,
         session_id: &str,
         submission_id: &str|
         -> Option<flowy_agent_store::WorkQueueStatus> {
            if receipt.needs_verification
                || receipt.pending_effects.iter().any(
                    flowy_agent_core::PendingExternalEffect::outcome_unobserved,
                )
                || state.work_pool.is_boot_recovery_deferred()
                || state.work_pool.active_slot_task_ids().contains(&receipt.id)
                || live_attempts
                    .iter()
                    .any(|(id, att)| id == &receipt.id && att == attempt_id)
                || intake.assignment_id.is_some()
                || intake
                    .attempt_id
                    .as_ref()
                    .map(flowy_agent_store::AttemptId::as_str)
                    != Some(attempt_id)
                || intake
                    .session_id
                    .as_ref()
                    .map(flowy_agent_store::SessionId::as_str)
                    != Some(session_id)
                || intake.submission_id.as_deref() != Some(submission_id)
            {
                return None;
            }
            let record = engine.session(session_id)?;
            let saved = durable_history
                .get_or_init(|| {
                    flowy_agent_core::SessionIndex::load(&state.root)
                })
                .as_ref()
                .ok()?
                .get(session_id)?;
            if record.role != SessionRole::Worker
                || saved.role != SessionRole::Worker
                || saved.root_session_id != record.root_session_id
                || saved.root_session_id.as_deref()
                    != Some(intake.root_session_id.as_str())
                || receipt.router_session_id.as_deref()
                    != Some(intake.root_session_id.as_str())
            {
                return None;
            }
            let expected_scope =
                crate::handle::router::space_state::canonical_context_scope_key(
                    &saved.origin,
                    saved.workspace.as_ref().map(|ws| ws.root.as_path()),
                );
            if expected_scope.as_deref() != Some(intake.scope_key.as_str()) {
                return None;
            }
            let expected_goal_rev =
                u64::from(receipt.expected_task_version.unwrap_or(1).max(1));
            if intake.goal_rev != expected_goal_rev
                || receipt.expected_task_version.is_some_and(|expected| {
                    saved
                        .submission_revisions
                        .get(submission_id)
                        .is_some_and(|&rev| rev != expected)
                })
            {
                return None;
            }
            if let Some(attr) = saved.submission_attributions.get(submission_id)
                && (attr
                    .receipt_id
                    .as_deref()
                    .is_some_and(|id| id != receipt.id)
                    || attr
                        .attempt_id
                        .as_deref()
                        .is_some_and(|id| id != attempt_id)
                    || attr
                        .router_session_id
                        .as_deref()
                        .is_some_and(|id| id != intake.root_session_id))
            {
                return None;
            }
            if !saved.submission_outcomes.contains_key(submission_id)
                || saved.submission_outcomes.get(submission_id)
                    != record.submission_outcomes.get(submission_id)
            {
                return None;
            }
            Some(pool_status_for_record(saved, submission_id))
        };
    for receipt in receipts {
        if receipt.is_assignment()
            && !receipt.assignment_acknowledged
            && receipt.completed_at_ms.is_some()
            && receipt.lease.is_none()
            && !receipt.cancelled
            && !receipt.dead
            && !receipt.quarantined
            && !receipt.needs_verification
            && receipt.pending_effects.is_empty()
            && !state.work_pool.is_boot_recovery_deferred()
            && !state.work_pool.active_slot_task_ids().contains(&receipt.id)
            && let (Some(attempt_id), Some(session_id), Some(submission_id)) = (
                receipt.last_attempt_id.as_deref(),
                receipt.target_session_id.as_deref(),
                receipt.submission_id.as_deref(),
            )
            && !live_attempts
                .iter()
                .any(|(id, att)| id == &receipt.id && att == attempt_id)
            && active_work_intake(&receipt.id).is_some()
            && let Some(record) = engine.session(session_id)
            && let Some(saved) = durable_history
                .get_or_init(|| {
                    flowy_agent_core::SessionIndex::load(&state.root)
                })
                .as_ref()
                .ok()
                .and_then(|disk| disk.get(session_id))
            && saved.root_session_id == record.root_session_id
            && saved.submission_outcomes.contains_key(submission_id)
            && saved.submission_outcomes.get(submission_id)
                == record.submission_outcomes.get(submission_id)
        {
            let target_status = assignment_pool_status(&record, submission_id);
            if state
                .work_pool
                .reconcile_committed_assignment_attempt(
                    &receipt.id,
                    attempt_id,
                    session_id,
                    submission_id,
                    target_status,
                )
                .is_err()
            {
                awaiting_result.insert(receipt.id.clone());
                state.report_storage_error();
                continue;
            }
        }
        if receipt.is_assignment()
            && crate::handle::router_tasks::settlement::settle(
                state, engine, &receipt,
            )
            .is_err()
        {
            awaiting_result.insert(receipt.id.clone());
        }
        if receipt.completed_at_ms.is_some() {
            if !receipt.is_assignment()
                && let Some(intake) = active_work_intake(&receipt.id)
            {
                if receipt.lease.is_none()
                    && !receipt.cancelled
                    && !receipt.dead
                    && !receipt.quarantined
                    && let (
                        Some(attempt_id),
                        Some(session_id),
                        Some(submission_id),
                    ) = (
                        receipt.last_attempt_id.as_deref(),
                        receipt.target_session_id.as_deref(),
                        receipt.submission_id.as_deref(),
                    )
                    && let Some(target_status) = verified_ordinary_work_status(
                        &durable_history,
                        &receipt,
                        &intake,
                        attempt_id,
                        session_id,
                        submission_id,
                    )
                {
                    if state
                        .work_pool
                        .reconcile_committed_work_attempt(
                            &receipt.id,
                            attempt_id,
                            session_id,
                            submission_id,
                            target_status,
                        )
                        .is_err()
                    {
                        awaiting_result.insert(receipt.id.clone());
                        state.report_storage_error();
                    }
                } else {
                    awaiting_result.insert(receipt.id.clone());
                }
                continue;
            }
            state.work_pool.reconcile_non_terminal_task_status(
                &receipt.id,
                pool_status_for_completed(&receipt),
            );
            continue;
        }
        if receipt.cancelled {
            state.work_pool.reconcile_non_terminal_task_status(
                &receipt.id,
                flowy_agent_store::WorkQueueStatus::Cancelled,
            );
            continue;
        }
        if receipt.dead {
            if !receipt.needs_verification
                && active_work_intake(&receipt.id).is_none()
            {
                state.work_pool.reconcile_non_terminal_task_status(
                    &receipt.id,
                    flowy_agent_store::WorkQueueStatus::Failed,
                );
            }
            continue;
        }
        // Respect explicit `Released` retries (`lease.is_none() && !quarantined`),
        // while still reconciling unsettled claims (`lease.is_some()`) and
        // quarantined receipts (`receipt.quarantined`) whose turn already
        // durably committed on disk.
        if receipt.lease.is_none() && !receipt.quarantined {
            continue;
        }
        let committed_on_disk = (|| {
            let attempt_id = receipt.last_attempt_id.as_deref()?;
            if live_attempts
                .iter()
                .any(|(id, att)| id == &receipt.id && att == attempt_id)
                || state.work_pool.active_slot_task_ids().contains(&receipt.id)
            {
                return None;
            }
            let session_id = receipt.target_session_id.as_deref()?;
            let submission_id = receipt.submission_id.as_deref()?;
            let record = engine.session(session_id)?;
            if receipt.is_assignment() {
                if receipt.needs_verification
                    || !receipt.pending_effects.is_empty()
                    || state.work_pool.is_boot_recovery_deferred()
                {
                    return None;
                }
                let disk = durable_history.get_or_init(|| {
                    flowy_agent_core::SessionIndex::load(&state.root)
                });
                let saved = disk.as_ref().ok()?.get(session_id)?;
                if saved.root_session_id != record.root_session_id
                    || !saved.submission_outcomes.contains_key(submission_id)
                    || saved.submission_outcomes.get(submission_id)
                        != record.submission_outcomes.get(submission_id)
                {
                    return None;
                }
            }
            (submission_committed_in_session(&record, submission_id)
                || (receipt.is_assignment()
                    && matches!(
                        record.submission_outcomes.get(submission_id),
                        Some(
                            flowy_agent_core::SubmissionOutcome::Failed { .. }
                                | flowy_agent_core::SubmissionOutcome::Aborted
                        )
                    )))
            .then_some((
                attempt_id,
                session_id,
                submission_id,
                record,
            ))
        })();
        if let Some((attempt_id, session_id, submission_id, record)) =
            committed_on_disk
        {
            if record.role == SessionRole::Worker
                && let Some(router_id) = record.root_session_id.as_deref()
            {
                let failed = receipt.is_assignment()
                    && matches!(
                        record.submission_outcomes.get(submission_id),
                        Some(
                            flowy_agent_core::SubmissionOutcome::Failed { .. }
                                | flowy_agent_core::SubmissionOutcome::Aborted
                        )
                    );
                let commit_outcome = crate::handle::work_events::commit_result(
                    engine,
                    state,
                    crate::handle::work_events::CommitResultInput {
                        router_id,
                        worker_id: session_id,
                        receipt_id: Some(&receipt.id),
                        attempt_id: Some(attempt_id),
                        submission_id: Some(submission_id),
                        is_error: failed,
                        error_body: None,
                    },
                    receipt.is_assignment(),
                );
                // `commit_result` may persist updated session outcomes to disk
                // (including partial writes before an error); invalidate any
                // cached snapshot before checking disk or later receipts.
                let _ = durable_history.take();
                let saved = commit_outcome.and_then(|result| {
                    // A mismatched callback cannot publish an answer. Before
                    // retiring a duplicate lease without a write, prove the
                    // Worker turn itself survived on disk. Read once per pass.
                    if result.is_none() {
                        let disk = durable_history.get_or_init(|| {
                            flowy_agent_core::SessionIndex::load(&state.root)
                        });
                        if !disk.as_ref().is_ok_and(|index| {
                            index.get(session_id).is_some_and(|worker| {
                                worker.root_session_id.as_deref() == Some(router_id)
                                    && (failed || submission_committed_in_session(worker, submission_id))
                            })
                        }) {
                            return Err(std::io::Error::other(
                                "cannot confirm persisted Worker submission",
                            ));
                        }
                    }
                    if let Some(result) = result
                        && engine
                            .with_session(router_id, |router_rec| {
                                crate::handle::work_events::is_result_deliverable_to_chat(
                                    router_rec,
                                    &result.record,
                                )
                            })
                            .unwrap_or(false)
                    {
                        engine.mark_question_results_delivered(
                            router_id,
                            &[result.record.result_key],
                            false,
                            None,
                        )?;
                        state.stream_changed(router_id);
                    }
                    Ok(())
                });
                if saved.is_err() {
                    awaiting_result.insert(receipt.id);
                    state.report_storage_error();
                    continue;
                }
            }
            let mut reconciled_active_intake = false;
            if receipt.is_assignment() {
                let target_status =
                    assignment_pool_status(&record, submission_id);
                if state
                    .work_pool
                    .reconcile_committed_assignment_attempt(
                        &receipt.id,
                        attempt_id,
                        session_id,
                        submission_id,
                        target_status,
                    )
                    .is_err()
                {
                    awaiting_result.insert(receipt.id);
                    state.report_storage_error();
                    continue;
                }
            } else if let Some(intake) = active_work_intake(&receipt.id) {
                let Some(target_status) = verified_ordinary_work_status(
                    &durable_history,
                    &receipt,
                    &intake,
                    attempt_id,
                    session_id,
                    submission_id,
                ) else {
                    awaiting_result.insert(receipt.id);
                    continue;
                };
                if state
                    .work_pool
                    .reconcile_committed_work_attempt(
                        &receipt.id,
                        attempt_id,
                        session_id,
                        submission_id,
                        target_status,
                    )
                    .is_err()
                {
                    awaiting_result.insert(receipt.id);
                    state.report_storage_error();
                    continue;
                }
                reconciled_active_intake = true;
            }
            match queue.complete_reconciled(&receipt.id, attempt_id, now) {
                Ok(true) => {
                    if receipt.is_assignment()
                        && let Ok(Some(done)) = queue.get(&receipt.id)
                        && crate::handle::router_tasks::settlement::settle(
                            state, engine, &done,
                        )
                        .is_err()
                    {
                        awaiting_result.insert(receipt.id.clone());
                    }
                    if !receipt.is_assignment() && !reconciled_active_intake {
                        state.work_pool.reconcile_non_terminal_task_status(
                            &receipt.id,
                            pool_status_for_completed(&receipt),
                        );
                    }
                    reconciled
                        .push((receipt.id.clone(), ReceiptState::Completed));
                    tracing::info!(
                        target: "flowy.acceptance",
                        event = "reconciled_completed",
                        receipt_id = %receipt.id,
                        attempt_id,
                        session_id,
                        submission_id,
                        "reconciled committed engine turn to prevent duplicate rerun"
                    );
                    continue;
                }
                Ok(false) => {}
                Err(_) => {
                    awaiting_result.insert(receipt.id);
                    state.report_storage_error();
                    continue;
                }
            }
        }
        if receipt.lease.is_some()
            && !state.work_pool.is_boot_recovery_deferred()
            && !receipt.last_attempt_id.as_deref().is_some_and(|att| {
                live_attempts
                    .iter()
                    .any(|(id, live_att)| id == &receipt.id && live_att == att)
            })
        {
            state.work_pool.settle_task_status(
                &receipt.id,
                flowy_agent_store::WorkQueueStatus::Queued,
            );
        }
        if receipt.quarantined {
            reconciled.push((receipt.id, ReceiptState::Quarantined));
        }
    }
    reconciled
}
