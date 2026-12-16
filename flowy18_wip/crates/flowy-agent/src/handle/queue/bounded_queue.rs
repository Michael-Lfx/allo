//! Durable acceptance queue claim selection, readiness gating, binding, and lease heartbeat.

use flowy_agent_core::{SessionOrigin, SessionRole, SubmissionAttribution};

use super::autonomous_drain::{
    push_reconciled_receipt_updates, reconcile_committed_acceptances,
};
use super::effect_settlement::{
    settle_and_notify_failed_attempt,
    settle_and_notify_failed_attempt_with_error, unsettled_effect_owner,
};
use super::retry_backoff::probe_clock_jump;
use crate::handle::{
    AcceptanceQueue, AcceptedClaim, AcceptedMessage, AcceptedRun, AgentRuntime,
    AgentUpdate, AgentWorkspace, Arc, CancelToken, Ordering,
    RECEIPT_SUPERSEDED_ERR, ReceiptState, lock, now_ms,
};

impl AgentRuntime {
    pub(super) fn is_receipt_workspace_locked(
        &self,
        receipt: &AcceptedMessage,
    ) -> bool {
        let Some(sid) = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
        else {
            // Unbound receipts create a new session without acquiring a worker write lock.
            return false;
        };
        // Routers never acquire directory write locks; spawned Workers inherit them.
        if self.session_role(sid) == SessionRole::Router {
            return false;
        }
        let Some(mode) = self.session_access_mode(sid) else {
            return false;
        };
        let Some(cwd) = self.session_workspace_path(sid) else {
            return false;
        };
        let scope = self.workspace_lock_scope_for_session(
            sid,
            &cwd,
            &receipt.expected_write_paths,
        );
        self.state
            .workspace_locks
            .is_locked_for_scope(&cwd, mode, &scope)
    }

    fn strict_target_missing(&self, receipt: &AcceptedMessage) -> bool {
        if !receipt.strict_target {
            return false;
        }
        let Some(sid) = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
        else {
            return true;
        };
        if !lock(&self.state.live).contains_key(sid) {
            return true;
        }
        let engine = lock(&self.engine).clone();
        engine.is_some_and(|eng| eng.session(sid).is_none())
    }

    fn receipt_version_stale(&self, receipt: &AcceptedMessage) -> bool {
        let Some(expected) = receipt.expected_task_version else {
            return false;
        };
        let Some(target) = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
        else {
            return false;
        };
        let Some(engine) = lock(&self.engine).clone() else {
            return false;
        };
        engine
            .current_task_version(target)
            .is_some_and(|cur| expected < cur)
    }

    /// Validate a session's bound workspace by consulting the engine
    /// `SessionRecord` when hydrated, falling back to in-memory `LiveSessionState` state
    /// while the engine is unavailable.
    pub(super) fn validate_session_bound_workspace(
        &self,
        session_id: &str,
    ) -> Result<(), &'static str> {
        let engine = lock(&self.engine).clone();
        if let Some(record) =
            engine.as_ref().and_then(|e| e.session(session_id))
        {
            return self
                .validate_session_workspace_by_record(session_id, &record);
        }
        let workspace = lock(&self.state.live).get(session_id).map(|session| {
            (
                session.bound_workspace_root(),
                matches!(session.origin, SessionOrigin::Project { .. }),
            )
        });
        match workspace {
            Some((Some(root), _)) => {
                crate::handle::validate_bound_workspace_dir(&root).map(|_| ())
            }
            Some((None, true)) => Err("project.folder_unavailable"),
            _ => Ok(()),
        }
    }

    pub(in crate::handle) fn run_accepted_once(
        self: &Arc<Self>,
    ) -> Result<Option<AcceptedRun>, &'static str> {
        let _drain = lock(&self.state.accept_drain);
        probe_clock_jump(&self.state.drain_sleep_until_ms);
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
            || self.in_flight_work_count() >= self.max_concurrent_works()
        {
            return Ok(None);
        }
        let engine = lock(&self.engine).clone();
        let mut awaiting_result = std::collections::BTreeSet::new();
        if let Some(engine) = engine {
            // Skip claims actively finishing in this process so we never write
            // `Completed` to the journal before `finish_accepted_if_owned` clears
            // `active_claims` and cancels heartbeats.
            let live_attempts: Vec<(String, String)> =
                lock(&self.state.active_claims)
                    .iter()
                    .map(|(id, claim)| (id.clone(), claim.attempt_id.clone()))
                    .collect();
            push_reconciled_receipt_updates(
                &self.state,
                reconcile_committed_acceptances(
                    &self.state,
                    &engine,
                    &live_attempts,
                    &mut awaiting_result,
                ),
            );
        }
        let state = &self.state;
        let active_claim_ids: std::collections::HashSet<String> =
            lock(&state.active_claims).keys().cloned().collect();
        let queue = AcceptanceQueue::new(state.root.clone());
        let pending = queue
            .pending()
            .map_err(|_| "notice.session_storage_failed")?;
        let verification_blocked = if pending.iter().any(|r| r.strict_target) {
            queue
                .all()
                .map_err(|_| "notice.session_storage_failed")?
                .iter()
                .filter_map(unsettled_effect_owner)
                .map(str::to_owned)
                .collect::<std::collections::HashSet<_>>()
        } else {
            std::collections::HashSet::new()
        };
        let engine = lock(&self.engine).clone();
        let store = state.artifact_store.get();
        let mut selected: Option<AcceptedMessage> = None;
        for receipt in pending {
            if active_claim_ids.contains(&receipt.id)
                || awaiting_result.contains(&receipt.id)
            {
                continue;
            }
            if self.strict_target_missing(&receipt)
                || self.receipt_version_stale(&receipt)
            {
                if queue.cancel(&receipt.id, now_ms()).unwrap_or(false) {
                    state.work_pool.settle_task_status(
                        &receipt.id,
                        flowy_agent_store::WorkQueueStatus::Cancelled,
                    );
                    state.push_update(AgentUpdate::Receipt {
                        id: receipt.id,
                        state: ReceiptState::Cancelled,
                    });
                }
                continue;
            }
            if selected.is_some() {
                continue;
            }
            let target = receipt
                .target_session_id
                .as_deref()
                .or(receipt.session_hint.as_deref());
            let ready = match target {
                // A receipt belongs to the session it was bound/submitted
                // from. While that session is running, reaping after cancel,
                // parked in WaitingForUser, or its workspace directory lock
                // conflicts with its access mode, skip it cleanly without
                // inflating its attempt count or blocking free peers.
                Some(sid) => {
                    let needs_verification = receipt.strict_target
                        && verification_blocked.contains(sid);
                    !(needs_verification
                        || !self.is_session_route_allowed(sid)
                        || self.is_session_busy_or_active(sid)
                        || self.is_blocking_waiting_for_user(sid)
                        || self.is_receipt_workspace_locked(&receipt))
                }
                None => self.can_send_new_session_route(),
            };
            let ready = ready
                && engine.as_ref().is_none_or(|eng| {
                    let Some(dep) =
                        crate::handle::work::effective_receipt_dependency(
                            eng, &receipt,
                        )
                    else {
                        return true;
                    };
                    !matches!(
                        crate::handle::work::evaluate_predecessor(
                            eng, state, &queue, store, &dep, None,
                        ),
                        crate::handle::work::PredecessorReadiness::Waiting
                    )
                });
            if ready {
                selected = Some(receipt);
            }
        }
        let Some(next) = selected else {
            return Ok(None);
        };
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "notice.agent_failed")?;
        let submission = u128::from_le_bytes(bytes);
        let attempt_id = format!("attempt-{submission:032x}");
        let submission_id = format!("submission-{submission:032x}");
        let lease_ms = state.accepted_lease_ms.load(Ordering::Acquire).max(50);
        let now = now_ms();
        let Some(claimed) = queue
            .take(&next.id, &attempt_id, now, lease_ms)
            .map_err(|_| "notice.session_storage_failed")?
        else {
            return Ok(None);
        };
        if self.strict_target_missing(&claimed)
            || self.receipt_version_stale(&claimed)
        {
            if queue.cancel(&claimed.id, now_ms()).unwrap_or(false) {
                state.work_pool.settle_task_status(
                    &claimed.id,
                    flowy_agent_store::WorkQueueStatus::Cancelled,
                );
                state.push_update(AgentUpdate::Receipt {
                    id: claimed.id,
                    state: ReceiptState::Cancelled,
                });
            }
            return Ok(None);
        }
        let mut claimed_dependency_context: Option<
            crate::handle::work::DependencyContext,
        > = None;
        if let Some(eng) = &engine
            && let Some(dep) =
                crate::handle::work::effective_receipt_dependency(eng, &claimed)
        {
            match crate::handle::work::evaluate_predecessor(
                eng, state, &queue, store, &dep, None,
            ) {
                crate::handle::work::PredecessorReadiness::Ready(ctx) => {
                    claimed_dependency_context = Some(ctx);
                }
                crate::handle::work::PredecessorReadiness::Waiting => {
                    if queue
                        .release(&claimed.id, &attempt_id, now_ms(), 0)
                        .unwrap_or(false)
                    {
                        state.work_pool.settle_task_status(
                            &claimed.id,
                            flowy_agent_store::WorkQueueStatus::Queued,
                        );
                        state.push_update(AgentUpdate::Receipt {
                            id: claimed.id,
                            state: ReceiptState::Queued,
                        });
                    }
                    return Ok(None);
                }
                crate::handle::work::PredecessorReadiness::Invalid(reason) => {
                    self.fail_dependency_receipt_at_claim(
                        &queue,
                        eng,
                        &claimed,
                        &attempt_id,
                        &reason,
                    );
                    return Ok(None);
                }
            }
        }
        let session = match claimed
            .target_session_id
            .as_deref()
            .or(claimed.session_hint.as_deref())
        {
            Some(target) if lock(&state.live).contains_key(target) => {
                if self.is_session_busy_or_active(target)
                    || self.is_blocking_waiting_for_user(target)
                    || self.is_receipt_workspace_locked(&claimed)
                    || !self.is_session_route_allowed(target)
                {
                    // Lost the race after selection (or route became gated):
                    // wait with 0 ms backoff without burning attempts or writing
                    // an unnecessary bind.
                    if queue
                        .release(&claimed.id, &attempt_id, now_ms(), 0)
                        .unwrap_or(false)
                    {
                        state.work_pool.settle_task_status(
                            &claimed.id,
                            flowy_agent_store::WorkQueueStatus::Queued,
                        );
                        state.push_update(AgentUpdate::Receipt {
                            id: claimed.id,
                            state: ReceiptState::Queued,
                        });
                    }
                    return Ok(None);
                }
                if let Err(error) =
                    self.validate_session_bound_workspace(target)
                {
                    settle_and_notify_failed_attempt_with_error(
                        state,
                        &queue,
                        &claimed.id,
                        &attempt_id,
                        claimed.attempts,
                        Some(error),
                    );
                    return Err(error);
                }
                target.to_owned()
            }
            _ => {
                if claimed.strict_target {
                    if queue.cancel(&claimed.id, now_ms()).unwrap_or(false) {
                        state.work_pool.settle_task_status(
                            &claimed.id,
                            flowy_agent_store::WorkQueueStatus::Cancelled,
                        );
                        state.push_update(AgentUpdate::Receipt {
                            id: claimed.id,
                            state: ReceiptState::Cancelled,
                        });
                    }
                    return Ok(None);
                }
                if !self.can_send_new_session_route() {
                    if queue
                        .release(&claimed.id, &attempt_id, now_ms(), 0)
                        .unwrap_or(false)
                    {
                        state.work_pool.settle_task_status(
                            &claimed.id,
                            flowy_agent_store::WorkQueueStatus::Queued,
                        );
                        state.push_update(AgentUpdate::Receipt {
                            id: claimed.id,
                            state: ReceiptState::Queued,
                        });
                    }
                    return Ok(None);
                }
                let (target_origin, target_workspace, target_role) =
                    match claimed.draft_target.as_deref() {
                        Some(draft) => {
                            let ws = match &draft.origin {
                                SessionOrigin::Project { project_id } => draft
                                    .workspace
                                    .as_ref()
                                    .map(|ws| AgentWorkspace {
                                        project_id: project_id
                                            .clone()
                                            .unwrap_or_default(),
                                        root: ws.root.clone(),
                                    }),
                                SessionOrigin::Home
                                | SessionOrigin::Unknown => None,
                            };
                            (draft.origin.clone(), ws, draft.role)
                        }
                        // Historical receipts persisted before explicit intake
                        // `draft_target` stamping keep safe legacy `Standard`
                        // replay semantics without mutating them into `Router`.
                        None => {
                            (SessionOrigin::Home, None, SessionRole::Standard)
                        }
                    };
                match self.create_background_session_with_role(
                    target_origin,
                    target_workspace,
                    target_role,
                ) {
                    Ok(session) => session,
                    Err(error) => {
                        settle_and_notify_failed_attempt_with_error(
                            state,
                            &queue,
                            &claimed.id,
                            &attempt_id,
                            claimed.attempts,
                            Some(error),
                        );
                        return Err(error);
                    }
                }
            }
        };
        #[cfg(test)]
        {
            let hook = lock(&state.before_accepted_bind_hook).clone();
            if let Some(hook) = hook {
                hook(&claimed.id);
            }
        }
        // Persist (session_id, submission_id) fail-closed before starting the
        // engine: a write error or stale lease must never dispatch work.
        match queue.bind(
            &claimed.id,
            &attempt_id,
            &session,
            &submission_id,
            now_ms(),
        ) {
            Ok(true) => {}
            Ok(false) => return Ok(None),
            Err(_) => {
                settle_and_notify_failed_attempt(
                    state,
                    &queue,
                    &claimed.id,
                    &attempt_id,
                    claimed.attempts,
                );
                return Err("notice.session_storage_failed");
            }
        }
        tracing::info!(
            target: "flowy.timeline",
            event = "claimed",
            receipt_id = %claimed.id,
            attempt_id = %attempt_id,
            work_id = %session,
            submission_id = %submission_id,
            origin_message_id = claimed.origin_message_id.as_deref().unwrap_or(""),
            root_session_id = %self.root_session_id_for(&session),
            queue_wait_ms = now_ms().saturating_sub(claimed.created_at_ms),
            attempts = claimed.attempts,
            "claimed receipt from durable queue"
        );
        #[cfg(test)]
        {
            let hook = lock(&state.before_accepted_submit_hook).clone();
            if let Some(hook) = hook {
                hook(&session);
            }
        }
        let heartbeat_cancel = CancelToken::new();
        let claim_attribution = SubmissionAttribution {
            router_session_id: claimed.router_session_id.clone(),
            origin_message_id: claimed.origin_message_id.clone(),
            dispatch_identity: claimed.dispatch_identity.clone(),
            receipt_id: Some(claimed.id.clone()),
            attempt_id: Some(attempt_id.clone()),
        };
        let pending_claim = AcceptedClaim {
            receipt_id: claimed.id.clone(),
            attempt_id: attempt_id.clone(),
            session_id: session.clone(),
            submission_id: submission_id.clone(),
            attempts: claimed.attempts,
            expected_task_version: claimed.expected_task_version,
            expected_deliverables: claimed.expected_deliverables.clone(),
            expected_write_paths: claimed.expected_write_paths.clone(),
            dependency_context: claimed_dependency_context,
            attribution: claim_attribution,
            structured_submission: claimed.submission.clone(),
            heartbeat_cancel: heartbeat_cancel.clone(),
        };
        // `submit_message_targeted` re-checks receipt liveness inside
        // `dispatch`, acquires the directory workspace lease, starts the
        // engine, transitions `live[session].status` to `Running`, and only
        // then publishes `active_claims` + `AgentUpdate::Receipt(Running)` —
        // closing all TOCTOU windows.
        if let Err(error) = self.submit_message_targeted(
            Some(&session),
            &claimed.text,
            Some(submission),
            Some(pending_claim),
            None,
            None,
        ) {
            heartbeat_cancel.cancel();
            if error == RECEIPT_SUPERSEDED_ERR {
                return Ok(None);
            }
            if error == "notice.agent_busy"
                || error == "notice.card_pending"
                || error == "notice.route_confirmation_required"
                || error == "notice.route_identity_unverified"
            {
                if queue
                    .release(&claimed.id, &attempt_id, now_ms(), 0)
                    .unwrap_or(false)
                {
                    state.work_pool.settle_task_status(
                        &claimed.id,
                        flowy_agent_store::WorkQueueStatus::Queued,
                    );
                    state.push_update(AgentUpdate::Receipt {
                        id: claimed.id.clone(),
                        state: ReceiptState::Queued,
                    });
                }
                return Ok(None);
            }
            settle_and_notify_failed_attempt_with_error(
                state,
                &queue,
                &claimed.id,
                &attempt_id,
                claimed.attempts,
                Some(error),
            );
            return Err(error);
        }
        if !heartbeat_cancel.is_cancelled() {
            let hb_queue = AcceptanceQueue::new(state.root.clone());
            let hb_receipt = claimed.id.clone();
            let hb_attempt = attempt_id.clone();
            let interval_ms = (lease_ms / 3).max(20);
            self.runtime.spawn(async move {
                // The first tick fires at once, so the lease is renewed right
                // away: it started at `take`, before the session setup and
                // submit above, which can use up most of a short lease on a
                // loaded machine.
                let mut ticker = tokio::time::interval(
                    std::time::Duration::from_millis(interval_ms),
                );
                loop {
                    tokio::select! {
                        () = heartbeat_cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            match hb_queue.renew_lease(
                                &hb_receipt,
                                &hb_attempt,
                                now_ms(),
                                lease_ms,
                            ) {
                                Ok(true) => {}
                                Ok(false) => break,
                                Err(error) => {
                                    tracing::warn!(
                                        target: "flowy.acceptance",
                                        receipt_id = %hb_receipt,
                                        attempt_id = %hb_attempt,
                                        %error,
                                        "lease heartbeat renewal failed"
                                    );
                                }
                            }
                        }
                    }
                }
            });
        }
        let root_session_id = self.root_session_id_for(&session);
        tracing::info!(
            target: "flowy.acceptance",
            event = "claimed",
            receipt_id = %claimed.id,
            attempt_id = %attempt_id,
            attempts = claimed.attempts,
            session_id = %session,
            root_session_id = %root_session_id,
            submission_id = %submission_id,
            "claimed accepted receipt"
        );
        Ok(Some(AcceptedRun {
            receipt_id: claimed.id,
            attempt_id,
            session_id: session,
            submission,
        }))
    }
}
