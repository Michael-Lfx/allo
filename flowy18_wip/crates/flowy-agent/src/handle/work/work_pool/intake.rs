//! A slot is only a reservation until SQLite has granted this exact attempt.
use super::{WorkPoolCoordinator, WorkSlotLease, current_timestamp_i64};
use crate::handle::HostState;
use crate::handle::lock;
use flowy_agent_core::{AcceptedMessage, SessionRecord};
use flowy_agent_store::{
    AttemptId, HostExecutionLease, IntakeClaimOutcome, IntakeClaimRequest,
    IntakeDraft, IntakeKind, IntakeLeaseRenewRequest, IntakeRecord,
    IntakeSettleRequest, IntakeStatus, ReceiptId, RouterAssignment,
    RouterTaskScope, RuntimeStore, SessionId, StoreError, StoreResult,
    WorkQueueStatus,
};
use std::sync::{Arc, atomic::Ordering};

const CHANGED: &str = "notice.target_changed_reselect";
const STORAGE: &str = "notice.session_storage_failed";

impl WorkPoolCoordinator {
    pub(in crate::handle::work) fn revoke_slots(
        &self,
        root: Option<&str>,
        session: Option<&str>,
        receipt: Option<&str>,
    ) -> Vec<String> {
        // Never wait for dispatch, store or the host lease to deny new tool calls.
        let slots = lock(&self.slots);
        slots
            .iter()
            .flatten()
            .filter(|slot| {
                root.is_none_or(|id| {
                    slot.root_session_id.as_deref() == Some(id)
                }) && session.is_none_or(|id| slot.session_id == id)
                    && receipt.is_none_or(|id| slot.task_id == id)
            })
            .map(|slot| {
                slot.revoked.store(true, Ordering::Release);
                slot.session_id.clone()
            })
            .collect()
    }

    pub(in crate::handle::work) fn freeze_root(
        &self,
        root: &str,
    ) -> (u64, Vec<String>) {
        let generation = {
            let mut frozen = lock(&self.frozen_roots);
            let epoch = frozen.entry(root.to_owned()).or_default();
            *epoch = epoch.saturating_add(1);
            let next = *epoch;
            drop(frozen);
            next
        };
        (generation, self.revoke_slots(Some(root), None, None))
    }

    pub(in crate::handle::work) fn thaw_root(
        &self,
        root: &str,
        generation: u64,
    ) {
        let mut frozen = lock(&self.frozen_roots);
        if frozen.get(root) == Some(&generation) {
            frozen.remove(root);
        }
    }

    pub(in crate::handle::work) fn root_frozen(&self, root: &str) -> bool {
        lock(&self.frozen_roots).contains_key(root)
    }

    pub(in crate::handle::work) fn can_mark_clean_exit(&self) -> bool {
        self.active_slot_count() == 0 && lock(&self.frozen_roots).is_empty()
    }

    pub(in crate::handle) fn with_execution_lease<T>(
        &self,
        action: impl FnOnce(&RuntimeStore, &HostExecutionLease) -> StoreResult<T>,
    ) -> StoreResult<T> {
        self.ensure_authority_for_store_write()?;
        let store = self.ensure_store()?;
        self.authority.with_lease(|lease| action(&store, lease))
    }

    pub(in crate::handle) fn enqueue_worker(
        &self,
        receipt: &AcceptedMessage,
        worker: &SessionRecord,
    ) -> StoreResult<()> {
        let worker_id = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
            .ok_or(StoreError::RouterTaskConflict)?;
        if worker_id != worker.id
            || worker.archived
            || worker.root_session_id != receipt.router_session_id
            || receipt.is_assignment()
        {
            return Err(StoreError::RouterTaskConflict);
        }
        self.accept_worker_payload(
            &receipt.id,
            worker,
            u64::from(receipt.expected_task_version.unwrap_or(1).max(1)),
            serde_json::to_string(receipt)
                .map_err(|_| StoreError::RouterTaskConflict)?,
        )
    }

    pub(in crate::handle) fn accept_worker_payload(
        &self,
        id: &str,
        worker: &SessionRecord,
        revision: u64,
        body: String,
    ) -> StoreResult<()> {
        if worker
            .root_session_id
            .as_deref()
            .is_some_and(|root| self.root_frozen(root))
        {
            return Err(StoreError::RouterTaskConflict);
        }
        let ws = worker.workspace.as_ref().map(|ws| ws.root.as_path());
        let scope_key =
            crate::handle::router::space_state::canonical_context_scope_key(
                &worker.origin,
                ws,
            )
            .ok_or(StoreError::RouterTaskConflict)?;
        let now = current_timestamp_i64();
        let draft = IntakeDraft {
            receipt_id: ReceiptId::new(id)?,
            kind: IntakeKind::Work,
            root_session_id: worker
                .root_session_id
                .clone()
                .ok_or(StoreError::RouterTaskConflict)?,
            scope_key,
            request_key: id.to_owned(),
            payload_body: body,
            board_task_id: None,
            assignment_id: None,
            operation_key: None,
            goal_rev: revision,
            priority: 0,
            session_id: Some(SessionId::new(&worker.id)?),
            initial_status: IntakeStatus::Queued,
            available_at_ms: now,
            now_ms: now,
        };
        let (_, scope) = super::super::work_queue_sync::queue_records(
            id,
            &worker.id,
            ws,
            String::new(),
            now,
            now,
        )?;
        self.with_execution_lease(|store, lease| {
            if self.root_frozen(&draft.root_session_id) {
                return Err(StoreError::RouterTaskConflict);
            }
            let outcome = match &scope {
                Some(scope) => {
                    store.accept_scoped_work(lease, &draft, scope)?
                }
                None => store.accept_intake(lease, &draft)?,
            };
            if outcome.record().receipt_id != draft.receipt_id {
                return Err(StoreError::RouterTaskConflict);
            }
            Ok(())
        })
    }
}

impl WorkSlotLease {
    pub(in crate::handle) fn claim_work(
        &mut self,
        scope: &RouterTaskScope,
        session_id: &str,
        submission_id: &str,
        plan: Option<&RouterAssignment>,
        lease_ms: u64,
    ) -> Result<IntakeRecord, &'static str> {
        if self.settled || self.claim.is_some() || self.session_id != session_id
        {
            return Err(CHANGED);
        }
        {
            let mut slots = lock(&self.pool.slots);
            let entry = slots[usize::from(self.slot.as_u8())]
                .as_mut()
                .ok_or(CHANGED)?;
            entry.root_session_id = Some(scope.root_session_id.clone());
            drop(slots);
        }
        if self.revoked.load(Ordering::Acquire)
            || self.pool.root_frozen(&scope.root_session_id)
        {
            return Err(CHANGED);
        }
        let now = current_timestamp_i64();
        let req = IntakeClaimRequest {
            receipt_id: ReceiptId::new(&self.task_id).map_err(|_| CHANGED)?,
            submission_id: Some(submission_id.to_owned()),
            slot: Some(self.slot),
            session_id: Some(SessionId::new(session_id).map_err(|_| CHANGED)?),
            lease_until_ms: now
                .saturating_add(i64::try_from(lease_ms).unwrap_or(i64::MAX)),
            now_ms: now,
        };
        let outcome = self
            .pool
            .with_execution_lease(|store, lease| {
                let row = store
                    .get_intake(&req.receipt_id)?
                    .ok_or(StoreError::RouterTaskConflict)?;
                if row.root_session_id != scope.root_session_id
                    || row.scope_key != scope.scope_key
                    || row.kind != IntakeKind::Work
                    || row.session_id != req.session_id
                    || row.assignment_id.as_ref()
                        != plan.map(|a| &a.assignment_id)
                {
                    return Err(StoreError::RouterTaskConflict);
                }
                match plan {
                    Some(row) => {
                        store.claim_work_assignment(lease, scope, row, &req)
                    }
                    None => store.claim_intake(lease, &req),
                }
            })
            .map_err(|e| {
                if matches!(e, StoreError::RouterTaskConflict) {
                    CHANGED
                } else {
                    STORAGE
                }
            })?;
        let IntakeClaimOutcome::Claimed(row) = outcome else {
            return Err("notice.agent_busy");
        };
        self.claim = Some(row.clone());
        if self.revoked.load(Ordering::Acquire)
            || row.attempt_id.is_none()
            || row.status != IntakeStatus::Claimed
            || row.assigned_slot != req.slot
            || row.session_id != req.session_id
            || row.submission_id != req.submission_id
            || row.root_session_id != scope.root_session_id
            || row.scope_key != scope.scope_key
        {
            return Err(CHANGED);
        }
        Ok(*row)
    }

    pub(in crate::handle) fn activate_assignment(
        &self,
        scope: &RouterTaskScope,
        row: &RouterAssignment,
        attempt_id: &str,
        submission_id: &str,
    ) -> Result<(), &'static str> {
        let claim = self.claim.as_ref().ok_or(CHANGED)?;
        if claim.root_session_id != scope.root_session_id
            || claim.scope_key != scope.scope_key
            || claim.assignment_id.as_ref() != Some(&row.assignment_id)
            || claim.board_task_id.as_ref() != Some(&row.task_id)
            || claim.goal_rev != row.goal_rev
            || row.receipt_id.as_ref() != Some(&self.task_id)
            || claim.attempt_id.as_ref().map(AttemptId::as_str)
                != Some(attempt_id)
            || claim.submission_id.as_deref() != Some(submission_id)
            || row.attempt_id.as_deref() != Some(attempt_id)
            || row.submission_id.as_deref() != Some(submission_id)
        {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(in crate::handle) fn bind_execution(
        &mut self,
    ) -> Result<(), &'static str> {
        let row = self.claim.as_ref().ok_or(CHANGED)?;
        if self.revoked.load(Ordering::Acquire)
            || self.settled
            || row.status != IntakeStatus::Claimed
        {
            return Err(CHANGED);
        }
        let bound = self
            .pool
            .with_execution_lease(|store, lease| {
                store.bind_intake_execution(
                    lease,
                    &row.receipt_id,
                    row.attempt_id
                        .as_ref()
                        .ok_or(StoreError::RouterTaskConflict)?,
                    row.session_id
                        .as_ref()
                        .ok_or(StoreError::RouterTaskConflict)?,
                    row.submission_id
                        .as_deref()
                        .ok_or(StoreError::RouterTaskConflict)?,
                    current_timestamp_i64(),
                )
            })
            .map_err(|_| STORAGE)?;
        if self.revoked.load(Ordering::Acquire)
            || bound.attempt_id != row.attempt_id
            || bound.stop_epoch != row.stop_epoch
            || bound.goal_rev != row.goal_rev
            || bound.auth_epoch != row.auth_epoch
            || bound.assigned_slot != Some(self.slot)
        {
            return Err(CHANGED);
        }
        self.claim = Some(Box::new(bound));
        Ok(())
    }

    pub(in crate::handle) fn matches_worker(
        &self,
        worker: &SessionRecord,
        claim: Option<&crate::handle::AcceptedClaim>,
    ) -> bool {
        self.claim.as_ref().is_some_and(|row| {
            worker.id == self.session_id && !worker.archived &&
            worker.root_session_id.as_ref() == Some(&row.root_session_id)
            && crate::handle::router::space_state::canonical_context_scope_key(&worker.origin,worker.workspace.as_ref().map(|w|w.root.as_path())).as_ref()==Some(&row.scope_key)
            && claim.is_none_or(|c| c.receipt_id == self.task_id && c.session_id == worker.id &&
                row.attempt_id.as_ref().map(AttemptId::as_str)
                    == Some(c.attempt_id.as_str())
                && row.submission_id.as_ref()==Some(&c.submission_id))
        })
    }

    pub(in crate::handle) fn receipt_attempt(&self) -> Option<(&str, &str)> {
        let claim = self.claim.as_ref()?;
        if self.task_id.starts_with("submission-")
            || self.task_id.starts_with("turn-")
        {
            return None;
        }
        Some((
            claim.receipt_id.as_str(),
            claim.attempt_id.as_ref()?.as_str(),
        ))
    }

    pub(in crate::handle) fn assignment_receipt(&self) -> Option<&str> {
        let row = self.claim.as_ref()?;
        row.assignment_id.as_ref().map(|_| row.receipt_id.as_str())
    }

    pub(in crate::handle) fn attempt_guard(
        &self,
    ) -> Result<Arc<dyn Fn() -> bool + Send + Sync>, &'static str> {
        let row = self.claim.clone().ok_or(CHANGED)?;
        let pool = Arc::downgrade(&self.pool);
        let revoked = Arc::clone(&self.revoked);
        Ok(Arc::new(move || {
            if revoked.load(Ordering::Acquire) {
                return false;
            }
            let Some(pool) = pool.upgrade() else {
                return false;
            };
            if !pool.has_execution_authority() {
                return false;
            }
            let Ok(store) = pool.ensure_store() else {
                return false;
            };
            let Ok(Some(current)) = store.get_intake(&row.receipt_id) else {
                return false;
            };
            let Ok(ctrl) = store.get_session_control_state(
                &row.root_session_id,
                &row.scope_key,
            ) else {
                return false;
            };
            current.status == IntakeStatus::Running
                && current.attempt_id == row.attempt_id
                && current.goal_rev == row.goal_rev
                && current.auth_epoch == row.auth_epoch
                && current.stop_epoch == row.stop_epoch
                && ctrl.auth_epoch == row.auth_epoch
                && ctrl.stop_epoch == row.stop_epoch
                && current.assigned_slot == row.assigned_slot
                && current.root_session_id == row.root_session_id
                && current.scope_key == row.scope_key
                && current.session_id == row.session_id
                && current.submission_id == row.submission_id
                && current
                    .lease_until_ms
                    .is_some_and(|end| end > current_timestamp_i64())
                && !revoked.load(Ordering::Acquire)
        }))
    }

    pub(in crate::handle) fn start_heartbeat(
        &mut self,
        runtime: &tokio::runtime::Handle,
        state: &HostState,
        lease_ms: u64,
    ) {
        let Some(row) = self.claim.clone() else {
            return;
        };
        let Some(attempt_id) = row.attempt_id.clone() else {
            return;
        };
        let read = state.work_read_lease(attempt_id.as_str());
        let pool = Arc::downgrade(&self.pool);
        self.heartbeat = Some(runtime.spawn(async move {
            let mut interval = tokio::time::interval(
                std::time::Duration::from_millis((lease_ms / 3).max(20)),
            );
            loop {
                interval.tick().await;
                let Some(pool) = pool.upgrade() else {
                    break;
                };
                let req = IntakeLeaseRenewRequest {
                    receipt_id: row.receipt_id.clone(),
                    attempt_id: attempt_id.clone(),
                    goal_rev: row.goal_rev,
                    auth_epoch: row.auth_epoch,
                    stop_epoch: row.stop_epoch,
                    lease_until_ms: 0,
                    now_ms: 0,
                };
                let result = tokio::task::spawn_blocking(move || {
                    pool.with_execution_lease(|store, lease| {
                        let now = current_timestamp_i64();
                        store.renew_intake_lease(
                            lease,
                            &IntakeLeaseRenewRequest {
                                now_ms: now,
                                lease_until_ms: now.saturating_add(
                                    i64::try_from(lease_ms).unwrap_or(i64::MAX),
                                ),
                                ..req
                            },
                        )
                    })
                })
                .await;
                let renewed = matches!(result, Ok(Ok(_)));
                HostState::observe_work_read_renewal(
                    read.as_deref(),
                    &Ok(renewed),
                );
                if !renewed {
                    break;
                }
            }
        }));
    }

    fn finish_attempt(
        &self,
        status: Option<WorkQueueStatus>,
    ) -> StoreResult<()> {
        let Some(row) = self.claim.as_ref() else {
            return Ok(());
        };
        let attempt_id = row
            .attempt_id
            .clone()
            .ok_or(StoreError::RouterTaskConflict)?;
        self.pool.with_execution_lease(|store, lease| {
            let current = store
                .get_intake(&row.receipt_id)?
                .ok_or(StoreError::RouterTaskConflict)?;
            if current.attempt_id != row.attempt_id
                || current.status.is_terminal()
                || current.assigned_slot != Some(self.slot)
            {
                return Ok(());
            }
            if status == Some(WorkQueueStatus::Queued) && !self.started {
                return store.rollback_unstarted_intake(
                    lease,
                    &row.receipt_id,
                    &attempt_id,
                );
            }
            let terminal_status = match status {
                Some(WorkQueueStatus::Completed) => IntakeStatus::Completed,
                Some(WorkQueueStatus::Failed | WorkQueueStatus::Queued) => {
                    IntakeStatus::Failed
                }
                Some(WorkQueueStatus::Cancelled) => IntakeStatus::Cancelled,
                _ => IntakeStatus::NeedsVerification,
            };
            store.settle_intake(
                lease,
                &IntakeSettleRequest {
                    receipt_id: row.receipt_id.clone(),
                    attempt_id: attempt_id.clone(),
                    goal_rev: row.goal_rev,
                    auth_epoch: row.auth_epoch,
                    stop_epoch: row.stop_epoch,
                    terminal_status,
                    delivery_path: None,
                    delivery_sha256: None,
                    error_summary: None,
                    followup_key: None,
                    now_ms: current_timestamp_i64(),
                },
            )?;
            if status == Some(WorkQueueStatus::Queued)
                && row.assignment_id.is_none()
            {
                store.requeue_failed_work(
                    lease,
                    &row.receipt_id,
                    &attempt_id,
                )?;
            }
            Ok(())
        })
    }

    pub(in crate::handle) fn settle(
        &mut self,
        status: WorkQueueStatus,
    ) -> bool {
        self.finish(Some(status))
    }

    pub(in crate::handle) fn settle_with_workspace(
        &mut self,
        status: WorkQueueStatus,
        workspace: Option<crate::handle::workspace_lock::WorkspaceLease>,
    ) -> bool {
        let settled = self.settle(status);
        if !settled && let Some(lease) = workspace {
            crate::handle::lock(&self.pool.unsettled_workspaces).push(lease);
        }
        settled
    }

    fn finish(&mut self, status: Option<WorkQueueStatus>) -> bool {
        if self.settled {
            return true;
        }
        self.revoked.store(true, Ordering::Release);
        self.revoke_business_write();
        if let Some(heartbeat) = self.heartbeat.take() {
            heartbeat.abort();
        }
        self.settled = true;
        if let Err(err) = self.finish_attempt(status) {
            tracing::error!(target:"flowy.storage",error=%err,"Work settlement not confirmed; retaining slot");
            return false;
        }
        self.pool.release_slot_entry(self.slot, &self.task_id);
        true
    }
}
impl Drop for WorkSlotLease {
    fn drop(&mut self) {
        let status = (!self.started).then_some(WorkQueueStatus::Queued);
        self.finish(status);
    }
}
