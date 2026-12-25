//! Durable acceptance queue claim selection, readiness gating, binding, and lease heartbeat.

use flowy_agent_core::{
    SessionOrigin, SessionRole, SubmissionAttribution, TurnScope,
};

use super::autonomous_drain::{
    push_reconciled_receipt_updates, reconcile_committed_acceptances,
};
use super::effect_settlement::{
    settle_and_notify_failed_attempt,
    settle_and_notify_failed_attempt_with_error, unsettled_effect_owner,
};
use super::retry_backoff::probe_clock_jump;
use crate::handle::router::space_state;
use crate::handle::router_submission::PreparedPrimaryRouter;
use crate::handle::sessions::validate_turn_scope;
use crate::handle::{
    AcceptanceQueue, AcceptedClaim, AcceptedMessage, AcceptedRun, AgentRuntime,
    AgentUpdate, AgentWorkspace, Arc, CancelToken, HostState, Ordering,
    PrimaryRouterStatus, RECEIPT_SUPERSEDED_ERR, ReceiptState, lock, now_ms,
};

const MAX_UNSTARTED_STORAGE_ROLLBACKS: u32 = 3;
const MAX_TRACKED_UNSTARTED_ROLLBACK_KEYS: usize = 1024;

fn try_rollback_unstarted_storage_failure(
    state: &HostState,
    queue: &AcceptanceQueue,
    claimed: &AcceptedMessage,
    attempt_id: &str,
    error: &'static str,
) -> bool {
    if claimed.is_assignment() {
        return false;
    }
    let prestart_failures = {
        let mut counts = lock(&state.unstarted_storage_rollbacks);
        if counts.len() >= MAX_TRACKED_UNSTARTED_ROLLBACK_KEYS
            && !counts.contains_key(&claimed.id)
        {
            counts.clear();
        }
        let count = counts.entry(claimed.id.clone()).or_insert(0);
        *count = count.saturating_add(1);
        let prestart_failures = *count;
        drop(counts);
        prestart_failures
    };
    if prestart_failures > MAX_UNSTARTED_STORAGE_ROLLBACKS {
        return false;
    }
    let backoff_ms = super::retry_backoff::release_backoff_for_state(
        state,
        prestart_failures,
    )
    .max(1);
    let Ok(Some(next_state)) =
        queue.release_unstarted(&claimed.id, attempt_id, now_ms(), backoff_ms)
    else {
        return false;
    };
    state.work_pool.settle_task_status(
        &claimed.id,
        flowy_agent_store::WorkQueueStatus::Queued,
    );
    state.push_update(AgentUpdate::Receipt {
        id: claimed.id.clone(),
        state: next_state,
    });
    tracing::warn!(
        target: "flowy.timeline",
        event = "submit_unstarted_storage_rollback",
        receipt_id = %claimed.id,
        attempt_id = %attempt_id,
        claimed_attempts = claimed.attempts,
        prestart_failures,
        backoff_ms,
        error,
        "rolled back unstarted claim attempt after pre-start storage failure"
    );
    true
}

impl AgentRuntime {
    pub(super) fn is_main_receipt(
        &self,
        receipt: &AcceptedMessage,
        target: Option<&str>,
    ) -> bool {
        target.map_or_else(
            || {
                receipt
                    .draft_target
                    .as_deref()
                    .is_some_and(|d| d.role == SessionRole::Router)
            },
            |id| self.session_role(id) == SessionRole::Router,
        )
    }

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

    /// Read-only resolution of the effective existing primary Router ID for an
    /// unbound Router draft receipt so readiness/wakeup checks never claim and
    /// burn attempts while the single primary Router is busy or route-gated.
    pub(super) fn resolve_unbound_router_readiness_target(
        &self,
        receipt: &AcceptedMessage,
    ) -> Option<String> {
        if receipt.target_session_id.is_some()
            || receipt.session_hint.is_some()
            || receipt.draft_target.as_deref().map(|d| d.role)
                != Some(SessionRole::Router)
        {
            return None;
        }
        let doc = space_state::load_space_doc(&self.state.root).ok()?;
        let live = lock(&self.state.live);
        match space_state::evaluate_primary_router_status(
            &self.state.root,
            &live,
            &doc,
        ) {
            PrimaryRouterStatus::Bound { router_id } => {
                live.contains_key(&router_id).then_some(router_id)
            }
            PrimaryRouterStatus::Unbound => {
                space_state::find_sole_unbound_router(&self.state.root, &live)
            }
            PrimaryRouterStatus::LegacyMultiRoot { .. } => None,
        }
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

    #[expect(
        clippy::significant_drop_tightening,
        reason = "the primary transaction lease is deliberately moved into the prepared Router and held through bind/commit/rollback; all success and error paths release it explicitly or on drop"
    )]
    pub(in crate::handle) fn run_accepted_once(
        self: &Arc<Self>,
    ) -> Result<Option<AcceptedRun>, &'static str> {
        let _drain = lock(&self.state.accept_drain);
        probe_clock_jump(&self.state.drain_sleep_until_ms);
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
        {
            return Ok(None);
        }
        if *lock(&self.state.load_failed)
            || !self.state.work_pool.has_execution_authority()
        {
            return Err("notice.session_storage_failed");
        }
        let Some(receipt_store) =
            flowy_agent_store::RuntimeStore::shared_receipt_store(
                &self.state.root,
                false,
            )
            .map_err(|_| "notice.session_storage_failed")?
        else {
            return Ok(None);
        };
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
        let mut active = queue
            .active()
            .map_err(|_| "notice.session_storage_failed")?;
        let selection_now = now_ms();
        let mut pending_indices = Vec::new();
        let mut verification_blocked = std::collections::HashSet::new();
        for (idx, receipt) in active.iter().enumerate() {
            if let Some(owner) = unsettled_effect_owner(receipt) {
                verification_blocked.insert(owner.to_owned());
            }
            if receipt.is_claimable(selection_now) {
                pending_indices.push(idx);
            }
        }
        pending_indices.sort_by_key(|&idx| active[idx].created_at_ms);
        let engine = lock(&self.engine).clone();
        let store = state.artifact_store.get();
        let full = self.in_flight_work_count() >= self.max_concurrent_works();
        let mut selected_idx: Option<usize> = None;
        for idx in pending_indices {
            let receipt = &active[idx];
            if active_claim_ids.contains(&receipt.id)
                || awaiting_result.contains(&receipt.id)
                || !self.receipt_ready_for_assignment(receipt)
            {
                continue;
            }
            if self.strict_target_missing(receipt)
                || self.receipt_version_stale(receipt)
            {
                if queue.cancel(&receipt.id, now_ms()).unwrap_or(false) {
                    state.work_pool.settle_task_status(
                        &receipt.id,
                        flowy_agent_store::WorkQueueStatus::Cancelled,
                    );
                    state.push_update(AgentUpdate::Receipt {
                        id: receipt.id.clone(),
                        state: ReceiptState::Cancelled,
                    });
                }
                continue;
            }
            if selected_idx.is_some() {
                continue;
            }
            let explicit_target = receipt
                .target_session_id
                .as_deref()
                .or(receipt.session_hint.as_deref());
            let resolved_primary = explicit_target
                .is_none()
                .then(|| self.resolve_unbound_router_readiness_target(receipt))
                .flatten();
            let target = explicit_target.or(resolved_primary.as_deref());
            if full && !self.is_main_receipt(receipt, target) {
                continue;
            }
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
                        || self.is_receipt_workspace_locked(receipt))
                }
                None => self.can_send_new_session_route(),
            };
            let ready = ready
                && engine.as_ref().is_none_or(|eng| {
                    let Some(dep) =
                        crate::handle::work::effective_receipt_dependency(
                            eng, receipt,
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
                selected_idx = Some(idx);
            }
        }
        let Some(selected_idx) = selected_idx else {
            return Ok(None);
        };
        let next = active.swap_remove(selected_idx);
        drop(active);
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "notice.agent_failed")?;
        let submission = u128::from_le_bytes(bytes);
        let submission_id = format!("submission-{submission:032x}");
        let worker = next
            .target_session_id
            .as_deref()
            .or(next.session_hint.as_deref())
            .filter(|sid| self.session_role(sid) == SessionRole::Worker);
        let (reserved_slot, attempt_id) = if let Some(worker) = worker {
            if next.is_assignment() {
                // Assignment activation owns the SQLite claim + start fence
                // under `dispatch` so pre-activation revocations and edits
                // observe the exact unstarted assignment revision.
                (
                    None,
                    flowy_agent_store::AttemptId::generate()
                        .as_str()
                        .to_owned(),
                )
            } else {
                let (slot, row) =
                    self.claim_worker_slot(&next, worker, &submission_id)?;
                let attempt =
                    row.attempt_id.ok_or("notice.session_storage_failed")?;
                (Some(slot), attempt.as_str().to_owned())
            }
        } else {
            if next.is_assignment() {
                return Err("notice.target_changed_reselect");
            }
            (None, format!("attempt-{submission:032x}"))
        };
        let lease_ms = state.accepted_lease_ms.load(Ordering::Acquire).max(50);
        let now = now_ms();
        let take = match next.assignment_id.as_deref() {
            Some(key) => {
                queue.take_assignment(key, &next.id, &attempt_id, now, lease_ms)
            }
            None => queue.take(&next.id, &attempt_id, now, lease_ms),
        };
        let Some(claimed) =
            take.map_err(|_| "notice.session_storage_failed")?
        else {
            return Ok(None);
        };
        // Assignment activation owns the SQLite transition under dispatch.
        // A lost admission race must not overwrite a concurrent revocation.
        let release_unstarted = || -> Result<(), &'static str> {
            let next_state = if claimed.is_assignment() {
                queue
                    .release_unstarted_assignment(
                        &claimed.id,
                        &attempt_id,
                        now_ms(),
                    )
                    .map(|ok| ok.then_some(ReceiptState::Queued))
            } else {
                queue.release_unstarted(&claimed.id, &attempt_id, now_ms(), 0)
            }
            .map_err(|_| "notice.session_storage_failed")?;
            if let Some(receipt_state) = next_state {
                if !claimed.is_assignment() {
                    state.work_pool.settle_task_status(
                        &claimed.id,
                        flowy_agent_store::WorkQueueStatus::Queued,
                    );
                }
                state.push_update(AgentUpdate::Receipt {
                    id: claimed.id.clone(),
                    state: receipt_state,
                });
            }
            Ok(())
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
                    release_unstarted()?;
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
        let claimed_turn_scope: Option<TurnScope> = match claimed
            .draft_target
            .as_deref()
            .filter(|draft| draft.role == SessionRole::Router)
        {
            Some(draft) => {
                let raw_scope = TurnScope {
                    origin: draft.origin.clone(),
                    workspace: draft.workspace.clone(),
                };
                match validate_turn_scope(&raw_scope) {
                    Ok(verified) => Some(verified),
                    Err(reason) => {
                        let error = reason.notice_key();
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
            None => None,
        };
        let mut prepared_primary: Option<PreparedPrimaryRouter> = None;
        let mut primary_lease: Option<space_state::PrimaryTransactionLease> =
            None;
        let session = match claimed
            .target_session_id
            .as_deref()
            .or(claimed.session_hint.as_deref())
        {
            Some(target) if lock(&state.live).contains_key(target) => {
                if self.session_role(target) == SessionRole::Router {
                    // Durable receipt/target submits to a Router must take
                    // the same exclusive primary transaction lease as UI and
                    // rollback before touching dispatch or durable logs.
                    let lease =
                        match space_state::acquire_primary_transaction_lease(
                            &state.root,
                        ) {
                            Ok(lease) => lease,
                            Err(error) => {
                                let key = space_state::primary_lease_error_key(
                                    &error,
                                );
                                if key != "notice.agent_busy" {
                                    state.report_storage_error();
                                }
                                settle_and_notify_failed_attempt_with_error(
                                    state,
                                    &queue,
                                    &claimed.id,
                                    &attempt_id,
                                    claimed.attempts,
                                    Some(key),
                                );
                                return Err(key);
                            }
                        };
                    if !space_state::router_target_log_exists_on_disk(
                        &state.root,
                        target,
                    ) {
                        // Another window rolled back the fresh Router while
                        // this receipt was waiting: both durable logs are
                        // confirmed gone. Never resurrect it as an orphan.
                        // Valid non-primary Project/legacy Routers still have
                        // their log and must be allowed to submit normally.
                        drop(lease);
                        if queue.cancel(&claimed.id, now_ms()).unwrap_or(false)
                        {
                            state.work_pool.settle_task_status(
                                &claimed.id,
                                flowy_agent_store::WorkQueueStatus::Cancelled,
                            );
                            state.push_update(AgentUpdate::Receipt {
                                id: claimed.id.clone(),
                                state: ReceiptState::Cancelled,
                            });
                        }
                        return Ok(None);
                    }
                    primary_lease = Some(lease);
                }
                if self.session_role(target) == SessionRole::Router
                    && self.is_session_archived(target)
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
                if self.is_session_busy_or_active(target)
                    || self.is_blocking_waiting_for_user(target)
                    || self.is_receipt_workspace_locked(&claimed)
                    || !self.is_session_route_allowed(target)
                {
                    // Lost the race after selection (or route became gated):
                    // wait with 0 ms backoff without burning attempts or writing
                    // an unnecessary bind.
                    release_unstarted()?;
                    return Ok(None);
                }
                if let Err(error) =
                    self.validate_session_bound_workspace(target)
                {
                    if claimed.is_assignment() {
                        release_unstarted()?;
                        return Err(error);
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
                let is_unbound_router_draft = claimed
                    .draft_target
                    .as_deref()
                    .is_some_and(|d| d.role == SessionRole::Router);
                if is_unbound_router_draft {
                    let Some(ref eng) = engine else {
                        settle_and_notify_failed_attempt_with_error(
                            state,
                            &queue,
                            &claimed.id,
                            &attempt_id,
                            claimed.attempts,
                            Some("notice.agent_failed"),
                        );
                        return Err("notice.agent_failed");
                    };
                    let lease =
                        match space_state::acquire_primary_transaction_lease(
                            &state.root,
                        ) {
                            Ok(lease) => lease,
                            Err(error) => {
                                let key = space_state::primary_lease_error_key(
                                    &error,
                                );
                                if key != "notice.agent_busy" {
                                    state.report_storage_error();
                                }
                                settle_and_notify_failed_attempt_with_error(
                                    state,
                                    &queue,
                                    &claimed.id,
                                    &attempt_id,
                                    claimed.attempts,
                                    Some(key),
                                );
                                return Err(key);
                            }
                        };
                    let dispatch = lock(&state.dispatch);
                    let prep = self.prepare_primary_router_locked_with_lease(
                        eng, false, true, true, lease,
                    );
                    drop(dispatch);
                    match prep {
                        Ok(prepared) => {
                            let target_id = prepared.router_id.clone();
                            if !prepared.created_fresh
                                && (self.is_session_busy_or_active(&target_id)
                                    || self.is_blocking_waiting_for_user(
                                        &target_id,
                                    )
                                    || !self
                                        .is_session_route_allowed(&target_id))
                            {
                                let dispatch = lock(&state.dispatch);
                                self.rollback_primary_router_locked(
                                    eng, &prepared,
                                );
                                drop(dispatch);
                                if queue
                                    .release(
                                        &claimed.id,
                                        &attempt_id,
                                        now_ms(),
                                        0,
                                    )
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
                            prepared_primary = Some(prepared);
                            target_id
                        }
                        Err(
                            "notice.agent_busy"
                            | "notice.route_identity_unverified"
                            | "notice.route_confirmation_required",
                        ) => {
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
                        Err(error @ "notice.agent_failed") => {
                            // `LegacyMultiRoot` is a permanent fail-closed
                            // conflict (retrying cannot auto-claim or merge
                            // roots); settle the unbound Router draft as Dead.
                            if queue
                                .give_up_with_note(
                                    &claimed.id,
                                    &attempt_id,
                                    flowy_agent_core::RetryBlockNote {
                                        failure_class:
                                            flowy_agent_core::FailureClass::Deterministic,
                                        needs_verification: false,
                                        error: error.to_owned(),
                                    },
                                    now_ms(),
                                )
                                .unwrap_or(false)
                            {
                                state.work_pool.settle_task_status(
                                    &claimed.id,
                                    flowy_agent_store::WorkQueueStatus::Failed,
                                );
                                state.push_update(AgentUpdate::Receipt {
                                    id: claimed.id,
                                    state: ReceiptState::Dead,
                                });
                            }
                            return Err(error);
                        }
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
                } else {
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
                                    SessionOrigin::Project { project_id } => {
                                        draft.workspace.as_ref().map(|ws| {
                                            AgentWorkspace {
                                                project_id: project_id
                                                    .clone()
                                                    .unwrap_or_default(),
                                                root: ws.root.clone(),
                                            }
                                        })
                                    }
                                    SessionOrigin::Home
                                    | SessionOrigin::Unknown => None,
                                };
                                (draft.origin.clone(), ws, draft.role)
                            }
                            // Historical receipts persisted before explicit intake
                            // `draft_target` stamping keep safe legacy `Standard`
                            // replay semantics without mutating them into `Router`.
                            None => (
                                SessionOrigin::Home,
                                None,
                                SessionRole::Standard,
                            ),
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
            }
        };
        let rollback_prepared_primary =
            |prepared: &mut Option<PreparedPrimaryRouter>| {
                if let (Some(prep), Some(eng)) = (prepared.take(), &engine) {
                    let dispatch = lock(&state.dispatch);
                    self.rollback_primary_router_locked(eng, &prep);
                    drop(dispatch);
                }
            };
        drop(receipt_store);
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
            Ok(false) => {
                rollback_prepared_primary(&mut prepared_primary);
                if claimed.is_assignment() {
                    release_unstarted()?;
                }
                return Ok(None);
            }
            Err(_) => {
                rollback_prepared_primary(&mut prepared_primary);
                if claimed.is_assignment() {
                    release_unstarted()?;
                    return Err("notice.session_storage_failed");
                }
                if try_rollback_unstarted_storage_failure(
                    state,
                    &queue,
                    &claimed,
                    &attempt_id,
                    "notice.session_storage_failed",
                ) {
                    return Err("notice.session_storage_failed");
                }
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
        // `submit_targeted_request` re-checks receipt liveness
        // inside `dispatch`, acquires the directory workspace lease, starts the
        // engine, transitions `live[session].status` to `Running`, and only
        // then publishes `active_claims` + `AgentUpdate::Receipt(Running)` —
        // closing all TOCTOU windows.
        if let Err(error) = self.submit_targeted_request(
            crate::handle::submit::TargetedSubmitRequest {
                explicit_session_id: Some(&session),
                text: &claimed.text,
                submission: Some(submission),
                pending_claim: Some(pending_claim),
                reserved_slot,
                turn_scope: claimed_turn_scope,
                ..Default::default()
            },
        ) {
            // submit cancels the heartbeat itself on errors after engine start.
            let started = heartbeat_cancel.is_cancelled();
            heartbeat_cancel.cancel();
            if claimed.is_assignment() && !started {
                release_unstarted()?;
                return match error {
                    RECEIPT_SUPERSEDED_ERR
                    | "notice.agent_busy"
                    | "notice.card_pending"
                    | "notice.route_confirmation_required"
                    | "notice.route_identity_unverified" => Ok(None),
                    _ => Err(error),
                };
            }
            if error == RECEIPT_SUPERSEDED_ERR {
                lock(&state.unstarted_storage_rollbacks).remove(&claimed.id);
                rollback_prepared_primary(&mut prepared_primary);
                return Ok(None);
            }
            if error == "notice.agent_busy" || error == "notice.card_pending" {
                let next_state = if started {
                    queue
                        .release(&claimed.id, &attempt_id, now_ms(), 0)
                        .unwrap_or(false)
                        .then_some(ReceiptState::Queued)
                } else {
                    queue
                        .release_unstarted(
                            &claimed.id,
                            &attempt_id,
                            now_ms(),
                            0,
                        )
                        .ok()
                        .flatten()
                };
                if let Some(receipt_state) = next_state {
                    state.work_pool.settle_task_status(
                        &claimed.id,
                        flowy_agent_store::WorkQueueStatus::Queued,
                    );
                    state.push_update(AgentUpdate::Receipt {
                        id: claimed.id.clone(),
                        state: receipt_state,
                    });
                }
                return Ok(None);
            }
            rollback_prepared_primary(&mut prepared_primary);
            if error == "notice.route_confirmation_required"
                || error == "notice.route_identity_unverified"
            {
                let next_state = if started {
                    queue
                        .release(&claimed.id, &attempt_id, now_ms(), 0)
                        .unwrap_or(false)
                        .then_some(ReceiptState::Queued)
                } else {
                    queue
                        .release_unstarted(
                            &claimed.id,
                            &attempt_id,
                            now_ms(),
                            0,
                        )
                        .ok()
                        .flatten()
                };
                if let Some(receipt_state) = next_state {
                    state.work_pool.settle_task_status(
                        &claimed.id,
                        flowy_agent_store::WorkQueueStatus::Queued,
                    );
                    state.push_update(AgentUpdate::Receipt {
                        id: claimed.id.clone(),
                        state: receipt_state,
                    });
                }
                return Ok(None);
            }
            if !started
                && error == "notice.session_storage_failed"
                && try_rollback_unstarted_storage_failure(
                    state,
                    &queue,
                    &claimed,
                    &attempt_id,
                    error,
                )
            {
                return Err(error);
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
        lock(&state.unstarted_storage_rollbacks).remove(&claimed.id);
        if let Some(notify_id) = prepared_primary
            .as_mut()
            .and_then(|prep| prep.notify_fold_router.take())
        {
            state.push_update(AgentUpdate::Session { id: notify_id });
        }
        drop(prepared_primary);
        drop(primary_lease);
        if !heartbeat_cancel.is_cancelled() {
            let hb_queue = AcceptanceQueue::new(state.root.clone());
            let hb_receipt = claimed.id.clone();
            let hb_attempt = attempt_id.clone();
            let read_lease = state.work_read_lease(&hb_attempt);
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
                            let renewed = hb_queue.renew_lease(
                                &hb_receipt,
                                &hb_attempt,
                                now_ms(),
                                lease_ms,
                            );
                            crate::handle::HostState::observe_work_read_renewal(
                                read_lease.as_deref(), &renewed,
                            );
                            match renewed {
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
