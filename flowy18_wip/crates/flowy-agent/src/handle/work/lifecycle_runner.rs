//! Runtime task/worker cancellation, session reaping, and receipt cancellation.

use super::ReapTarget;
use super::revision_reconcile::latest_session_submission_id;
use crate::handle::router::{StopWorkResult, verify_child_ownership};
use crate::handle::{
    AcceptanceQueue, AgentRuntime, AgentUpdate, CancelOutcome, ChatLine,
    ReceiptState, SubmissionOutcome, TaskTarget, TurnState, TurnStatus,
    clear_live_heartbeat, lock, log_storage_io_error, now_ms, persist_index,
};

impl AgentRuntime {
    pub(in crate::handle) fn cancel_task(
        &self,
        target: TaskTarget,
    ) -> Result<CancelOutcome, &'static str> {
        let workers = match &target {
            TaskTarget::Session(id) => {
                self.state.work_pool.revoke_slots(None, Some(id), None)
            }
            TaskTarget::Receipt(id) => {
                self.state.work_pool.revoke_slots(None, None, Some(id))
            }
        };
        self.revoke_worker_writes(&workers);
        self.state.work_pool.ensure_execution_authority()?;
        let (target_kind, target_id) = match &target {
            TaskTarget::Session(id) => ("session", id.clone()),
            TaskTarget::Receipt(id) => ("receipt", id.clone()),
        };
        let (outcome, reap_wait) = {
            let _dispatch = lock(&self.state.dispatch);
            match target {
                TaskTarget::Session(session_id) => {
                    let stopped_registration = lock(&self.engine)
                        .as_ref()
                        .map(|engine| {
                            engine.stop_pending_correction(&session_id)
                        })
                        .transpose()
                        .map_err(|_| "notice.session_storage_failed")?
                        .unwrap_or(false);
                    let (outcome, wait) =
                        self.cancel_session_locked(&session_id)?;
                    if stopped_registration
                        && outcome == CancelOutcome::AlreadySettled
                    {
                        (CancelOutcome::Cancelled, wait)
                    } else {
                        (outcome, wait)
                    }
                }
                TaskTarget::Receipt(receipt_id) => {
                    self.cancel_receipt_locked(&receipt_id)?
                }
            }
        };
        tracing::info!(
            target: "flowy.timeline",
            event = "cancelled",
            target_kind,
            target_id = %target_id,
            outcome = ?outcome,
            "task cancellation processed"
        );
        self.await_fast_cancel_settle(reap_wait);
        Ok(outcome)
    }

    pub(in crate::handle) fn cancel_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
    ) -> Result<StopWorkResult, &'static str> {
        let workers = self.state.work_pool.revoke_slots(
            Some(root_session_id),
            Some(worker_id),
            None,
        );
        self.revoke_worker_writes(&workers);
        self.state.work_pool.ensure_execution_authority()?;
        let (result, reap_wait) = {
            let _dispatch = lock(&self.state.dispatch);
            let engine =
                lock(&self.engine).clone().ok_or("notice.agent_failed")?;
            let worker =
                verify_child_ownership(&engine, root_session_id, worker_id)?;
            let stopped_registration = engine
                .stop_pending_correction(worker_id)
                .map_err(|_| "notice.session_storage_failed")?;
            if !stopped_registration
                && !engine.is_active(worker_id)
                && lock(&self.state.live)
                    .get(worker_id)
                    .is_some_and(|s| s.status.is_busy())
                && self.state.is_deferred_completed(worker_id)
            {
                let committed_artifact_ids: Vec<String> = engine
                    .session(worker_id)
                    .unwrap_or(worker)
                    .delivery_commits
                    .into_iter()
                    .filter(|c| c.completed_successfully)
                    .flat_map(|c| c.artifact_ids)
                    .collect();
                return Ok(StopWorkResult {
                    work_id: worker_id.to_owned(),
                    outcome: "already_settled".to_owned(),
                    status: TurnStatus::Completed.key().to_owned(),
                    cancelled_receipt_ids: Vec::new(),
                    committed_artifact_ids,
                });
            }
            let mut cancelled_receipt_ids = self
                .state
                .try_cancel_receipts_for_sessions(std::iter::once(worker_id))?;
            let (session_outcome, reap_wait) =
                self.cancel_session_locked(worker_id)?;
            for id in &cancelled_receipt_ids {
                if id.starts_with("assignment-accepted-") {
                    let receipt = AcceptanceQueue::new(self.state.root.clone())
                        .get(id)
                        .map_err(|_| "notice.session_storage_failed")?
                        .ok_or("notice.session_storage_failed")?;
                    crate::handle::router_tasks::settlement::settle(
                        &self.state,
                        &engine,
                        &receipt,
                    )?;
                }
            }
            if session_outcome == CancelOutcome::FinalizingNotCancellable {
                let committed_artifact_ids: Vec<String> = engine
                    .session(worker_id)
                    .unwrap_or(worker)
                    .delivery_commits
                    .into_iter()
                    .filter(|c| c.completed_successfully)
                    .flat_map(|c| c.artifact_ids)
                    .collect();
                return Ok(StopWorkResult {
                    work_id: worker_id.to_owned(),
                    outcome: "finalizing_not_cancellable".to_owned(),
                    status: TurnStatus::SavingFiles.key().to_owned(),
                    cancelled_receipt_ids,
                    committed_artifact_ids,
                });
            }
            let cleared_waiting_or_backoff = if (session_outcome
                == CancelOutcome::AlreadySettled
                || (session_outcome == CancelOutcome::Cancelled
                    && reap_wait.is_none()))
                && (stopped_registration
                    || !cancelled_receipt_ids.is_empty()
                    || !worker.pending_cards.is_empty()
                    || worker.status == TurnState::WaitingForUser
                    || lock(&self.state.live).get(worker_id).is_some_and(|s| {
                        s.status == TurnStatus::WaitingForUser
                    })) {
                let fresh_worker = engine.session(worker_id).unwrap_or(worker);
                let _ =
                    engine.clear_pending_cards(worker_id, TurnState::Stopped);
                if let Some(sub) = latest_session_submission_id(&fresh_worker)
                    && matches!(
                        fresh_worker.submission_outcomes.get(&sub),
                        None | Some(SubmissionOutcome::Failed { .. })
                    )
                {
                    let _ = engine.set_submission_outcome(
                        worker_id,
                        &sub,
                        SubmissionOutcome::Aborted,
                    );
                }
                if let Some(live) = lock(&self.state.live).get_mut(worker_id) {
                    live.status = TurnStatus::Stopped;
                    live.turn_started_at = None;
                    clear_live_heartbeat(live);
                    live.updated_at = now_ms();
                }
                let _ = persist_index(&self.state);
                true
            } else {
                false
            };
            cancelled_receipt_ids.sort();
            cancelled_receipt_ids.dedup();
            let live_status = lock(&self.state.live)
                .get(worker_id)
                .map_or(TurnStatus::Stopped, |s| s.status.clone());
            let outcome = if session_outcome == CancelOutcome::Cancelled {
                if matches!(live_status, TurnStatus::Stopping) {
                    "stopping"
                } else {
                    "cancelled"
                }
            } else if !cancelled_receipt_ids.is_empty()
                || cleared_waiting_or_backoff
            {
                "cancelled"
            } else {
                "already_settled"
            };
            self.state.push_update(AgentUpdate::Session {
                id: worker_id.to_owned(),
            });
            if matches!(outcome, "cancelled" | "stopping") {
                let _ = engine.update_open_goals(root_session_id, |record| {
                    let mut changed = false;
                    for goal in &mut record.open_goals {
                        if goal.phase == flowy_agent_core::GoalPhase::Active
                            && goal.steps.iter().any(|step| {
                                step.work_id == worker_id
                                    && (step.failure_sig.is_none()
                                        || step
                                            .receipt_id
                                            .as_ref()
                                            .is_some_and(|id| {
                                                cancelled_receipt_ids
                                                    .contains(id)
                                            }))
                            })
                        {
                            goal.phase = flowy_agent_core::GoalPhase::Blocked;
                            changed = true;
                        }
                    }
                    changed
                });
            }
            self.state.push_update(AgentUpdate::Session {
                id: root_session_id.to_owned(),
            });
            (
                StopWorkResult {
                    work_id: worker_id.to_owned(),
                    outcome: outcome.to_owned(),
                    status: live_status.key().to_owned(),
                    cancelled_receipt_ids,
                    committed_artifact_ids: Vec::new(),
                },
                reap_wait,
            )
        };
        self.await_fast_cancel_settle(reap_wait);
        let mut final_result = result;
        let latest_status = lock(&self.state.live)
            .get(worker_id)
            .map(|s| s.status.clone());
        if let Some(status) = latest_status {
            status.key().clone_into(&mut final_result.status);
            if final_result.outcome == "stopping"
                && !matches!(status, TurnStatus::Stopping)
            {
                "cancelled".clone_into(&mut final_result.outcome);
            }
        }
        tracing::info!(
            target: "flowy.timeline",
            event = "cancelled",
            work_id = %final_result.work_id,
            root_session_id = %root_session_id,
            outcome = %final_result.outcome,
            status = %final_result.status,
            cancelled_receipt_count = final_result.cancelled_receipt_ids.len(),
            "worker cancellation settled"
        );
        Ok(final_result)
    }

    /// Fast stream aborts unwind within a few milliseconds; wait briefly
    /// OUTSIDE `_dispatch` so other sessions are never blocked while genuinely
    /// slow-reaping child tools remain honestly observable in `Stopping`.
    pub(super) fn await_fast_cancel_settle(&self, target: Option<ReapTarget>) {
        let Some((eng, id)) = target else {
            return;
        };
        if eng.wait_until_idle(&id, std::time::Duration::from_millis(50)) {
            let parked_waiting = eng
                .session(&id)
                .is_some_and(|rec| rec.status == TurnState::WaitingForUser);
            let transitioned = {
                let mut live = lock(&self.state.live);
                if let Some(session) = live.get_mut(&id)
                    && matches!(session.status, TurnStatus::Stopping)
                {
                    session.status = if parked_waiting {
                        TurnStatus::WaitingForUser
                    } else {
                        TurnStatus::Stopped
                    };
                    session.turn_started_at = None;
                    clear_live_heartbeat(session);
                    session.updated_at = now_ms();
                    if !parked_waiting {
                        let already_stopped = matches!(
                            session.projection.lines.last(),
                            Some(ChatLine::Status { text })
                                if text == TurnStatus::Stopped.key()
                        );
                        if !already_stopped {
                            session.projection.lines.push(ChatLine::Status {
                                text: TurnStatus::Stopped.key().into(),
                            });
                        }
                    }
                    true
                } else {
                    false
                }
            };
            if transitioned {
                if persist_index(&self.state).is_err() {
                    self.state.report_storage_error();
                }
                self.state.push_update(AgentUpdate::Session { id });
                self.state.push_update(AgentUpdate::Sessions);
            }
        }
    }

    pub(super) fn revoke_worker_writes(&self, workers: &[String]) {
        let fences = {
            let fences = lock(&self.state.write_fences);
            workers
                .iter()
                .filter_map(|id| fences.get(id).map(|(_, fence)| fence.clone()))
                .collect::<Vec<_>>()
        };
        for fence in fences {
            fence.revoke();
        }
    }

    pub(super) fn cancel_session_locked(
        &self,
        id: &str,
    ) -> Result<(CancelOutcome, Option<ReapTarget>), &'static str> {
        self.state.work_pool.revoke_slots(None, Some(id), None);
        if let Some((_, fence)) = lock(&self.state.write_fences).get(id) {
            fence.revoke();
        }
        let engine = lock(&self.engine).clone();
        let (live_busy, live_stopping) =
            lock(&self.state.live)
                .get(id)
                .map_or((false, false), |session| {
                    (
                        session.status.is_busy(),
                        matches!(session.status, TurnStatus::Stopping),
                    )
                });
        let engine_cancelling =
            engine.as_ref().is_some_and(|eng| eng.is_cancelling(id));
        if live_stopping || engine_cancelling {
            return Ok((CancelOutcome::AlreadySettled, None));
        }
        let engine_busy = engine.as_ref().is_some_and(|eng| {
            eng.session(id).is_some_and(|rec| rec.status.is_busy())
                || eng.is_active(id)
        });
        if !live_busy && !engine_busy {
            return Ok((CancelOutcome::AlreadySettled, None));
        }
        if !engine_busy && self.state.is_deferred_completed(id) {
            return Ok((CancelOutcome::AlreadySettled, None));
        }
        let mut storage_err: Option<&'static str> = None;
        if let Some(eng) = &engine {
            match eng.request_cancel(id) {
                Ok(false) => {
                    return Ok((CancelOutcome::FinalizingNotCancellable, None));
                }
                Ok(true) => {}
                Err(error) => {
                    log_storage_io_error(
                        "cancel agent turn",
                        &flowy_agent_core::SessionIndex::path(&self.state.root),
                        &error,
                    );
                    self.state.report_storage_error();
                    storage_err = Some("notice.session_storage_failed");
                }
            }
        }
        let still_reaping =
            engine.as_ref().is_some_and(|eng| eng.is_active(id));
        let mut transitioned_to_stopped = false;
        {
            let mut live = lock(&self.state.live);
            if let Some(session) = live.get_mut(id) {
                session.title_signal.cancel();
                session.projection.flush();
                if session.status.is_busy() {
                    if still_reaping {
                        session.status = TurnStatus::Stopping;
                        let hb = session
                            .heartbeat
                            .get_or_insert_with(Default::default);
                        "stopping".clone_into(&mut hb.current_action);
                        hb.next_check_hint = Some(
                            "reaping active tools and writing stop handoff"
                                .to_owned(),
                        );
                        hb.awaiting_evidence = true;
                    } else {
                        session.status = TurnStatus::Stopped;
                        session.projection.lines.push(ChatLine::Status {
                            text: session.status.key().into(),
                        });
                        session.turn_started_at = None;
                        clear_live_heartbeat(session);
                        transitioned_to_stopped = true;
                    }
                }
                session.updated_at = now_ms();
            }
        }
        if !still_reaping {
            self.state.clear_deferred_error_slot(id);
            if transitioned_to_stopped && let Some(eng) = &engine {
                let latest_sub = eng
                    .session(id)
                    .filter(|rec| matches!(rec.status, TurnState::Error { .. }))
                    .and_then(|rec| latest_session_submission_id(&rec));
                if let Err(error) =
                    eng.settle_deferred_error_cancel(id, latest_sub.as_deref())
                {
                    log_storage_io_error(
                        "persist cancelled deferred error status",
                        &flowy_agent_core::SessionIndex::path(&self.state.root),
                        &error,
                    );
                    self.state.report_storage_error();
                    storage_err = Some("notice.session_storage_failed");
                }
            }
            if engine.as_ref().is_some_and(|eng| {
                eng.session(id)
                    .is_some_and(|rec| rec.status == TurnState::WaitingForUser)
            }) && let Some(session) = lock(&self.state.live).get_mut(id)
            {
                session.status = TurnStatus::WaitingForUser;
                session.turn_started_at = None;
                clear_live_heartbeat(session);
                if matches!(
                    session.projection.lines.last(),
                    Some(ChatLine::Status { text })
                        if text == TurnStatus::Stopped.key()
                ) {
                    session.projection.lines.pop();
                    session.projection.mark_structural_mutation();
                }
                session.updated_at = now_ms();
            }
        }
        let matching_claims =
            crate::handle::take_session_claims(&self.state.active_claims, id);
        for claim in matching_claims {
            claim.heartbeat_cancel.cancel();
            let queue = AcceptanceQueue::new(self.state.root.clone());
            if self
                .state
                .work_pool
                .cancel_tasks([claim.receipt_id.as_str()])
                .is_err()
            {
                self.state.report_storage_error();
                storage_err = Some("notice.session_storage_failed");
                continue;
            }
            if queue
                .cancel(&claim.receipt_id, now_ms())
                .map_err(|_| "notice.session_storage_failed")?
            {
                self.state.push_update(AgentUpdate::Receipt {
                    id: claim.receipt_id,
                    state: ReceiptState::Cancelled,
                });
            }
        }
        if persist_index(&self.state).is_err() {
            self.state.report_storage_error();
        }
        self.state
            .push_update(AgentUpdate::Session { id: id.to_owned() });
        self.state.push_update(AgentUpdate::Sessions);
        if let Some(err) = storage_err {
            return Err(err);
        }
        let reap_wait = if still_reaping {
            engine.map(|eng| (eng, id.to_owned()))
        } else {
            None
        };
        Ok((CancelOutcome::Cancelled, reap_wait))
    }

    fn cancel_receipt_locked(
        &self,
        receipt_id: &str,
    ) -> Result<(CancelOutcome, Option<ReapTarget>), &'static str> {
        let active_session = lock(&self.state.active_claims)
            .get(receipt_id)
            .map(|claim| claim.session_id.clone());
        if let Some(session_id) = active_session {
            return self.cancel_session_locked(&session_id);
        }
        let queue = AcceptanceQueue::new(self.state.root.clone());
        match queue.cancel(receipt_id, now_ms()) {
            Ok(true) => {
                self.state
                    .work_pool
                    .cancel_tasks([receipt_id])
                    .map_err(|_| "notice.session_storage_failed")?;
                if receipt_id.starts_with("assignment-accepted-")
                    && let Some(receipt) = queue
                        .get(receipt_id)
                        .map_err(|_| "notice.session_storage_failed")?
                {
                    let engine = lock(&self.engine)
                        .clone()
                        .ok_or("notice.session_storage_failed")?;
                    crate::handle::router_tasks::settlement::settle(
                        &self.state,
                        &engine,
                        &receipt,
                    )?;
                }
                self.state.push_update(AgentUpdate::Receipt {
                    id: receipt_id.to_owned(),
                    state: ReceiptState::Cancelled,
                });
                // If `finish_accepted_if_owned` already released `active_claims`
                // into `Retrying` while `DeferredTerminalGuard` is still holding
                // the session in `Running` with a staged `Error`/`Stopped`, settle
                // the session only when this receipt explicitly owns that failed
                // turn (bound `target_session_id` + matching dispatch receipt or
                // submission id, with no other active claim or running engine).
                if let Some(receipt) = queue
                    .get(receipt_id)
                    .ok()
                    .flatten()
                    .filter(|receipt| receipt.attempts > 0)
                    && let Some(session_id) = receipt.target_session_id
                {
                    let has_other_claim = lock(&self.state.active_claims)
                        .values()
                        .any(|claim| claim.session_id == session_id);
                    let engine = lock(&self.engine).clone();
                    let engine_active = engine
                        .as_ref()
                        .is_some_and(|eng| eng.is_active(&session_id));
                    let in_deferred_error_window =
                        self.state.is_in_deferred_error_window(&session_id);
                    if !has_other_claim
                        && !engine_active
                        && in_deferred_error_window
                    {
                        let active_dispatch_matches = lock(&self.state.live)
                            .get(&session_id)
                            .is_some_and(|live| {
                                live.active_dispatch_receipt_id.as_deref()
                                    == Some(receipt_id)
                            });
                        let latest_sub = engine
                            .as_ref()
                            .and_then(|eng| eng.session(&session_id))
                            .and_then(|rec| latest_session_submission_id(&rec));
                        let submission_conflicts = receipt
                            .submission_id
                            .as_deref()
                            .zip(latest_sub.as_deref())
                            .is_some_and(|(rcpt_sub, cur_sub)| {
                                rcpt_sub != cur_sub
                            });
                        let submission_matches = receipt
                            .submission_id
                            .as_deref()
                            .is_some_and(|rcpt_sub| {
                                latest_sub.as_deref() == Some(rcpt_sub)
                            });
                        if !submission_conflicts
                            && (active_dispatch_matches || submission_matches)
                        {
                            let (_outcome, reap_wait) =
                                self.cancel_session_locked(&session_id)?;
                            return Ok((CancelOutcome::Cancelled, reap_wait));
                        }
                    }
                }
                Ok((CancelOutcome::Cancelled, None))
            }
            Ok(false) => Ok((CancelOutcome::AlreadySettled, None)),
            Err(_) => {
                self.state.report_storage_error();
                Err("notice.session_storage_failed")
            }
        }
    }
}
