//! Router and legacy Standard submission entrypoints, follow-up cancellation, and test fault hooks.

use std::sync::atomic::Ordering;

#[cfg(any(test, feature = "test-support"))]
use flowy_agent_core::BranchHeartbeat;
use flowy_agent_core::{
    PendingRouterFollowup, PromptSubmission, SessionOrigin, SessionRole,
    WorkAccessMode,
};

use crate::index::AgentWorkspace;
#[cfg(any(test, feature = "test-support"))]
use crate::projection::TurnStatus;

#[cfg(any(test, feature = "test-support"))]
use super::SubmissionSelection;
use super::observer::persist_index;
use super::router::space_state;
use super::sessions::validate_bound_workspace_dir;
use super::{
    AgentHandle, AgentUpdate, PrimaryRouterStatus, lock, log_storage_io_error,
    now_ms, submit, work_events,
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

    /// Submit one durable user message directly to an explicit `router_id`
    /// (decoupled from UI `active` focus; queues FIFO durably while Router is busy).
    pub fn submit_router_message(
        &self,
        router_id: &str,
        submission: u128,
        text: &str,
    ) -> Result<String, &'static str> {
        if self.inner.is_initializing() {
            return Err("library.loading");
        }
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        let engine = lock(&self.inner.engine).clone();
        if let Some(engine) = engine {
            space_state::reconcile_pending_fold(
                &self.inner.state,
                &engine,
                router_id,
            )
            .map_err(|_| {
                self.inner.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        }
        self.inner.submit_message_targeted(
            Some(router_id),
            text,
            Some(submission),
            None,
            None,
            None,
        )
    }

    /// Atomically validate the UI's captured draft context (`expected_active`,
    /// `expected_generation`, `expected_workspace`), lazily create a
    /// [`SessionRole::Router`] when no session is active, and submit `text`
    /// with idempotent `submission`.
    ///
    /// Rolls back a freshly created empty Router if submission fails before
    /// committing so failed first sends never leave ghost conversations behind.
    pub fn submit_router_chat_if_active(
        &self,
        submission: u128,
        text: &str,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        self.submit_router_chat_inner(
            submission,
            text,
            None,
            None,
            expected_active,
            expected_generation,
            expected_workspace,
        )
    }

    /// Atomically validate the UI's captured draft context, lazily create a
    /// [`SessionRole::Router`] when no session is active, and submit a
    /// structured [`PromptSubmission`] with idempotent `submission`.
    pub fn submit_router_submission_if_active(
        &self,
        submission: u128,
        prompt: PromptSubmission,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        self.submit_router_direct_submission_if_active(
            submission,
            prompt,
            None,
            expected_active,
            expected_generation,
            expected_workspace,
        )
    }

    /// Same as [`Self::submit_router_submission_if_active`], optionally carrying a
    /// pre-compile SHA-256 digest so a plain-text direct Composer submission can be
    /// attested in memory after the persisted `Message` is verified byte-identical.
    pub fn submit_router_direct_submission_if_active(
        &self,
        submission: u128,
        prompt: PromptSubmission,
        direct_user_raw_digest: Option<[u8; 32]>,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        let text = prompt.text.clone();
        self.submit_router_chat_inner(
            submission,
            &text,
            Some(prompt),
            direct_user_raw_digest,
            expected_active,
            expected_generation,
            expected_workspace,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal router submit funnel adds optional pre-compile plain-text digest"
    )]
    fn submit_router_chat_inner(
        &self,
        submission: u128,
        text: &str,
        structured: Option<PromptSubmission>,
        direct_user_raw_digest: Option<[u8; 32]>,
        expected_active: Option<&str>,
        expected_generation: u64,
        mut expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        let is_empty = structured
            .as_ref()
            .map_or_else(|| text.trim().is_empty(), PromptSubmission::is_empty);
        if is_empty {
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
            return Ok(existing_sid);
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
            return Ok(existing_sid);
        }
        let still_current = state.context_generation.load(Ordering::Acquire)
            == expected_generation
            && lock(&state.active).as_deref() == expected_active;
        if let Some(router_id) = expected_active {
            if self.inner.session_role(router_id) != SessionRole::Router {
                return Err("notice.agent_failed");
            }
            if let Some(bound_root) = self.session_bound_workspace(router_id) {
                validate_bound_workspace_dir(&bound_root)?;
            }
            space_state::reconcile_pending_fold(state, &engine, router_id)
                .map_err(|_| {
                    state.report_storage_error();
                    "notice.session_storage_failed"
                })?;
            return self.inner.submit_request_locked(
                submit::TargetedSubmitRequest {
                    explicit_session_id: Some(router_id),
                    text,
                    structured_submission: structured,
                    direct_user_raw_digest,
                    submission: Some(submission),
                    ..Default::default()
                },
            );
        }
        if !self.inner.can_send_new_session_route() {
            return Err("notice.route_identity_unverified");
        }
        let origin = match &expected_workspace {
            Some(ws) => SessionOrigin::Project {
                project_id: (!ws.project_id.trim().is_empty())
                    .then(|| ws.project_id.clone()),
            },
            None => SessionOrigin::Home,
        };
        let router_id = self.inner.create_session_with_role_inner(
            origin.clone(),
            &mut expected_workspace,
            still_current,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )?;
        let created_home_dir =
            matches!(origin, SessionOrigin::Home).then(|| {
                state
                    .root
                    .join("sessions")
                    .join("workspaces")
                    .join(&router_id)
            });
        match self
            .inner
            .submit_request_locked(submit::TargetedSubmitRequest {
                explicit_session_id: Some(&router_id),
                text,
                structured_submission: structured,
                direct_user_raw_digest,
                submission: Some(submission),
                ..Default::default()
            }) {
            Ok(sid) => {
                if still_current {
                    *lock(&state.workspace_for_new_sessions) =
                        expected_workspace;
                    *lock(&state.origin_for_new_sessions) = origin;
                }
                Ok(sid)
            }
            Err(err) => {
                let _ = engine.remove_session(&router_id);
                lock(&state.direct_user_provenance).remove_session(&router_id);
                let _ = crate::session_attachments::cleanup_session_attachments(
                    &state.root,
                    [router_id.as_str()],
                );
                lock(&state.live).remove(&router_id);
                if lock(&state.active).as_deref() == Some(router_id.as_str()) {
                    *lock(&state.active) = None;
                }
                if let Some(dir) = created_home_dir.as_deref() {
                    let _ = flowy_core::fs::remove_dir_all(dir);
                }
                let _ = persist_index(state);
                state.push_update(AgentUpdate::Sessions);
                Err(err)
            }
        }
    }

    /// Submits a plain-text turn to the single persistent personal-space
    /// primary Router (`R01`/`R02`). Reuses an existing bound primary Router
    /// across project switches, retries, and concurrent dual-window sends, and
    /// rolls back both the Router and binding on pre-commit failure.
    pub fn submit_primary_router_chat_if_active(
        &self,
        submission: u128,
        text: &str,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        self.submit_primary_router_chat_inner(
            submission,
            text,
            None,
            None,
            expected_active,
            expected_generation,
            expected_workspace,
        )
    }

    /// Structured-submission variant of
    /// [`Self::submit_primary_router_chat_if_active`].
    pub fn submit_primary_router_direct_submission_if_active(
        &self,
        submission: u128,
        prompt: PromptSubmission,
        direct_user_raw_digest: Option<[u8; 32]>,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        let text = prompt.text.clone();
        self.submit_primary_router_chat_inner(
            submission,
            &text,
            Some(prompt),
            direct_user_raw_digest,
            expected_active,
            expected_generation,
            expected_workspace,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors submit_router_chat_inner to keep primary-router forwarding exact"
    )]
    fn submit_primary_router_chat_inner(
        &self,
        submission: u128,
        text: &str,
        structured: Option<PromptSubmission>,
        direct_user_raw_digest: Option<[u8; 32]>,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        let is_empty = structured
            .as_ref()
            .map_or_else(|| text.trim().is_empty(), PromptSubmission::is_empty);
        if is_empty {
            return Err("notice.prompt_empty");
        }
        if self.inner.is_initializing() {
            return Err("library.loading");
        }
        let state = &self.inner.state;
        if *lock(&state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        if let Some(ws) = expected_workspace.as_ref() {
            validate_bound_workspace_dir(&ws.root)?;
        }
        let dispatch = lock(&state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        if let Some(existing_sid) = engine.submitted_session(submission) {
            return Ok(existing_sid);
        }
        let expected_card_id = format!("disambig-submission-{submission:032x}");
        if let Some(existing_sid) = engine.with_sessions(|records| {
            records.iter().find_map(|rec| {
                rec.pending_cards
                    .iter()
                    .any(|card| card.card_id() == expected_card_id)
                    .then(|| rec.id.clone())
            })
        }) {
            return Ok(existing_sid);
        }
        let sub_key = format!("submission-{submission:032x}");
        let turn_scope = match expected_workspace.as_ref() {
            Some(ws) => space_state::TurnWorkspaceScope {
                origin: SessionOrigin::Project {
                    project_id: (!ws.project_id.trim().is_empty())
                        .then(|| ws.project_id.clone()),
                },
                workspace: Some(ws.clone()),
            },
            None => space_state::TurnWorkspaceScope {
                origin: SessionOrigin::Home,
                workspace: None,
            },
        };
        let still_current = state.context_generation.load(Ordering::Acquire)
            == expected_generation
            && lock(&state.active).as_deref() == expected_active;

        if let Some(router_id) = expected_active {
            if self.inner.session_role(router_id) != SessionRole::Router {
                return Err("notice.agent_failed");
            }
            if expected_workspace.is_none()
                && let Some(bound_root) =
                    self.session_bound_workspace(router_id)
            {
                validate_bound_workspace_dir(&bound_root)?;
            }
            space_state::reconcile_pending_fold(state, &engine, router_id)
                .map_err(|_| {
                    state.report_storage_error();
                    "notice.session_storage_failed"
                })?;
            space_state::record_turn_workspace_scope_with_engine(
                &state.root,
                router_id,
                &sub_key,
                turn_scope,
                &engine,
            );
            let res = self.inner.submit_request_locked(
                submit::TargetedSubmitRequest {
                    explicit_session_id: Some(router_id),
                    text,
                    structured_submission: structured,
                    direct_user_raw_digest,
                    submission: Some(submission),
                    ..Default::default()
                },
            );
            if res.is_err() {
                space_state::remove_turn_workspace_scope(
                    &state.root,
                    router_id,
                    &sub_key,
                );
            }
            drop(dispatch);
            return res;
        }

        // Phase 1: hold `router_space.lock` only for binding/fold lookup and
        // persistence; release it before invoking `submit_request_locked`
        // (in-process single-writer serialization remains guarded by `dispatch`).
        let mut notify_fold_router: Option<String> = None;
        let mut orphan_fresh: Option<(String, std::path::PathBuf)> = None;
        let prepared = space_state::with_space_lock(&state.root, || {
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
                        let in_live = lock(&state.live)
                            .get(&router_id)
                            .is_some_and(|s| s.role == SessionRole::Router);
                        if !in_live
                            || engine.with_session(&router_id, |_| ()).is_none()
                        {
                            return Err("notice.agent_busy");
                        }
                        if space_state::resolve_pending_if_settled_locked(
                            state, &engine, &router_id, &mut doc,
                        ) {
                            space_state::save_space_doc(&state.root, &doc)
                                .map_err(|_| "notice.session_storage_failed")?;
                            notify_fold_router = Some(router_id.clone());
                        }
                        (router_id, false, None, false)
                    }
                    PrimaryRouterStatus::LegacyMultiRoot { .. } => {
                        return Err("notice.agent_failed");
                    }
                    PrimaryRouterStatus::Unbound => {
                        let sole_router = {
                            let live = lock(&state.live);
                            space_state::find_sole_unbound_router(&live)
                        };
                        if let Some(existing_id) = sole_router {
                            let fold_changed =
                                space_state::resolve_pending_if_settled_locked(
                                    state,
                                    &engine,
                                    &existing_id,
                                    &mut doc,
                                );
                            doc.primary_router_id = Some(existing_id.clone());
                            space_state::save_space_doc(&state.root, &doc)
                                .map_err(|_| "notice.session_storage_failed")?;
                            if fold_changed {
                                notify_fold_router = Some(existing_id.clone());
                            }
                            (existing_id, false, None, true)
                        } else {
                            if !self.inner.can_send_new_session_route() {
                                return Err("notice.route_identity_unverified");
                            }
                            let mut no_workspace = None;
                            let new_id =
                                self.inner.create_session_with_role_inner(
                                    SessionOrigin::Home,
                                    &mut no_workspace,
                                    still_current,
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
            Ok((
                router_id,
                prev_primary,
                created_fresh,
                created_home_dir,
                binding_changed,
            ))
        })
        .map_err(|_| {
            state.report_storage_error();
            "notice.session_storage_failed"
        })?;
        let (
            router_id,
            prev_primary,
            created_fresh,
            created_home_dir,
            binding_changed,
        ) = match prepared {
            Ok(tuple) => tuple,
            Err(err) => {
                if let Some((oid, odir)) = orphan_fresh {
                    self.rollback_fresh_primary_router(
                        &engine,
                        &oid,
                        Some(&odir),
                    );
                }
                if err == "notice.session_storage_failed" {
                    state.report_storage_error();
                }
                drop(dispatch);
                return Err(err);
            }
        };

        // Phase 2: submit outside `router_space.lock`.
        let prev_active = lock(&state.active).clone();
        if still_current && !created_fresh {
            *lock(&state.active) = Some(router_id.clone());
        }
        space_state::record_turn_workspace_scope_with_engine(
            &state.root,
            &router_id,
            &sub_key,
            turn_scope,
            &engine,
        );
        let outcome = match self.inner.submit_request_locked(
            submit::TargetedSubmitRequest {
                explicit_session_id: Some(&router_id),
                text,
                structured_submission: structured,
                direct_user_raw_digest,
                submission: Some(submission),
                ..Default::default()
            },
        ) {
            Ok(sid) => {
                if still_current {
                    *lock(&state.workspace_for_new_sessions) =
                        expected_workspace;
                    *lock(&state.origin_for_new_sessions) = SessionOrigin::Home;
                }
                Ok(sid)
            }
            Err(err) => {
                space_state::remove_turn_workspace_scope(
                    &state.root,
                    &router_id,
                    &sub_key,
                );
                if binding_changed {
                    let _ = space_state::with_space_lock(&state.root, || {
                        if let Ok(mut doc) =
                            space_state::load_space_doc(&state.root)
                            && doc.primary_router_id.as_deref()
                                == Some(router_id.as_str())
                        {
                            doc.primary_router_id = prev_primary;
                            let _ =
                                space_state::save_space_doc(&state.root, &doc);
                        }
                    });
                }
                if created_fresh {
                    self.rollback_fresh_primary_router(
                        &engine,
                        &router_id,
                        created_home_dir.as_deref(),
                    );
                } else if still_current
                    && lock(&state.active).as_deref()
                        == Some(router_id.as_str())
                {
                    *lock(&state.active) = prev_active;
                }
                Err(err)
            }
        };
        drop(dispatch);

        if let Some(notify_id) = notify_fold_router {
            state.push_update(AgentUpdate::Session { id: notify_id });
        }
        outcome
    }

    fn rollback_fresh_primary_router(
        &self,
        engine: &flowy_agent_core::Engine,
        router_id: &str,
        created_home_dir: Option<&std::path::Path>,
    ) {
        let state = &self.inner.state;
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
