//! Legacy input sequences for queue, project-scope and recovery regression tests.
use super::{
    AgentHandle, AgentUpdate, AgentWorkspace, PromptSubmission, SessionOrigin,
    SessionRole, TurnScope, WorkAccessMode, lock, persist_index, space_state,
    submit, validate_bound_workspace_dir,
};
use std::sync::atomic::Ordering;
impl AgentHandle {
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
            if self.inner.is_session_archived(router_id) {
                return Err("notice.target_archived");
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
        let created_turn_scope = match (&origin, &expected_workspace) {
            (SessionOrigin::Project { project_id }, Some(ws)) => {
                Some(TurnScope::project(project_id.clone(), ws.root.clone()))
            }
            (SessionOrigin::Home, _) => Some(TurnScope::home()),
            _ => None,
        };
        match self
            .inner
            .submit_request_locked(submit::TargetedSubmitRequest {
                explicit_session_id: Some(&router_id),
                text,
                structured_submission: structured,
                direct_user_raw_digest,
                submission: Some(submission),
                turn_scope: created_turn_scope,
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
        // Global lock order for primary-Router transactions:
        // lease (router_space.lock) → dispatch → short-lived state locks.
        // Wait for the lease before taking dispatch so an autonomous drain
        // holding the lease and waiting for dispatch cannot deadlock with UI.
        let primary_lease =
            space_state::acquire_primary_transaction_lease(&state.root)
                .map_err(|error| {
                    let key = space_state::primary_lease_error_key(&error);
                    if key != "notice.agent_busy" {
                        state.report_storage_error();
                    }
                    key
                })?;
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
        let durable_turn_scope = turn_scope.to_turn_scope();
        let still_current = state.context_generation.load(Ordering::Acquire)
            == expected_generation
            && lock(&state.active).as_deref() == expected_active;

        if let Some(router_id) = expected_active {
            // The bound-primary fast path reuses the lease already acquired
            // above (before dispatch) and re-checks the durable binding after
            // any wait, so a concurrent rollback cannot be interleaved.
            let bound_primary = space_state::load_space_doc(&state.root)
                .ok()
                .and_then(|doc| doc.primary_router_id);
            // A bound primary Router is always valid. Independently created
            // Project/legacy Routers may not be `primary_router_id`, but are
            // still live targets as long as their durable log exists (the
            // history migration leaves `<id>.jsonl` for such sessions).
            // Only a fresh Router rolled back by another window has had both
            // logs removed, in which case we fall through to unified prepare
            // instead of resurrecting it through this handle's stale live id.
            let target_is_live_durable = bound_primary.as_deref()
                == Some(router_id)
                || space_state::router_target_log_exists_on_disk(
                    &state.root,
                    router_id,
                );
            if target_is_live_durable {
                if self.inner.session_role(router_id) != SessionRole::Router {
                    return Err("notice.agent_failed");
                }
                if self.inner.is_session_archived(router_id) {
                    return Err("notice.target_archived");
                }
                if expected_workspace.is_none()
                    && let Some(bound_root) =
                        self.session_bound_workspace(router_id)
                {
                    validate_bound_workspace_dir(&bound_root)?;
                }
                space_state::reconcile_pending_fold_under_lease(
                    state, &engine, router_id,
                )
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
                        turn_scope: Some(durable_turn_scope),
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
        }

        // Phase 1: the transaction lease is already held (before dispatch);
        // it also serializes binding/fold lookup, persistence, and commit.
        let mut prepared =
            match self.inner.prepare_primary_router_locked_with_lease(
                &engine,
                still_current,
                true,
                true,
                primary_lease,
            ) {
                Ok(prepared) => prepared,
                Err(err) => {
                    drop(dispatch);
                    return Err(err);
                }
            };
        let router_id = prepared.router_id.clone();

        // Phase 2: submit outside `router_space.lock`.
        let prev_active = lock(&state.active).clone();
        if still_current && !prepared.created_fresh {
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
                turn_scope: Some(durable_turn_scope),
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
                self.inner
                    .rollback_primary_router_locked(&engine, &prepared);
                if !prepared.created_fresh
                    && still_current
                    && lock(&state.active).as_deref()
                        == Some(router_id.as_str())
                {
                    *lock(&state.active) = prev_active;
                }
                Err(err)
            }
        };
        drop(dispatch);

        if let Some(notify_id) = prepared.notify_fold_router.take() {
            state.push_update(AgentUpdate::Session { id: notify_id });
        }
        drop(prepared);
        outcome
    }
}
