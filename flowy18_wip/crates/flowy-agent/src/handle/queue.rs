//! Durable acceptance queue facade, lease heartbeat, autonomous draining, and startup reconciliation.

#[cfg(test)]
use super::AcceptedSubmitHook;
use super::{
    AcceptanceQueue, AcceptedClaim, AcceptedMessage, AcceptedRun, AgentHandle,
    AgentRuntime, AgentUpdate, AgentWorkspace, HashMap, LiveSessionState,
    Ordering, ReceiptState, TurnStatus, lock, now_ms,
};
use flowy_agent_core::{
    DraftTarget, PromptSubmission, SessionOrigin, SessionRole, SessionWorkspace,
};

mod autonomous_drain;
mod bounded_queue;
mod effect_settlement;
#[cfg(test)]
mod queue_tests;
mod retry_backoff;

pub(super) use self::autonomous_drain::{
    push_reconciled_receipt_updates, reconcile_committed_acceptances,
};
pub(super) use self::effect_settlement::ensure_work_effects_settled;

pub(super) fn settle_finished_assignment(
    state: &super::HostState,
    engine: &super::Engine,
    receipt_id: &str,
) -> Result<(), &'static str> {
    if !receipt_id.starts_with("assignment-accepted-") {
        return Ok(());
    }
    let saved = AcceptanceQueue::new(state.root.clone())
        .get(receipt_id)
        .map_err(|_| "notice.session_storage_failed")?
        .ok_or("notice.session_storage_failed")?;
    super::router_tasks::settlement::settle(state, engine, &saved)
}

type PendingAndVisibleAcceptances =
    (Vec<AcceptedMessage>, Vec<(AcceptedMessage, ReceiptState)>);

impl AgentHandle {
    /// Accept a prompt that cannot run yet, and hand back a durable receipt.
    ///
    /// Unlike [`Self::submit_message`], this never answers `agent_busy`. A
    /// message that arrives while a turn is running is still accepted; it only
    /// has to wait. The receipt lives in its own file, so a restart can still
    /// show what was accepted before anything ran it.
    ///
    /// Every newly accepted receipt explicitly stamps [`SessionRole::Router`]
    /// together with the active/pending bound workspace directory in
    /// `draft_target`, so replay never falls back to spawning a legacy
    /// `Standard` session while preserving historical `draft_target == None`
    /// replay compatibility.
    pub fn accept_deferred(
        &self,
        text: &str,
    ) -> Result<AcceptedMessage, &'static str> {
        let active = lock(&self.inner.state.active).clone();
        let hinted = active.and_then(|id| {
            let live = lock(&self.inner.state.live);
            live.get(&id).map(|session| {
                let origin = session.origin.clone();
                let workspace = session
                    .bound_workspace_root()
                    .map(|root| SessionWorkspace { root });
                (id, origin, workspace)
            })
        });
        let (hint, target) = if let Some((id, origin, workspace)) = hinted {
            let normalized_origin = match (&origin, &workspace) {
                (SessionOrigin::Project { project_id }, Some(_)) => {
                    SessionOrigin::Project {
                        project_id: project_id.clone(),
                    }
                }
                (_, Some(_)) => SessionOrigin::Project { project_id: None },
                (SessionOrigin::Project { .. }, None) => {
                    return Err("project.folder_unavailable");
                }
                (SessionOrigin::Home | SessionOrigin::Unknown, None) => {
                    SessionOrigin::Home
                }
            };
            (
                Some(id),
                DraftTarget {
                    origin: normalized_origin,
                    workspace,
                    role: SessionRole::Router,
                },
            )
        } else {
            let origin_for_new =
                lock(&self.inner.state.origin_for_new_sessions).clone();
            let ws_for_new =
                lock(&self.inner.state.workspace_for_new_sessions).clone();
            let (origin, workspace) = match ws_for_new {
                Some(ws) => {
                    let project_id = match origin_for_new {
                        SessionOrigin::Project { project_id } => project_id,
                        _ => (!ws.project_id.trim().is_empty())
                            .then(|| ws.project_id.clone()),
                    };
                    (
                        SessionOrigin::Project { project_id },
                        Some(SessionWorkspace { root: ws.root }),
                    )
                }
                None if matches!(
                    origin_for_new,
                    SessionOrigin::Project { .. }
                ) =>
                {
                    return Err("project.folder_unavailable");
                }
                None => (SessionOrigin::Home, None),
            };
            (
                None,
                DraftTarget {
                    origin,
                    workspace,
                    role: SessionRole::Router,
                },
            )
        };
        self.accept_deferred_inner(
            hint.as_deref(),
            text,
            None,
            false,
            Some(target),
            false,
        )
    }

    /// Durably accept a cold-start empty-draft prompt while preserving the
    /// draft's Project workspace and target role (`SessionRole::Router`), so a
    /// subsequent project switch or app restart before cloud readiness cannot
    /// misroute the prompt into `Home / Standard`.
    pub fn accept_deferred_draft(
        &self,
        text: &str,
        origin: SessionOrigin,
        workspace: Option<AgentWorkspace>,
        role: SessionRole,
    ) -> Result<AcceptedMessage, &'static str> {
        let target = DraftTarget {
            origin,
            workspace: workspace.map(|ws| SessionWorkspace { root: ws.root }),
            role,
        };
        self.accept_deferred_inner(None, text, None, false, Some(target), false)
    }

    /// Durably accept a cold-start structured [`PromptSubmission`] draft while
    /// preserving skills, context references, read-only attachments, workspace,
    /// and target role across queue replay and restarts.
    pub fn accept_deferred_draft_submission(
        &self,
        submission: PromptSubmission,
        origin: SessionOrigin,
        workspace: Option<AgentWorkspace>,
        role: SessionRole,
    ) -> Result<AcceptedMessage, &'static str> {
        let target = DraftTarget {
            origin,
            workspace: workspace.map(|ws| SessionWorkspace { root: ws.root }),
            role,
        };
        let text = submission.text.clone();
        self.accept_deferred_inner(
            None,
            &text,
            Some(submission),
            false,
            Some(target),
            false,
        )
    }

    /// Durably accept a brand-new draft during active cold-start catalog load
    /// before the verified service route arrives. The queued receipt remains
    /// unclaimable until a verified route is applied and is cancelled on any
    /// sign-out / service switch boundary.
    pub fn accept_cold_start_draft_submission(
        &self,
        submission: PromptSubmission,
        origin: SessionOrigin,
        workspace: Option<AgentWorkspace>,
        role: SessionRole,
    ) -> Result<AcceptedMessage, &'static str> {
        let target = DraftTarget {
            origin,
            workspace: workspace.map(|ws| SessionWorkspace { root: ws.root }),
            role,
        };
        let text = submission.text.clone();
        self.accept_deferred_inner(
            None,
            &text,
            Some(submission),
            false,
            Some(target),
            true,
        )
    }

    /// Durably accept a cold-start prompt strictly targeted at an existing
    /// Router conversation (cancels cleanly instead of spawning a Home
    /// fallback if the Router is deleted before readiness).
    pub fn accept_deferred_router(
        &self,
        router_id: &str,
        text: &str,
    ) -> Result<AcceptedMessage, &'static str> {
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        if self.inner.is_session_archived(router_id) {
            return Err("notice.target_archived");
        }
        let target = self.router_default_draft_target(router_id);
        self.accept_deferred_inner(
            Some(router_id),
            text,
            None,
            true,
            target,
            false,
        )
    }

    /// Durably accept a structured [`PromptSubmission`] strictly targeted at an
    /// existing Router conversation.
    pub fn accept_deferred_router_submission(
        &self,
        router_id: &str,
        submission: PromptSubmission,
    ) -> Result<AcceptedMessage, &'static str> {
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        if self.inner.is_session_archived(router_id) {
            return Err("notice.target_archived");
        }
        let target = self.router_default_draft_target(router_id);
        let text = submission.text.clone();
        self.accept_deferred_inner(
            Some(router_id),
            &text,
            Some(submission),
            true,
            target,
            false,
        )
    }

    /// Durably accept a structured [`PromptSubmission`] strictly targeted at an
    /// existing Router conversation while preserving the user's selected
    /// per-turn project or explicit `Home` scope across `catalog_loading` and
    /// restarts (`FIX-02`).
    pub fn accept_deferred_router_submission_with_scope(
        &self,
        router_id: &str,
        submission: PromptSubmission,
        origin: SessionOrigin,
        workspace: Option<AgentWorkspace>,
    ) -> Result<AcceptedMessage, &'static str> {
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        if self.inner.is_session_archived(router_id) {
            return Err("notice.target_archived");
        }
        let target = DraftTarget {
            origin,
            workspace: workspace.map(|ws| SessionWorkspace { root: ws.root }),
            role: SessionRole::Router,
        };
        let text = submission.text.clone();
        self.accept_deferred_inner(
            Some(router_id),
            &text,
            Some(submission),
            true,
            Some(target),
            false,
        )
    }

    fn router_default_draft_target(
        &self,
        router_id: &str,
    ) -> Option<DraftTarget> {
        let (origin, workspace_root) =
            lock(&self.inner.state.live).get(router_id).map(|session| {
                (session.origin.clone(), session.bound_workspace_root())
            })?;
        match origin {
            SessionOrigin::Home => Some(DraftTarget {
                origin: SessionOrigin::Home,
                workspace: None,
                role: SessionRole::Router,
            }),
            SessionOrigin::Project { project_id } => Some(DraftTarget {
                origin: SessionOrigin::Project { project_id },
                workspace: workspace_root.map(|root| SessionWorkspace { root }),
                role: SessionRole::Router,
            }),
            SessionOrigin::Unknown => None,
        }
    }

    fn accept_deferred_inner(
        &self,
        session_hint: Option<&str>,
        text: &str,
        submission: Option<PromptSubmission>,
        strict_target: bool,
        target: Option<DraftTarget>,
        allow_cold_start_draft: bool,
    ) -> Result<AcceptedMessage, &'static str> {
        let text = text.trim();
        let is_empty = submission
            .as_ref()
            .map_or_else(|| text.is_empty(), PromptSubmission::is_empty);
        if is_empty {
            return Err("notice.prompt_empty");
        }
        if self.is_initializing() {
            return Err("library.loading");
        }
        if *lock(&self.inner.state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        self.inner.state.work_pool.ensure_execution_authority()?;
        if let Some(ref draft) = target {
            if let Some(ws) = draft.workspace.as_ref()
                && !matches!(draft.origin, SessionOrigin::Home)
            {
                super::validate_bound_workspace_dir(&ws.root)?;
            } else if matches!(draft.origin, SessionOrigin::Project { .. })
                && draft.workspace.is_none()
            {
                return Err("project.folder_unavailable");
            }
        }
        if let Some(sid) = session_hint {
            self.inner.ensure_session_route_allowed(sid)?;
            self.inner.validate_session_bound_workspace(sid)?;
        } else if !allow_cold_start_draft
            && !self.inner.can_send_new_session_route()
        {
            return Err("notice.route_identity_unverified");
        }
        let queue = AcceptanceQueue::new(self.inner.state.root.clone());
        let receipt = match submission {
            Some(structured) => queue.accept_with_submission(
                session_hint,
                structured,
                strict_target,
                target,
                now_ms(),
            ),
            None => queue.accept_with_target(
                session_hint,
                text,
                strict_target,
                target,
                None,
                now_ms(),
            ),
        }
        .map_err(|_| {
            self.inner.state.report_storage_error();
            "notice.session_storage_failed"
        })?;
        let root_session_id = session_hint.map(|id| self.root_session_id(id));
        tracing::info!(
            target: "flowy.acceptance",
            event = "accepted",
            receipt_id = %receipt.id,
            session_id = session_hint.unwrap_or(""),
            root_session_id = root_session_id.as_deref().unwrap_or(""),
            "accepted prompt into durable queue"
        );
        self.inner.state.push_update(AgentUpdate::Receipt {
            id: receipt.id.clone(),
            state: ReceiptState::Queued,
        });
        if self.inner.state.autonomous_drain.load(Ordering::Acquire) {
            self.inner.kick_autonomous_drain();
        }
        Ok(receipt)
    }

    /// Receipts accepted but not picked up yet, oldest first.
    #[must_use]
    pub fn pending_acceptances(&self) -> Vec<AcceptedMessage> {
        AcceptanceQueue::new(self.inner.state.root.clone())
            .pending()
            .unwrap_or_default()
    }

    /// All receipts that are neither `Completed` nor `Cancelled` (including
    /// `Queued`, `Running`, `Retrying` in backoff, `Quarantined`, and `Dead`),
    /// sorted by `created_at_ms` ascending.
    #[must_use]
    pub fn visible_acceptances(&self) -> Vec<(AcceptedMessage, ReceiptState)> {
        AcceptanceQueue::new(self.inner.state.root.clone())
            .visible()
            .unwrap_or_default()
    }

    /// Both claimable pending receipts and all non-terminal visible receipts
    /// evaluated against a single clock snapshot, sorted by `created_at_ms`
    /// ascending.
    #[must_use]
    pub fn pending_and_visible_acceptances(
        &self,
    ) -> PendingAndVisibleAcceptances {
        AcceptanceQueue::new(self.inner.state.root.clone())
            .pending_and_visible_at(now_ms())
            .unwrap_or_default()
    }

    /// Look up any accepted receipt by id across all lifecycle states
    /// (`Queued`, `Running`, `Retrying`, `Completed`, `Cancelled`,
    /// `Quarantined`, `Dead`).
    #[must_use]
    pub fn receipt_by_id(&self, id: &str) -> Option<AcceptedMessage> {
        AcceptanceQueue::new(self.inner.state.root.clone())
            .get(id)
            .ok()
            .flatten()
    }

    /// Current lifecycle state of receipt `id`, if it exists in the journal.
    #[must_use]
    pub fn receipt_state(&self, id: &str) -> Option<ReceiptState> {
        self.receipt_by_id(id)
            .map(|receipt| receipt.state_at(now_ms()))
    }

    /// Cross-verifies whether `receipt` (for example from `visible_receipts`)
    /// strictly belongs to `(root_session_id, work_id, req_id)` and optional
    /// `receipt_id`, rejecting cross-root, cross-worker, and mismatched
    /// request receipts fail-closed.
    #[must_use]
    pub fn matches_work_revision_receipt(
        &self,
        receipt: &AcceptedMessage,
        root_session_id: &str,
        work_id: &str,
        req_id: &str,
        receipt_id: Option<&str>,
    ) -> bool {
        let root_id = root_session_id.trim();
        let work_id = work_id.trim();
        let req_id = req_id.trim();
        let expected_receipt_id = match receipt_id {
            Some(raw_rid) => {
                let rid = raw_rid.trim();
                if rid.is_empty() {
                    return false;
                }
                Some(rid)
            }
            None => None,
        };
        if !matches_work_revision_receipt_fields(
            receipt,
            root_id,
            work_id,
            req_id,
            expected_receipt_id,
        ) {
            return false;
        }
        let ownership = self.inner.worker_ownership(root_id, work_id);
        ownership_allows_receipt(ownership, receipt, root_id)
    }

    /// Bounded, cross-verified lookup of a Work revision receipt's lifecycle
    /// state scoped strictly to `(root_session_id, work_id, req_id)` and an
    /// optional concrete `receipt_id`.
    ///
    /// Reuses [`AcceptanceQueue::get`] when `receipt_id` is supplied and
    /// [`AcceptanceQueue::find_by_dispatch_identity`] (with a bounded in-memory
    /// cancelled-receipt fallback via [`AcceptanceQueue::get`]) otherwise.
    /// Never scans the full acceptance journal and never hides storage read
    /// failures behind defaults.
    pub fn work_revision_receipt_state(
        &self,
        root_session_id: &str,
        work_id: &str,
        req_id: &str,
        receipt_id: Option<&str>,
    ) -> Result<Option<(String, ReceiptState)>, &'static str> {
        let root_id = root_session_id.trim();
        let work_id = work_id.trim();
        let req_id = req_id.trim();
        if root_id.is_empty()
            || work_id.is_empty()
            || req_id.is_empty()
            || work_id == root_id
        {
            return Ok(None);
        }
        let ownership = self.inner.worker_ownership(root_id, work_id);
        if ownership == WorkerOwnership::Foreign {
            return Ok(None);
        }
        let queue = AcceptanceQueue::new(self.inner.state.root.clone());
        if let Some(raw_rid) = receipt_id {
            let rid = raw_rid.trim();
            if rid.is_empty() {
                return Ok(None);
            }
            let receipt = queue.get(rid).map_err(|err| {
                tracing::warn!(
                    target: "flowy.storage",
                    root_session_id = root_id,
                    work_id,
                    req_id,
                    receipt_id = rid,
                    error = %err,
                    "bounded work revision receipt lookup by id failed"
                );
                "notice.session_storage_failed"
            })?;
            return Ok(receipt
                .filter(|item| {
                    matches_work_revision_receipt_with_ownership(
                        item,
                        root_id,
                        work_id,
                        req_id,
                        Some(rid),
                        ownership,
                    )
                })
                .map(|item| {
                    let state = item.state_at(now_ms());
                    (item.id, state)
                }));
        }

        let dispatch_identity = format!("req:{req_id}");
        if let Some(receipt) = queue
            .find_by_dispatch_identity(
                root_id,
                Some(&dispatch_identity),
                Some(req_id),
            )
            .map_err(|err| {
                tracing::warn!(
                    target: "flowy.storage",
                    root_session_id = root_id,
                    work_id,
                    req_id,
                    error = %err,
                    "bounded work revision receipt lookup by dispatch identity failed"
                );
                "notice.session_storage_failed"
            })?
            && matches_work_revision_receipt_with_ownership(
                &receipt, root_id, work_id, req_id, None, ownership,
            )
        {
            let state = receipt.state_at(now_ms());
            return Ok(Some((receipt.id, state)));
        }

        if ownership == WorkerOwnership::Owned
            && let Some(receipt) = queue
                .find_by_dispatch_identity(
                    work_id,
                    Some(&dispatch_identity),
                    Some(req_id),
                )
                .map_err(|err| {
                    tracing::warn!(
                        target: "flowy.storage",
                        root_session_id = root_id,
                        work_id,
                        req_id,
                        error = %err,
                        "bounded legacy work revision receipt lookup failed"
                    );
                    "notice.session_storage_failed"
                })?
            && receipt.router_session_id.is_none()
            && matches_work_revision_receipt_with_ownership(
                &receipt, root_id, work_id, req_id, None, ownership,
            )
        {
            let state = receipt.state_at(now_ms());
            return Ok(Some((receipt.id, state)));
        }

        // `find_by_dispatch_identity` excludes `status = 'cancelled'`; consult
        // bounded in-memory dispatch/correction indices so a cancelled revision
        // receipt can still be fetched by exact id without scanning the journal.
        if let Some(indexed_rid) = self
            .inner
            .indexed_revision_receipt_id(root_id, work_id, req_id)
            && let Some(receipt) = queue.get(&indexed_rid).map_err(|err| {
                tracing::warn!(
                    target: "flowy.storage",
                    root_session_id = root_id,
                    work_id,
                    req_id,
                    receipt_id = %indexed_rid,
                    error = %err,
                    "bounded indexed work revision receipt lookup failed"
                );
                "notice.session_storage_failed"
            })?
            && matches_work_revision_receipt_with_ownership(
                &receipt,
                root_id,
                work_id,
                req_id,
                Some(&indexed_rid),
                ownership,
            )
        {
            let state = receipt.state_at(now_ms());
            return Ok(Some((receipt.id, state)));
        }

        Ok(None)
    }

    /// Claim and start the oldest accepted receipt, if any.
    ///
    /// Reconciles any previously bound receipt whose engine turn already
    /// committed on disk before claiming new work, binds `(session_id,
    /// submission_id)` fail-closed before execution, and submits directly to
    /// the bound session without mutating the UI's active selection.
    pub fn run_accepted_once(
        &self,
    ) -> Result<Option<AcceptedRun>, &'static str> {
        self.inner.run_accepted_once()
    }

    #[cfg(test)]
    pub(crate) fn set_accepted_lease_ms_for_test(&self, lease_ms: u64) {
        self.inner
            .state
            .accepted_lease_ms
            .store(lease_ms, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_accepted_release_base_ms_for_test(&self, base_ms: u64) {
        self.inner
            .state
            .accepted_release_base_ms
            .store(base_ms, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn set_before_accepted_bind_hook(
        &self,
        hook: Option<AcceptedSubmitHook>,
    ) {
        *lock(&self.inner.state.before_accepted_bind_hook) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_before_accepted_submit_hook(
        &self,
        hook: Option<AcceptedSubmitHook>,
    ) {
        *lock(&self.inner.state.before_accepted_submit_hook) = hook;
    }

    /// Finish the receipt started by [`Self::run_accepted_once`].
    ///
    /// Returns `true` when the retry budget was exhausted and the receipt was
    /// buried instead of released.
    pub fn finish_accepted(
        &self,
        completed: bool,
    ) -> Result<bool, &'static str> {
        self.inner.finish_accepted(completed)
    }

    /// Enable or disable kernel-owned autonomous queue draining on the host
    /// Tokio runtime (no UI polling required). Defaults to `false` so legacy
    /// caller-driven loops remain deterministic.
    pub fn set_autonomous_drain(&self, enabled: bool) {
        self.inner
            .state
            .autonomous_drain
            .store(enabled, Ordering::Release);
        if enabled {
            self.inner.schedule_pending_router_followups();
            self.inner.kick_autonomous_drain();
        }
    }

    #[must_use]
    pub fn autonomous_drain(&self) -> bool {
        self.inner.state.autonomous_drain.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn has_active_claim(&self) -> bool {
        self.inner.has_active_claim()
    }

    /// Number of durable acceptance receipts currently claimed and executing.
    #[must_use]
    pub fn active_claim_count(&self) -> usize {
        self.inner.active_claim_count()
    }

    /// Sorted session IDs currently owned by active acceptance claims.
    #[must_use]
    pub fn active_claimed_session_ids(&self) -> Vec<String> {
        self.inner.active_claimed_session_ids()
    }

    /// Configured concurrency ceiling for simultaneous acceptance runs.
    #[must_use]
    pub fn max_concurrent_works(&self) -> usize {
        self.inner.max_concurrent_works()
    }

    #[cfg(test)]
    pub(crate) fn set_max_concurrent_works_for_test(&self, limit: usize) {
        self.inner
            .state
            .max_concurrent_works
            .store(limit.max(1), Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn set_memory_pressure_probe_for_test(
        &self,
        probe: std::sync::Arc<dyn super::work::MemoryPressureProbe>,
    ) {
        self.inner.state.work_pool.set_memory_probe(probe);
    }

    /// Re-attaches the live OS `HostMemoryPressureProbe` in tests that
    /// explicitly opt into real host memory telemetry.
    #[cfg(any(test, feature = "test-support"))]
    pub fn use_host_memory_pressure_probe_for_test(&self) {
        self.inner.state.work_pool.use_host_memory_probe();
    }

    #[cfg(test)]
    pub(super) fn work_pool(
        &self,
    ) -> &std::sync::Arc<super::work::WorkPoolCoordinator> {
        &self.inner.state.work_pool
    }

    /// Status of the primary session that owns an active receipt claim,
    /// independent of whichever session the user is currently viewing.
    #[must_use]
    pub fn claimed_session_status(&self) -> Option<TurnStatus> {
        let live = lock(&self.inner.state.live);
        let claim = {
            let claims = lock(&self.inner.state.active_claims);
            select_primary_claim_locked(&live, &claims)
        }?;
        live.get(&claim.session_id)
            .map(|session| session.status.clone())
    }

    /// The attempt number of the primary receipt currently claimed, if any.
    #[must_use]
    pub fn accepted_attempts(&self) -> Option<u32> {
        self.inner.primary_claim().map(|claim| claim.attempts)
    }
}

impl AgentRuntime {
    fn has_active_claim(&self) -> bool {
        !lock(&self.state.active_claims).is_empty()
    }

    fn active_claim_count(&self) -> usize {
        lock(&self.state.active_claims).len()
    }

    fn active_claimed_session_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = lock(&self.state.active_claims)
            .values()
            .map(|claim| claim.session_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub(super) fn max_concurrent_works(&self) -> usize {
        let configured = self
            .state
            .max_concurrent_works
            .load(Ordering::Acquire)
            .max(1);
        self.state.work_pool.effective_concurrency_limit(configured)
    }

    fn primary_claim(&self) -> Option<AcceptedClaim> {
        // Lock order: `live` -> leaf lock `active_claims`.
        let live = lock(&self.state.live);
        let claims = lock(&self.state.active_claims);
        select_primary_claim_locked(&live, &claims)
    }

    fn worker_ownership(
        &self,
        root_id: &str,
        work_id: &str,
    ) -> WorkerOwnership {
        if work_id == root_id {
            return WorkerOwnership::Foreign;
        }
        if let Some(engine) = lock(&self.engine).clone()
            && let Some((role, session_root)) = engine
                .with_session(work_id, |rec| {
                    (rec.role, rec.root_session_id.clone())
                })
        {
            return if role == SessionRole::Worker
                && session_root.as_deref() == Some(root_id)
            {
                WorkerOwnership::Owned
            } else {
                WorkerOwnership::Foreign
            };
        }
        let live_info = lock(&self.state.live)
            .get(work_id)
            .map(|session| (session.role, session.root_session_id.clone()));
        match live_info {
            Some((SessionRole::Worker, Some(session_root)))
                if session_root == root_id =>
            {
                WorkerOwnership::Owned
            }
            Some(_) => WorkerOwnership::Foreign,
            None => WorkerOwnership::Missing,
        }
    }

    fn indexed_revision_receipt_id(
        &self,
        root_id: &str,
        work_id: &str,
        req_id: &str,
    ) -> Option<String> {
        let engine = lock(&self.engine).clone()?;
        if let Some(record) = engine.lookup_dispatch_request(root_id, req_id)
            && record.worker_id == work_id
            && !record.receipt_id.trim().is_empty()
        {
            return Some(record.receipt_id);
        }
        engine
            .with_session(work_id, |worker| {
                if worker.role != SessionRole::Worker
                    || worker.root_session_id.as_deref() != Some(root_id)
                {
                    return None;
                }
                worker
                    .revision_ledger
                    .iter()
                    .rev()
                    .find(|entry| entry.correction_id == req_id)
                    .and_then(|entry| entry.receipt_id.clone())
                    .filter(|rid| !rid.trim().is_empty())
            })
            .flatten()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerOwnership {
    Owned,
    Foreign,
    Missing,
}

fn ownership_allows_receipt(
    ownership: WorkerOwnership,
    receipt: &AcceptedMessage,
    root_id: &str,
) -> bool {
    match ownership {
        WorkerOwnership::Foreign => false,
        WorkerOwnership::Owned => true,
        WorkerOwnership::Missing => {
            receipt.router_session_id.as_deref() == Some(root_id)
        }
    }
}

fn matches_work_revision_receipt_fields(
    receipt: &AcceptedMessage,
    root_id: &str,
    work_id: &str,
    req_id: &str,
    expected_receipt_id: Option<&str>,
) -> bool {
    if root_id.is_empty()
        || work_id.is_empty()
        || req_id.is_empty()
        || work_id == root_id
        || receipt.assignment_id.is_some()
    {
        return false;
    }
    if let Some(rid) = expected_receipt_id
        && (rid.is_empty() || receipt.id != rid)
    {
        return false;
    }
    let target_worker = receipt
        .target_session_id
        .as_deref()
        .or(receipt.session_hint.as_deref());
    if target_worker != Some(work_id) {
        return false;
    }
    if receipt
        .session_hint
        .as_deref()
        .is_some_and(|hint| hint != work_id)
    {
        return false;
    }
    if receipt
        .router_session_id
        .as_deref()
        .is_some_and(|router| router != root_id)
    {
        return false;
    }
    let expected_identity = format!("req:{req_id}");
    let req_matches = receipt.dispatch_request_id.as_deref() == Some(req_id);
    let identity_matches = receipt.dispatch_identity.as_deref()
        == Some(expected_identity.as_str());
    if !(req_matches || identity_matches) {
        return false;
    }
    if receipt
        .dispatch_request_id
        .as_deref()
        .is_some_and(|id| id != req_id)
    {
        return false;
    }
    if receipt
        .dispatch_identity
        .as_deref()
        .is_some_and(|id| id != expected_identity.as_str())
    {
        return false;
    }
    true
}

fn matches_work_revision_receipt_with_ownership(
    receipt: &AcceptedMessage,
    root_id: &str,
    work_id: &str,
    req_id: &str,
    expected_receipt_id: Option<&str>,
    ownership: WorkerOwnership,
) -> bool {
    ownership_allows_receipt(ownership, receipt, root_id)
        && matches_work_revision_receipt_fields(
            receipt,
            root_id,
            work_id,
            req_id,
            expected_receipt_id,
        )
}

fn select_primary_claim_locked(
    live: &HashMap<String, LiveSessionState>,
    claims: &HashMap<String, AcceptedClaim>,
) -> Option<AcceptedClaim> {
    if claims.is_empty() {
        return None;
    }
    claims
        .values()
        .filter(|claim| {
            live.get(&claim.session_id)
                .is_none_or(|session| !session.status.is_busy())
        })
        .min_by(|a, b| a.receipt_id.cmp(&b.receipt_id))
        .or_else(|| {
            claims
                .values()
                .min_by(|a, b| a.receipt_id.cmp(&b.receipt_id))
        })
        .cloned()
}
