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
