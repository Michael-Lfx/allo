//! Public stop, cancel, revise, stop-target snapshot, and graceful shutdown entrypoints.

use flowy_agent_core::SessionRole;

use super::ReapTarget;
use crate::handle::router::{DispatchWorkResult, StopWorkResult};
use crate::handle::{
    AgentHandle, BTreeSet, CancelOutcome, Ordering, ReceiptState, TaskTarget,
    TurnStatus, lock, persist_index,
};

impl AgentHandle {
    /// Stop ONLY the Router's active reply without cancelling any child Workers.
    pub fn stop_router_reply(
        &self,
        router_id: &str,
    ) -> Result<StopWorkResult, &'static str> {
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        let outcome = self
            .inner
            .cancel_task(TaskTarget::Session(router_id.to_owned()))?;
        let status = self.session_status(router_id).key().to_owned();
        let outcome_str = match outcome {
            CancelOutcome::Cancelled => {
                if self.session_status(router_id) == TurnStatus::Stopping {
                    "stopping"
                } else {
                    "cancelled"
                }
            }
            CancelOutcome::AlreadySettled => "already_settled",
            CancelOutcome::FinalizingNotCancellable => {
                "finalizing_not_cancellable"
            }
        }
        .to_owned();
        Ok(StopWorkResult {
            work_id: router_id.to_owned(),
            outcome: outcome_str,
            status,
            cancelled_receipt_ids: Vec::new(),
            committed_artifact_ids: Vec::new(),
        })
    }

    /// Cancel one owned child Worker across all states (Queued, Running,
    /// `WaitingForUser`, Finalizing, or terminal).
    pub fn cancel_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
    ) -> Result<StopWorkResult, &'static str> {
        self.inner.cancel_work(root_session_id, worker_id)
    }

    pub fn revise_opus_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
        revision_brief: &str,
        request_id: &str,
    ) -> Result<DispatchWorkResult, &'static str> {
        if !self.creation_enabled() || !self.is_opus_session(root_session_id) {
            return Err("creation.opus_missing");
        }
        self.revise_work(root_session_id, worker_id, revision_brief, request_id)
    }

    /// Idempotently revise an owned child Worker: cancels queued/running work,
    /// waits for old turn settlement, preserves immutable environment/access
    /// mode, and enqueues strictly one new strict receipt.
    pub fn revise_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
        revision_brief: &str,
        request_id: &str,
    ) -> Result<DispatchWorkResult, &'static str> {
        let req_id = request_id.trim();
        if req_id.is_empty() {
            return Err("INVALID_ARGS");
        }
        self.inner.revise_work(
            root_session_id,
            worker_id,
            revision_brief,
            Some(req_id),
        )
    }

    /// Strongly-typed task cancellation decoupled from whichever session the
    /// UI is currently viewing. Never reads `active`.
    pub fn cancel_task(
        &self,
        target: TaskTarget,
    ) -> Result<CancelOutcome, &'static str> {
        self.inner.cancel_task(target)
    }

    /// Snapshot of every active, queued, retrying, or approval-waiting stop
    /// target belonging to `root_session_id` (Router reply + child Workers + queued receipts).
    #[must_use]
    pub fn session_stop_targets(
        &self,
        root_session_id: &str,
    ) -> Vec<crate::handle::StopTarget> {
        let children = if self.inner.session_role(root_session_id)
            == SessionRole::Router
        {
            self.child_works(root_session_id)
        } else {
            Vec::new()
        };
        self.stop_targets_from_snapshot(
            root_session_id,
            &children,
            &self.visible_acceptances(),
        )
    }

    /// Project controls from the UI's work and receipt snapshots without
    /// opening the acceptance journal during paint. Commands must still use
    /// `session_stop_targets` to revalidate the current set.
    #[must_use]
    pub fn stop_targets_from_snapshot(
        &self,
        root_session_id: &str,
        children: &[crate::ChildWorkSummary],
        visible: &[(crate::AcceptedMessage, ReceiptState)],
    ) -> Vec<crate::handle::StopTarget> {
        let mut targets = Vec::new();
        let role = self.inner.session_role(root_session_id);
        if let Some(root) = lock(&self.inner.state.live).get(root_session_id)
            && root.status.is_busy()
        {
            let label = if root.role == SessionRole::Worker {
                String::new()
            } else {
                root.title.trim().to_owned()
            };
            targets.push(crate::handle::StopTarget {
                target: TaskTarget::Session(root_session_id.to_owned()),
                label,
                status_key: root.status.key(),
                stopping: matches!(root.status, TurnStatus::Stopping),
                is_root: true,
            });
        }
        let mut covered_sessions = std::collections::BTreeSet::new();
        if role == SessionRole::Router {
            for work in children {
                covered_sessions.insert(work.work_id.as_str());
                if matches!(
                    work.state,
                    crate::handle::router::ChildWorkState::Queued
                        | crate::handle::router::ChildWorkState::Retrying
                        | crate::handle::router::ChildWorkState::Running
                        | crate::handle::router::ChildWorkState::Verifying
                        | crate::handle::router::ChildWorkState::AwaitingApproval
                        | crate::handle::router::ChildWorkState::Stopping
                ) {
                    let status_key = match work.state {
                        crate::handle::router::ChildWorkState::Queued => {
                            "chat.bg_work_queued"
                        }
                        crate::handle::router::ChildWorkState::Retrying => {
                            "board.receipt_retrying"
                        }
                        crate::handle::router::ChildWorkState::AwaitingApproval => {
                            "board.state_needs_approval"
                        }
                        crate::handle::router::ChildWorkState::Stopping => {
                            "chat.status_stopping"
                        }
                        _ => "chat.bg_task_running",
                    };
                    let label = if work.title.trim().is_empty() {
                        work.work_id.clone()
                    } else {
                        work.title.clone()
                    };
                    targets.push(crate::handle::StopTarget {
                        target: TaskTarget::Session(work.work_id.clone()),
                        label,
                        status_key,
                        stopping: work.state
                            == crate::handle::router::ChildWorkState::Stopping,
                        is_root: false,
                    });
                }
            }
        }
        if !visible.is_empty() {
            let active_receipts: BTreeSet<_> =
                lock(&self.inner.state.active_claims)
                    .keys()
                    .cloned()
                    .collect();
            for (receipt, rstate) in visible {
                if !matches!(
                    rstate,
                    ReceiptState::Queued
                        | ReceiptState::Running
                        | ReceiptState::Retrying
                ) {
                    continue;
                }
                if active_receipts.contains(&receipt.id) {
                    continue;
                }
                let belongs_to_root = receipt.router_session_id.as_deref()
                    == Some(root_session_id)
                    || receipt
                        .target_session_id
                        .as_deref()
                        .or(receipt.session_hint.as_deref())
                        == Some(root_session_id);
                let bound_to_covered_worker = receipt
                    .target_session_id
                    .as_deref()
                    .or(receipt.session_hint.as_deref())
                    .is_some_and(|sid| {
                        sid != root_session_id && covered_sessions.contains(sid)
                    });
                if belongs_to_root && !bound_to_covered_worker {
                    let status_key = match rstate {
                        ReceiptState::Retrying => "board.receipt_retrying",
                        ReceiptState::Running => "chat.bg_task_running",
                        _ => "chat.bg_work_queued",
                    };
                    targets.push(crate::handle::StopTarget {
                        target: TaskTarget::Receipt(receipt.id.clone()),
                        label: receipt.text.clone(),
                        status_key,
                        stopping: false,
                        is_root: false,
                    });
                }
            }
        }
        targets
    }

    /// Explicitly stop every cancellable task in conversation `root_session_id`.
    pub fn stop_all_in_conversation(
        &self,
        root_session_id: &str,
    ) -> Result<usize, &'static str> {
        let pool = &self.inner.state.work_pool;
        let (generation, workers) = pool.freeze_root(root_session_id);
        self.inner.revoke_worker_writes(&workers);
        let targets = self.session_stop_targets(root_session_id);
        // The local ban stays in force on every persistence failure.
        let mut failed = pool
            .with_execution_lease(|store, lease| {
                let now =
                    i64::try_from(crate::handle::now_ms()).unwrap_or(i64::MAX);
                let snapshot = store.query_intake_after_restart(now)?;
                let scopes = snapshot
                    .active_or_pending
                    .into_iter()
                    .chain(snapshot.expired_leases)
                    .filter(|r| {
                        r.kind == flowy_agent_store::IntakeKind::Work
                            && r.root_session_id == root_session_id
                    })
                    .map(|r| r.scope_key)
                    .collect::<BTreeSet<_>>();
                for scope in scopes {
                    store.persist_stop_scope(
                        lease,
                        root_session_id,
                        &scope,
                        now,
                    )?;
                }
                Ok(())
            })
            .is_err();
        let mut count = 0_usize;
        for entry in targets {
            if entry.is_root
                && self.inner.session_role(root_session_id)
                    == SessionRole::Router
            {
                if self.stop_router_reply(root_session_id).is_ok() {
                    count += 1;
                } else {
                    failed = true;
                }
            } else {
                match entry.target {
                    TaskTarget::Session(sid)
                        if self.inner.session_role(&sid)
                            == SessionRole::Worker =>
                    {
                        if self.cancel_work(root_session_id, &sid).is_ok() {
                            count += 1;
                        } else {
                            failed = true;
                        }
                    }
                    other => {
                        if self.cancel_task(other).is_ok() {
                            count += 1;
                        } else {
                            failed = true;
                        }
                    }
                }
            }
        }
        if failed {
            self.inner.state.report_storage_error();
            return Err("notice.session_storage_failed");
        }
        pool.thaw_root(root_session_id, generation);
        Ok(count)
    }

    /// Optional graceful-close hint: pauses autonomous draining, cancels
    /// cancellable busy turns (preserving and waiting briefly for finalizing
    /// deliveries), flushes the UI index before and after reaping, and returns
    /// within the bounded timeout. Crash correctness never depends on calling
    /// this.
    pub fn prepare_shutdown(&self) {
        self.prepare_shutdown_with_timeout(std::time::Duration::from_secs(2));
    }

    /// Bounded variant of [`Self::prepare_shutdown`] so UI frameworks with
    /// strict quit deadlines can align the grace wait without losing the
    /// initial `persist_index` flush.
    pub fn prepare_shutdown_with_timeout(&self, timeout: std::time::Duration) {
        self.inner
            .state
            .shutdown_requested
            .store(true, Ordering::Release);
        self.inner
            .state
            .autonomous_drain
            .store(false, Ordering::Release);
        self.inner.state.drain_cancel.cancel();
        let workers = self.inner.state.work_pool.revoke_slots(None, None, None);
        self.inner.revoke_worker_writes(&workers);
        // Persist immediately so index updates survive even if the host exits
        // before child-process reaping completes.
        let _ = persist_index(&self.inner.state);
        let mut to_wait: BTreeSet<String> =
            self.busy_session_ids().into_iter().collect();
        let engine = lock(&self.inner.engine).clone();
        if let Some(engine) = &engine {
            for active_id in engine.active_session_ids() {
                to_wait.insert(active_id);
            }
        }
        let mut wait_list = Vec::new();
        for session_id in to_wait {
            if !self.inner.is_session_busy_or_active(&session_id)
                && self.inner.is_session_waiting_for_user(&session_id)
            {
                continue;
            }
            match self.cancel_task(TaskTarget::Session(session_id.clone())) {
                Ok(
                    CancelOutcome::Cancelled
                    | CancelOutcome::FinalizingNotCancellable,
                ) => {
                    // Wait for both cancelled turns reaping child processes AND
                    // finalizing deliveries finishing their atomic commit.
                    wait_list.push(session_id);
                }
                Ok(CancelOutcome::AlreadySettled) => {
                    // May still be reaping after an earlier cancel.
                    if engine
                        .as_ref()
                        .is_some_and(|eng| eng.is_active(&session_id))
                    {
                        wait_list.push(session_id);
                    }
                }
                Err(_) => {}
            }
        }
        let mut all_idle = true;
        if !wait_list.is_empty()
            && !timeout.is_zero()
            && let Some(engine) = &engine
        {
            let deadline = std::time::Instant::now() + timeout;
            for session_id in wait_list {
                let remaining = deadline
                    .saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    all_idle = false;
                    break;
                }
                if !engine.wait_until_idle(&session_id, remaining) {
                    all_idle = false;
                }
            }
        } else if !wait_list.is_empty() {
            all_idle = false;
        }
        let _ = persist_index(&self.inner.state);
        let engine_idle = engine
            .as_ref()
            .is_none_or(|eng| eng.active_session_ids().is_empty());
        if all_idle
            && engine_idle
            && self.inner.state.work_pool.can_mark_clean_exit()
        {
            if let Err(err) =
                self.inner.state.work_pool.mark_execution_clean_exit()
            {
                tracing::warn!(
                    target: "flowy.storage",
                    error = %err,
                    "failed to mark host execution clean_exit during graceful shutdown"
                );
            }
        } else {
            // Active turns did not settle within the grace window: block any
            // new admissions or re-acquisitions on residual handles, while
            // keeping `<db>-exec.lock` held and SQLite state `'active'` until
            // RuntimeOwner drops or the process exits.
            self.inner
                .state
                .work_pool
                .revoke_execution_authority_without_unlocking();
        }
    }

    pub fn stop(&self) {
        let reap_wait = {
            let _dispatch = lock(&self.inner.state.dispatch);
            self.stop_locked()
        };
        self.inner.await_fast_cancel_settle(reap_wait);
    }

    pub fn stop_if_active(&self, expected: Option<&str>) {
        let reap_wait = {
            let _dispatch = lock(&self.inner.state.dispatch);
            if lock(&self.inner.state.active).as_deref() == expected {
                self.stop_locked()
            } else {
                None
            }
        };
        self.inner.await_fast_cancel_settle(reap_wait);
    }

    fn stop_locked(&self) -> Option<ReapTarget> {
        let id = lock(&self.inner.state.active).clone()?;
        self.inner
            .cancel_session_locked(&id)
            .ok()
            .and_then(|(_, wait)| wait)
    }
}
