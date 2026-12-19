//! Core `AgentRuntime` operations: provider registry, session role/busy/lease queries, and session creation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use flowy_agent_core::{
    Engine, SessionOrigin, SessionRecord, SessionRole, SessionWorkspace,
    ToolProvider, TurnState, WorkAccessMode,
    types::{CancelToken, Role},
};
use flowy_skills::InstalledSkill;

use crate::index::AgentWorkspace;
use crate::projection::{ChatProjection, TurnStatus};

use super::observer::persist_index;
use super::sessions::{
    validate_bound_workspace_dir, validate_session_bound_workspace,
};
use super::workspace_lock::{WorkspaceAccessMode, WorkspaceLockScope};
use super::{
    AgentRuntime, AgentUpdate, LiveSessionState, RegisteredProvider,
    RouterTurnSubmissionContext, lock, log_storage_io_error, next_stamp,
    now_ms, router, work_events,
};

impl AgentRuntime {
    pub(super) fn register_tool_provider(
        &self,
        provider: Arc<dyn ToolProvider>,
    ) {
        let id = provider.id().trim().to_owned();
        if id.is_empty() {
            return;
        }
        let cached_router_hint = router::normalize_router_provider_hint(
            provider.router_capability_hint(),
        );
        let registration_id = self
            .next_provider_registration_id
            .fetch_add(1, Ordering::Relaxed);
        let entry = RegisteredProvider {
            registration_id,
            provider,
            cached_router_hint,
        };
        let replaced_reg_id = {
            let mut guard = lock(&self.providers);
            if let Some(existing) = guard
                .iter_mut()
                .find(|item| item.provider.id().trim() == id)
            {
                let old_id = existing.registration_id;
                *existing = entry;
                Some(old_id)
            } else {
                guard.push(entry);
                None
            }
        };
        if let Some(old_id) = replaced_reg_id {
            self.state
                .approvals
                .invalidate_provider_registration(old_id);
        }
    }

    pub(super) fn unregister_tool_provider(&self, provider_id: &str) -> bool {
        let trimmed = provider_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        let mut removed_ids = Vec::new();
        {
            let mut guard = lock(&self.providers);
            guard.retain(|item| {
                if item.provider.id().trim() == trimmed {
                    removed_ids.push(item.registration_id);
                    false
                } else {
                    true
                }
            });
        }
        if removed_ids.is_empty() {
            return false;
        }
        self.state
            .approvals
            .invalidate_provider_registrations(&removed_ids);
        true
    }

    pub(super) fn session_role(&self, id: &str) -> SessionRole {
        let live_role =
            lock(&self.state.live).get(id).map(|session| session.role);
        if let Some(role) = live_role {
            return role;
        }
        let engine = lock(&self.engine).clone();
        engine
            .and_then(|eng| eng.with_session(id, |rec| rec.role))
            .unwrap_or(SessionRole::Standard)
    }

    /// Unified workspace lock access mode for `id`:
    /// - `Router` -> `None` (never acquires a directory lock)
    /// - `Worker(ReadOnly)` -> `Some(WorkspaceAccessMode::Read)`
    /// - `Worker(ReadWrite)` / `Standard` -> `Some(WorkspaceAccessMode::Write)`
    pub(super) fn session_access_mode(
        &self,
        id: &str,
    ) -> Option<WorkspaceAccessMode> {
        let role_and_mode = lock(&self.state.live)
            .get(id)
            .map(|session| (session.role, session.access_mode));
        let (role, mode) = if let Some(pair) = role_and_mode {
            pair
        } else {
            let engine = lock(&self.engine).clone();
            engine
                .and_then(|eng| {
                    eng.with_session(id, |rec| (rec.role, rec.access_mode))
                })
                .unwrap_or((SessionRole::Standard, WorkAccessMode::ReadWrite))
        };
        match role {
            SessionRole::Router => None,
            SessionRole::Worker => Some(match mode {
                WorkAccessMode::ReadOnly => WorkspaceAccessMode::Read,
                WorkAccessMode::ReadWrite => WorkspaceAccessMode::Write,
            }),
            SessionRole::Standard => Some(WorkspaceAccessMode::Write),
        }
    }

    pub(super) fn schedule_pending_router_followups(self: &Arc<Self>) {
        let Some(engine) = lock(&self.engine).clone() else {
            return;
        };
        if !self.state.shutdown_requested.load(Ordering::Acquire) {
            self.recover_open_goals(&engine);
        }
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
        {
            return;
        }
        let routers: Vec<String> = engine
            .sessions()
            .into_iter()
            .filter(|rec| {
                rec.role == SessionRole::Router
                    && (!rec.pending_router_followups.is_empty()
                        || (self
                            .state
                            .autonomous_drain
                            .load(Ordering::Acquire)
                            && rec.open_goals.iter().any(|g| {
                                g.phase == flowy_agent_core::GoalPhase::Active
                            })))
                    && self.is_session_route_allowed(&rec.id)
            })
            .map(|rec| rec.id)
            .collect();
        for router_id in routers {
            work_events::schedule_router_inbox_flush(self, &router_id);
        }
    }

    pub(super) fn router_turn_submission_with_fallback(
        &self,
        router_id: &str,
        key_id: &str,
    ) -> RouterTurnSubmissionContext {
        if let Some(cached) =
            self.state.router_turn_submission(router_id, key_id)
        {
            return cached;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return RouterTurnSubmissionContext::default();
        };
        engine
            .with_session(router_id, |rec| {
                rec.messages
                    .iter()
                    .rev()
                    .find(|msg| {
                        msg.role == Role::User
                            && (msg.id == key_id
                                || msg.dispatch_receipt_id.as_deref()
                                    == Some(key_id))
                    })
                    .and_then(|msg| msg.submission.as_ref())
                    .map(|sub| RouterTurnSubmissionContext {
                        inherited_skills: sub.skills.clone(),
                        context_references: sub.references.clone(),
                        authorized_attachments: sub.attachments.clone(),
                    })
            })
            .flatten()
            .unwrap_or_default()
    }

    pub(super) fn is_initializing(&self) -> bool {
        *lock(&self.state.initializing)
    }

    pub(super) fn skill_catalog(&self) -> Arc<[InstalledSkill]> {
        lock(&self.skills.catalog).clone()
    }

    pub(super) fn tool_providers(&self) -> Vec<RegisteredProvider> {
        lock(&self.providers).clone()
    }

    pub(super) fn turn_providers(
        &self,
        skills: &crate::skill_tools::SkillSnapshot,
    ) -> Vec<RegisteredProvider> {
        let mut providers = self.tool_providers();
        let builtin: Arc<dyn ToolProvider> = self.skills.clone();
        if let Some(entry) = providers
            .iter_mut()
            .find(|entry| Arc::ptr_eq(&entry.provider, &builtin))
        {
            entry.provider = Arc::new(self.skills.for_turn(skills));
        }
        providers
    }

    pub(super) fn can_run_turns(&self) -> bool {
        lock(&self.config).can_run_turns()
    }

    pub(super) fn root_session_id_for(&self, session_id: &str) -> String {
        let engine = lock(&self.engine).clone();
        engine
            .and_then(|engine| {
                engine.with_session(session_id, |record| {
                    record.effective_root_session_id().to_owned()
                })
            })
            .unwrap_or_else(|| session_id.to_owned())
    }

    /// If `UiObserver::finished`/`waiting_for_user`/`stop_settled` has already
    /// flipped `live[id].status` out of a busy state, `Engine::finish_after_observer`
    /// is microseconds away from calling `ticket.finish()`. Wait briefly for the
    /// `RunFence` drop so callers polling `session_status` never observe a
    /// spurious `notice.agent_busy` or stale `has_busy_session() == true`.
    pub(super) fn settle_finishing_fence(&self, engine: &Engine, id: &str) {
        if engine.is_active(id)
            && !engine.is_cancelling(id)
            && lock(&self.state.live)
                .get(id)
                .is_some_and(|session| !session.status.is_busy())
        {
            let _ = engine
                .wait_until_idle(id, std::time::Duration::from_millis(50));
        }
    }

    pub(super) fn has_busy_session(&self) -> bool {
        let live_busy = lock(&self.state.live)
            .values()
            .any(|session| session.status.is_busy());
        if live_busy {
            return true;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return false;
        };
        let active = engine.active_session_ids();
        if active.is_empty() {
            return false;
        }
        for sid in &active {
            self.settle_finishing_fence(&engine, sid);
        }
        !engine.active_session_ids().is_empty()
    }

    pub(super) fn is_session_busy_or_active(&self, id: &str) -> bool {
        if lock(&self.state.live)
            .get(id)
            .is_some_and(|session| session.status.is_busy())
        {
            return true;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return false;
        };
        self.settle_finishing_fence(&engine, id);
        engine.is_active(id)
    }

    pub(super) fn is_session_waiting_for_user(&self, id: &str) -> bool {
        if lock(&self.state.live).get(id).is_some_and(|session| {
            matches!(session.status, TurnStatus::WaitingForUser)
        }) {
            return true;
        }
        let engine = lock(&self.engine).clone();
        engine.as_ref().is_some_and(|engine| {
            engine
                .with_session(id, |rec| {
                    rec.status == TurnState::WaitingForUser
                        || !rec.pending_cards.is_empty()
                })
                .unwrap_or(false)
        })
    }

    /// Legacy Standard and Worker sessions pause the entire session while
    /// waiting on a card; Router sessions scope pending cards per request so
    /// independent prompts and announcements continue uninterrupted.
    pub(super) fn is_blocking_waiting_for_user(&self, id: &str) -> bool {
        if self.session_role(id) == SessionRole::Router {
            return false;
        }
        self.is_session_waiting_for_user(id)
    }

    /// Count of distinct non-Router work sessions currently executing or holding
    /// an unsettled acceptance claim (combining foreground direct Standard
    /// turns, active queue claims, and still-reaping engine turns, while
    /// excluding lightweight `SessionRole::Router` turns across all 3 sources).
    pub(super) fn in_flight_work_count(&self) -> usize {
        let sessions: BTreeSet<String> = {
            let live = lock(&self.state.live);
            let mut ids: BTreeSet<String> = live
                .iter()
                .filter(|(_, session)| {
                    session.status.is_busy()
                        && session.role != SessionRole::Router
                })
                .map(|(id, _)| id.clone())
                .collect();
            for claim in lock(&self.state.active_claims).values() {
                if live
                    .get(&claim.session_id)
                    .is_none_or(|s| s.role != SessionRole::Router)
                {
                    ids.insert(claim.session_id.clone());
                }
            }
            drop(live);
            ids
        };
        let mut total = sessions.len();
        let engine = lock(&self.engine).clone();
        if let Some(engine) = engine {
            for sid in engine.active_session_ids() {
                if !sessions.contains(&sid)
                    && self.session_role(&sid) != SessionRole::Router
                {
                    self.settle_finishing_fence(&engine, &sid);
                    if engine.is_active(&sid) {
                        total += 1;
                    }
                }
            }
        }
        total
    }

    /// Derives the fail-closed [`WorkspaceLockScope`] for `session_id`.
    ///
    /// Fine-grained [`WorkspaceLockScope::TargetFiles`] is enabled ONLY for
    /// `Worker` sessions bound to a shared `SessionOrigin::Project` workspace
    /// with clean, static single-file `expected_write_paths`; all other cases
    /// fail closed to [`WorkspaceLockScope::DirectoryExclusive`].
    pub(super) fn workspace_lock_scope_for_session(
        &self,
        id: &str,
        cwd: &Path,
        expected_write_paths: &[String],
    ) -> WorkspaceLockScope {
        if expected_write_paths.is_empty() {
            return WorkspaceLockScope::DirectoryExclusive;
        }
        let is_project_worker =
            lock(&self.state.live).get(id).is_some_and(|session| {
                session.role == SessionRole::Worker
                    && matches!(session.origin, SessionOrigin::Project { .. })
            });
        if !is_project_worker {
            return WorkspaceLockScope::DirectoryExclusive;
        }
        WorkspaceLockScope::from_expected_files_in_workspace(
            cwd,
            expected_write_paths,
        )
    }

    /// Mirror [`Self::settle_finishing_fence`] for `workspace_locks`: if every
    /// conflicting holder on `cwd` has already left busy/active state (its turn
    /// ended and the monitor task is microseconds away from releasing its
    /// `WorkspaceLease`), wait briefly so immediate back-to-back submits or
    /// `ResolveCard` calls never observe a spurious `notice.agent_busy`.
    pub(super) fn settle_finishing_workspace_lease(
        &self,
        engine: &Engine,
        cwd: &Path,
        mode: WorkspaceAccessMode,
        scope: &WorkspaceLockScope,
    ) {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(150);
        loop {
            let holders = self
                .state
                .workspace_locks
                .conflicting_holders_for_scope(cwd, mode, scope);
            if holders.is_empty() {
                return;
            }
            let all_finishing = {
                let live = lock(&self.state.live);
                let ok = holders.iter().all(|sid| {
                    !live.get(sid).is_some_and(|s| s.status.is_busy())
                        && !engine.is_cancelling(sid)
                });
                drop(live);
                ok
            };
            if !all_finishing {
                return;
            }
            for sid in &holders {
                self.settle_finishing_fence(engine, sid);
                if engine.is_active(sid) {
                    return;
                }
            }
            let remaining =
                deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return;
            }
            if self.state.workspace_locks.wait_for_release_step_for_scope(
                cwd,
                mode,
                scope,
                remaining.min(std::time::Duration::from_millis(25)),
            ) {
                return;
            }
        }
    }

    /// Resolve the working directory for `session_id` without mutating the
    /// filesystem, matching the exact resolution in `submit_message_targeted_locked`.
    pub(super) fn session_workspace_path(&self, id: &str) -> Option<PathBuf> {
        let engine = lock(&self.engine).clone();
        if let Some(root) = engine
            .as_ref()
            .and_then(|eng| {
                eng.with_session(id, |rec| {
                    rec.workspace.as_ref().map(|ws| ws.root.clone())
                })
            })
            .flatten()
        {
            return Some(root);
        }
        lock(&self.state.live).get(id).map(|session| {
            session
                .session_workspace
                .as_ref()
                .map(|ws| ws.root.clone())
                .or_else(|| {
                    session.workspace.as_ref().map(|ws| ws.root.clone())
                })
                .unwrap_or_else(|| self.state.root.join("sessions").join("cwd"))
        })
    }

    /// Create a new durable Home session in the background without ever
    /// mutating the UI's active selection or `context_generation`.
    pub(super) fn create_background_session_with_role(
        &self,
        origin: SessionOrigin,
        mut workspace: Option<AgentWorkspace>,
        role: SessionRole,
    ) -> Result<String, &'static str> {
        self.create_session_with_role_inner(
            origin,
            &mut workspace,
            false,
            role,
            None,
            WorkAccessMode::ReadWrite,
        )
    }

    pub(super) fn create_session_inner(
        &self,
        origin: SessionOrigin,
        mut workspace: Option<AgentWorkspace>,
        make_active: bool,
    ) -> Result<String, &'static str> {
        self.create_session_with_role_inner(
            origin,
            &mut workspace,
            make_active,
            SessionRole::Standard,
            None,
            WorkAccessMode::ReadWrite,
        )
    }

    pub(super) fn create_session_with_role_inner(
        &self,
        origin: SessionOrigin,
        workspace: &mut Option<AgentWorkspace>,
        make_active: bool,
        role: SessionRole,
        root_session_id: Option<String>,
        access_mode: WorkAccessMode,
    ) -> Result<String, &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        if *lock(&self.state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let id = format!("s-{}", next_stamp());
        let now = now_ms();
        let session_workspace = match &origin {
            SessionOrigin::Home => {
                let root = self
                    .state
                    .root
                    .join("sessions")
                    .join("workspaces")
                    .join(&id);
                flowy_core::fs::create_dir_all(&root).map_err(|error| {
                    log_storage_io_error(
                        "create session workspace",
                        &root,
                        &error,
                    );
                    "notice.session_storage_failed"
                })?;
                Some(SessionWorkspace { root })
            }
            SessionOrigin::Project { .. } => {
                let ws =
                    workspace.as_mut().ok_or("project.folder_unavailable")?;
                let safe = validate_bound_workspace_dir(&ws.root)?;
                ws.root.clone_from(&safe);
                Some(SessionWorkspace { root: safe })
            }
            SessionOrigin::Unknown => {
                if let Some(ws) = workspace.as_mut() {
                    ws.root = validate_bound_workspace_dir(&ws.root)?;
                }
                None
            }
        };
        let engine = lock(&self.engine).clone().ok_or("notice.agent_failed")?;
        engine
            .create_session_with_role(
                id.clone(),
                now,
                origin.clone(),
                session_workspace.clone(),
                role,
                root_session_id.clone(),
                access_mode,
            )
            .map_err(|_| "notice.session_storage_failed")?;
        lock(&self.state.live).insert(
            id.clone(),
            LiveSessionState {
                projection: ChatProjection::new(),
                title: String::new(),
                titled: false,
                pinned: false,
                archived: false,
                auto_title_pending: false,
                auto_title_in_flight: false,
                auto_title_attempts: 0,
                title_signal: CancelToken::new(),
                status: TurnStatus::Idle,
                updated_at: now,
                turn_started_at: None,
                workspace: workspace.clone(),
                origin,
                session_workspace,
                heartbeat: None,
                role,
                root_session_id,
                access_mode,
                active_turn_is_internal: false,
                active_turn_prev_status: None,
                card_receipts: BTreeMap::new(),
                active_dispatch_receipt_id: None,
                last_route_key: None,
                matter_id: None,
                created_in_service_epoch: Some(self.service_epoch()),
            },
        );
        if make_active {
            *lock(&self.state.active) = Some(id.clone());
            self.state.context_generation.fetch_add(1, Ordering::AcqRel);
        }
        if persist_index(&self.state).is_err() {
            self.state.report_storage_error();
        }
        self.state.push_update(AgentUpdate::Sessions);
        Ok(id)
    }

    /// Validate a session's bound workspace across both engine `SessionRecord`
    /// and in-memory `LiveSessionState` state (covering restored `Project` sessions,
    /// `SessionOrigin::Unknown` sessions carrying an explicit `bound_root`, and
    /// `hydrate_engine`-rebuilt sessions).
    pub(super) fn validate_session_workspace_by_record(
        &self,
        session_id: &str,
        record: &SessionRecord,
    ) -> Result<(), &'static str> {
        let (live_origin, bound_root) = lock(&self.state.live)
            .get(session_id)
            .map(|session| {
                (session.origin.clone(), session.bound_workspace_root())
            })
            .unzip();
        validate_session_bound_workspace(
            record,
            live_origin.as_ref(),
            bound_root.flatten().as_deref(),
        )
    }
}
