//! Legacy deferred input adapters for replay tests only.
use super::{
    AcceptedMessage, AgentHandle, AgentWorkspace, DraftTarget,
    PromptSubmission, SessionOrigin, SessionRole, SessionWorkspace, lock,
};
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
}
