//! Router and legacy Standard submission entrypoints, follow-up cancellation, and test fault hooks.

#[cfg(any(test, feature = "test-support"))]
mod submission_fixtures;

#[cfg(any(test, feature = "test-support"))]
use flowy_agent_core::BranchHeartbeat;
use flowy_agent_core::{
    Engine, PendingRouterFollowup, PromptSubmission, SessionOrigin,
    SessionRole, TurnScope, WorkAccessMode,
};

use crate::index::AgentWorkspace;
#[cfg(any(test, feature = "test-support"))]
use crate::projection::TurnStatus;

#[cfg(any(test, feature = "test-support"))]
use super::SubmissionSelection;
use super::observer::persist_index;
use super::router::space_state;
use super::sessions::{
    validate_bound_workspace_dir, validate_turn_scope,
    verify_followup_turn_scope,
};
use super::{
    AgentHandle, AgentRuntime, AgentUpdate, FollowupScopeStatus,
    PrimaryRouterStatus, lock, log_storage_io_error, now_ms, submit,
    work_events,
};
#[cfg(test)]
use super::{WorkerFaultHook, attention};

impl AgentHandle {
    /// Durable session role (`Standard`, `Router`, or `Worker`).
    #[must_use]
    pub fn session_role(&self, session_id: &str) -> SessionRole {
        self.inner.session_role(session_id)
    }

    /// Durable FIFO user follow-ups currently queued on a Router session.
    #[must_use]
    pub fn pending_router_followups(
        &self,
        router_id: &str,
    ) -> Vec<PendingRouterFollowup> {
        let engine = lock(&self.inner.engine).clone();
        engine.map_or_default(|eng| eng.pending_router_followups(router_id))
    }

    /// Atomically cancels one queued Router follow-up under the `dispatch`
    /// mutex so a concurrent inbox flush cannot dispatch it after removal.
    /// Returns `Ok(Some(removed))` when the item was still queued and removed,
    /// or `Ok(None)` if it had already been dispatched or cancelled.
    pub fn cancel_router_followup(
        &self,
        router_id: &str,
        submission_id: &str,
    ) -> Result<Option<PendingRouterFollowup>, &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        if *lock(&self.inner.state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let removed = engine
            .remove_router_followup(router_id, submission_id)
            .map_err(|error| {
            if let flowy_agent_core::RunError::Storage(io_err) = error {
                log_storage_io_error(
                    "cancel router follow-up",
                    &flowy_agent_core::SessionIndex::path(
                        &self.inner.state.root,
                    ),
                    &io_err,
                );
            }
            self.inner.state.report_storage_error();
            "notice.session_storage_failed"
        })?;
        if removed.is_some() {
            space_state::remove_turn_workspace_scope(
                &self.inner.state.root,
                router_id,
                submission_id,
            );
            {
                let mut live = lock(&self.inner.state.live);
                if let Some(session) = live.get_mut(router_id) {
                    session.updated_at = now_ms();
                }
            }
            if persist_index(&self.inner.state).is_err() {
                self.inner.state.report_storage_error();
            }
            self.inner.state.push_update(AgentUpdate::Session {
                id: router_id.to_owned(),
            });
            drop(dispatch);
            work_events::schedule_router_inbox_flush(&self.inner, router_id);
        } else {
            drop(dispatch);
        }
        Ok(removed)
    }

    /// Live-checks whether a queued [`PendingRouterFollowup`] carries a
    /// verified, safe, readable workspace/Home scope or requires explicit user
    /// reconfirmation before dispatch.
    #[must_use]
    pub fn router_followup_scope_status(
        &self,
        followup: &PendingRouterFollowup,
    ) -> FollowupScopeStatus {
        match verify_followup_turn_scope(followup) {
            Ok(_) => FollowupScopeStatus::Verified,
            Err(reason) => FollowupScopeStatus::NeedsReconfirmation { reason },
        }
    }

    /// Explicitly reconfirms the target workspace (or explicit `Home` when
    /// `workspace` is `None`) for a queued Router follow-up, validating the
    /// directory live against disk before persisting and scheduling drain.
    pub fn reconfirm_router_followup_scope(
        &self,
        router_id: &str,
        submission_id: &str,
        workspace: Option<AgentWorkspace>,
    ) -> Result<bool, &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        if *lock(&self.inner.state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        if self.inner.is_session_archived(router_id) {
            return Err("notice.target_archived");
        }
        let raw_scope = match workspace {
            Some(ws) => TurnScope::project(
                (!ws.project_id.trim().is_empty()).then_some(ws.project_id),
                ws.root,
            ),
            None => TurnScope::home(),
        };
        let verified_scope = validate_turn_scope(&raw_scope)
            .map_err(super::contracts::FollowupScopeBlockReason::notice_key)?;
        let dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let updated = engine
            .update_router_followup_scope(
                router_id,
                submission_id,
                verified_scope,
            )
            .map_err(|error| {
                if let flowy_agent_core::RunError::Storage(io_err) = error {
                    log_storage_io_error(
                        "reconfirm router follow-up scope",
                        &flowy_agent_core::SessionIndex::path(
                            &self.inner.state.root,
                        ),
                        &io_err,
                    );
                }
                self.inner.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        if updated {
            {
                let mut live = lock(&self.inner.state.live);
                if let Some(session) = live.get_mut(router_id) {
                    session.updated_at = now_ms();
                }
            }
            if persist_index(&self.inner.state).is_err() {
                self.inner.state.report_storage_error();
            }
            self.inner.state.push_update(AgentUpdate::Session {
                id: router_id.to_owned(),
            });
            drop(dispatch);
            work_events::schedule_router_inbox_flush(&self.inner, router_id);
        } else {
            drop(dispatch);
        }
        Ok(updated)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn enqueue_router_followup_for_test(
        &self,
        router_id: &str,
        item: PendingRouterFollowup,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        engine
            .enqueue_router_followup(
                router_id,
                item,
                work_events::MAX_ROUTER_FOLLOWUPS,
            )
            .map(|_| ())
            .map_err(|_| "notice.session_storage_failed")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_session_running_heartbeat_for_test(
        &self,
        session_id: &str,
        heartbeat: BranchHeartbeat,
    ) {
        if let Some(live) = lock(&self.inner.state.live).get_mut(session_id) {
            live.status = TurnStatus::Running;
            live.turn_started_at.get_or_insert_with(now_ms);
            live.heartbeat = Some(heartbeat);
        }
    }

    /// The creation editor can address only its own existing, bound opus.
    /// Never allocate an ordinary chat when focus changes during dispatch.
    pub fn submit_opus_submission(
        &self,
        submission: u128,
        prompt: PromptSubmission,
        direct_user_raw_digest: Option<[u8; 32]>,
        router_id: &str,
    ) -> Result<String, &'static str> {
        if prompt.is_empty() {
            return Err("notice.prompt_empty");
        }
        if self.inner.is_initializing() {
            return Err("library.loading");
        }
        let state = &self.inner.state;
        if *lock(&state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let _dispatch = lock(&state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        if let Some(existing_sid) = engine.submitted_session(submission) {
            return (existing_sid == router_id)
                .then_some(existing_sid)
                .ok_or("notice.agent_failed");
        }
        let expected_card_id = format!("disambig-submission-{submission:032x}");
        if let Some(existing_sid) =
            engine.sessions().into_iter().find_map(|rec| {
                rec.pending_cards
                    .iter()
                    .any(|card| card.card_id() == expected_card_id)
                    .then_some(rec.id)
            })
        {
            return (existing_sid == router_id)
                .then_some(existing_sid)
                .ok_or("notice.agent_failed");
        }
        if !self.creation_enabled()
            || !self.is_opus_session(router_id)
            || self.inner.session_role(router_id) != SessionRole::Router
        {
            return Err("creation.opus_missing");
        }
        if self.inner.is_session_archived(router_id) {
            return Err("notice.target_archived");
        }
        if let Some(root) = self.session_bound_workspace(router_id) {
            validate_bound_workspace_dir(&root)?;
        }
        space_state::reconcile_pending_fold(state, &engine, router_id)
            .map_err(|_| {
                state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        let text = prompt.text.clone();
        self.inner
            .submit_request_locked(submit::TargetedSubmitRequest {
                explicit_session_id: Some(router_id),
                text: &text,
                structured_submission: Some(prompt),
                direct_user_raw_digest,
                submission: Some(submission),
                ..Default::default()
            })
    }

    #[cfg(test)]
    pub(crate) fn set_before_worker_strict_enqueue_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.before_worker_strict_enqueue_hook) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_after_worker_strict_enqueue_before_ledger_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(
            &self
                .inner
                .state
                .after_worker_strict_enqueue_before_ledger_hook,
        ) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_before_revise_enqueue_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.before_revise_enqueue_hook) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_before_card_resume_submit_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.before_card_resume_submit_hook) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_after_first_child_deleted_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.after_first_child_deleted_hook) = hook;
    }

    /// Install or replace the host's external mutating-effect verifier used
    /// before retrying a timed-out or crashed non-readonly action.
    pub fn set_external_effect_verifier(
        &self,
        verifier: Option<flowy_agent_core::ExternalEffectVerifier>,
    ) {
        *lock(&self.inner.state.external_effect_verifier) = verifier;
    }

    #[cfg(test)]
    pub(crate) fn inject_work_event_for_test(
        &self,
        router_id: &str,
        worker_id: &str,
        submission_id: Option<String>,
        contract_revision: Option<u32>,
    ) {
        let origin_message_id =
            lock(&self.inner.engine).clone().and_then(|engine| {
                engine
                    .session(router_id)
                    .and_then(|router| {
                        router
                            .dispatch_requests
                            .values()
                            .find(|d| d.worker_id == worker_id)
                            .and_then(|d| d.origin_message_id.clone())
                    })
                    .or_else(|| {
                        engine
                            .session(worker_id)
                            .as_ref()
                            .and_then(attention::default_origin_message_id)
                    })
            });
        work_events::push_work_event(
            &self.inner.state,
            router_id,
            work_events::WorkEvent {
                worker_id: worker_id.to_owned(),
                submission_id,
                contract_revision,
                origin_message_id,
                result_key: None,
                kind: work_events::WorkEventKind::Completed,
                observed_at_ms: now_ms(),
            },
        );
        work_events::schedule_router_inbox_flush(&self.inner, router_id);
    }

    /// Submit a prompt directly to the active legacy `Standard` session.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn send(&self, text: &str) -> Result<(), &'static str> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "notice.agent_failed")?;
        self.submit_message(text, Some(u128::from_le_bytes(bytes)), None)
            .map(|_| ())
    }

    /// Return this submission's existing legacy `Standard` session when its
    /// receipt is retried.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_chat(
        &self,
        submission: u128,
        text: &str,
    ) -> Result<String, &'static str> {
        self.submit_message(text, Some(submission), None)
    }

    /// Submit the captured UI request to a legacy `Standard` session only while
    /// its original selection is still current. Retried durable submission IDs
    /// keep their original receipt.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_chat_if_active(
        &self,
        submission: u128,
        text: &str,
        expected: Option<&str>,
        expected_generation: u64,
    ) -> Result<String, &'static str> {
        self.submit_message(
            text,
            Some(submission),
            Some(SubmissionSelection {
                active: expected,
                generation: expected_generation,
            }),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    fn submit_message(
        &self,
        text: &str,
        submission: Option<u128>,
        selection: Option<SubmissionSelection<'_>>,
    ) -> Result<String, &'static str> {
        self.inner
            .submit_message_with_selection(text, submission, selection)
    }
}

/// Prepared binding/creation state for a unified single-primary-Router
/// resolution shared by `ensure_primary_router_session`, normal submission,
/// and deferred Router draft draining (`FIX-03`).
pub(super) struct PreparedPrimaryRouter {
    pub(super) router_id: String,
    pub(super) prev_primary: Option<String>,
    pub(super) created_fresh: bool,
    pub(super) created_home_dir: Option<std::path::PathBuf>,
    pub(super) binding_changed: bool,
    pub(super) notify_fold_router: Option<String>,
    pub(super) space_lease: Option<space_state::PrimaryTransactionLease>,
}

impl AgentRuntime {
    /// Test/standalone convenience that acquires the primary transaction lease
    /// itself. Production paths holding `dispatch` must acquire the lease
    /// first and call [`Self::prepare_primary_router_locked_with_lease`].
    #[cfg(test)]
    pub(super) fn prepare_primary_router_locked(
        &self,
        engine: &Engine,
        activate_fresh: bool,
        require_new_route: bool,
        require_in_live: bool,
    ) -> Result<PreparedPrimaryRouter, &'static str> {
        let state = &self.state;
        let lease = space_state::acquire_primary_transaction_lease(&state.root)
            .map_err(|error| {
                let key = space_state::primary_lease_error_key(&error);
                if key != "notice.agent_busy" {
                    state.report_storage_error();
                }
                key
            })?;
        self.prepare_primary_router_locked_with_lease(
            engine,
            activate_fresh,
            require_new_route,
            require_in_live,
            lease,
        )
    }

    /// Resolves, binds, or creates a fresh Home-scoped primary Router while
    /// already holding the exclusive primary transaction lease. Lock order is
    /// always lease → `dispatch` → short state locks; this function must only
    /// be called with `self.state.dispatch` or `self.state.accept_drain`.
    pub(super) fn prepare_primary_router_locked_with_lease(
        &self,
        engine: &Engine,
        activate_fresh: bool,
        require_new_route: bool,
        require_in_live: bool,
        lease: space_state::PrimaryTransactionLease,
    ) -> Result<PreparedPrimaryRouter, &'static str> {
        let state = &self.state;
        let mut notify_fold_router: Option<String> = None;
        let mut orphan_fresh: Option<(String, std::path::PathBuf)> = None;
        let prepared = (|| -> Result<PreparedPrimaryRouter, &'static str> {
            let mut doc = space_state::load_space_doc(&state.root)
                .map_err(|_| "notice.session_storage_failed")?;
            let prev_primary = doc.primary_router_id.clone();
            let status = {
                let live = lock(&state.live);
                space_state::evaluate_primary_router_status(
                    &state.root,
                    &live,
                    &doc,
                )
            };
            let (router_id, created_fresh, created_home_dir, binding_changed) =
                match status {
                    PrimaryRouterStatus::Bound { router_id } => {
                        if require_in_live {
                            let in_live = lock(&state.live)
                                .get(&router_id)
                                .is_some_and(|s| {
                                    s.role == SessionRole::Router && !s.archived
                                });
                            if !in_live
                                || engine
                                    .with_session(&router_id, |_| ())
                                    .is_none()
                            {
                                return Err("notice.agent_busy");
                            }
                            if space_state::resolve_pending_if_settled_locked(
                                state, engine, &router_id, &mut doc,
                            ) {
                                space_state::save_space_doc(&state.root, &doc)
                                    .map_err(
                                        |_| "notice.session_storage_failed",
                                    )?;
                                notify_fold_router = Some(router_id.clone());
                            }
                        }
                        (router_id, false, None, false)
                    }
                    PrimaryRouterStatus::LegacyMultiRoot { .. } => {
                        return Err("notice.agent_failed");
                    }
                    PrimaryRouterStatus::Unbound => {
                        let sole_router = {
                            let live = lock(&state.live);
                            space_state::find_sole_unbound_router(
                                &state.root,
                                &live,
                            )
                        };
                        if let Some(existing_id) = sole_router {
                            let fold_changed = if require_in_live {
                                space_state::resolve_pending_if_settled_locked(
                                    state,
                                    engine,
                                    &existing_id,
                                    &mut doc,
                                )
                            } else {
                                false
                            };
                            doc.primary_router_id = Some(existing_id.clone());
                            space_state::save_space_doc(&state.root, &doc)
                                .map_err(|_| "notice.session_storage_failed")?;
                            if fold_changed {
                                notify_fold_router = Some(existing_id.clone());
                            }
                            (existing_id, false, None, true)
                        } else {
                            if require_new_route
                                && !self.can_send_new_session_route()
                            {
                                return Err("notice.route_identity_unverified");
                            }
                            let mut no_workspace = None;
                            let new_id = self.create_session_with_role_inner(
                                SessionOrigin::Home,
                                &mut no_workspace,
                                activate_fresh,
                                SessionRole::Router,
                                None,
                                WorkAccessMode::ReadWrite,
                            )?;
                            let home_dir = state
                                .root
                                .join("sessions")
                                .join("workspaces")
                                .join(&new_id);
                            doc.primary_router_id = Some(new_id.clone());
                            if space_state::save_space_doc(&state.root, &doc)
                                .is_err()
                            {
                                orphan_fresh = Some((new_id, home_dir));
                                return Err("notice.session_storage_failed");
                            }
                            (new_id, true, Some(home_dir), true)
                        }
                    }
                };
            Ok(PreparedPrimaryRouter {
                router_id,
                prev_primary,
                created_fresh,
                created_home_dir,
                binding_changed,
                notify_fold_router: notify_fold_router.take(),
                space_lease: None,
            })
        })();
        match prepared {
            Ok(mut prepared) => {
                prepared.space_lease = Some(lease);
                Ok(prepared)
            }
            Err(err) => {
                if let Some((oid, odir)) = orphan_fresh {
                    self.rollback_fresh_primary_router_locked(
                        engine,
                        &oid,
                        Some(&odir),
                    );
                }
                if err == "notice.session_storage_failed" {
                    state.report_storage_error();
                }
                Err(err)
            }
        }
    }

    pub(super) fn rollback_primary_router_locked(
        &self,
        engine: &Engine,
        prepared: &PreparedPrimaryRouter,
    ) {
        let state = &self.state;
        let live_busy = lock(&state.live)
            .get(&prepared.router_id)
            .is_some_and(|session| session.status.is_busy());
        let engine_non_empty =
            engine.session(&prepared.router_id).is_some_and(|rec| {
                !rec.messages.is_empty()
                    || !rec.pending_router_followups.is_empty()
                    || !rec.dispatch_requests.is_empty()
            }) || !engine.child_sessions(&prepared.router_id).is_empty();
        if live_busy
            || engine_non_empty
            || space_state::router_has_committed_activity_on_disk(
                &state.root,
                &prepared.router_id,
            )
        {
            tracing::warn!(
                target: "flowy.router",
                router_id = %prepared.router_id,
                live_busy,
                engine_non_empty,
                "skipped primary router rollback because router already has live or committed activity"
            );
            return;
        }
        let quarantined_log = if prepared.created_fresh {
            let Ok(quarantine) =
                space_state::claim_fresh_router_log_for_rollback(
                    &state.root,
                    &prepared.router_id,
                )
            else {
                tracing::warn!(
                    target: "flowy.router",
                    router_id = %prepared.router_id,
                    "skipped primary router rollback because its fresh log could not be safely claimed"
                );
                return;
            };
            quarantine
        } else {
            None
        };
        if prepared.binding_changed {
            let restore_binding = || {
                if let Ok(mut doc) = space_state::load_space_doc(&state.root)
                    && doc.primary_router_id.as_deref()
                        == Some(prepared.router_id.as_str())
                {
                    doc.primary_router_id.clone_from(&prepared.prev_primary);
                    let _ = space_state::save_space_doc(&state.root, &doc);
                }
            };
            // A real prepared Router already holds the exclusive primary
            // transaction lease (OS + in-process); re-locking router_space.lock
            // inside rollback would self-deadlock. Only the lease-bypass test
            // path needs to take the short lock here.
            if prepared.space_lease.is_some() {
                restore_binding();
            } else {
                let _ =
                    space_state::with_space_lock(&state.root, restore_binding);
            }
        }
        if prepared.created_fresh {
            self.rollback_fresh_primary_router_locked(
                engine,
                &prepared.router_id,
                prepared.created_home_dir.as_deref(),
            );
            if let Some(quarantined_log) = quarantined_log
                && flowy_core::fs::remove_file(&quarantined_log).is_err()
            {
                tracing::warn!(
                    target: "flowy.router",
                    path = %quarantined_log.display(),
                    "failed to remove quarantined fresh Router log after rollback"
                );
            }
        }
    }

    fn rollback_fresh_primary_router_locked(
        &self,
        engine: &Engine,
        router_id: &str,
        created_home_dir: Option<&std::path::Path>,
    ) {
        let state = &self.state;
        let _ = engine.remove_session(router_id);
        lock(&state.direct_user_provenance).remove_session(router_id);
        let _ = crate::session_attachments::cleanup_session_attachments(
            &state.root,
            [router_id],
        );
        lock(&state.live).remove(router_id);
        if lock(&state.active).as_deref() == Some(router_id) {
            *lock(&state.active) = None;
        }
        if let Some(dir) = created_home_dir {
            let _ = flowy_core::fs::remove_dir_all(dir);
        }
        let _ = persist_index(state);
        state.push_update(AgentUpdate::Sessions);
    }
}
