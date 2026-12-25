use super::{ActivePopover, StudioEvent, StudioPanel, StudioSurface};
use flowy_agent::{
    CardAction, ChatHistoryAnchor, ChatHistoryDirection,
    ChatHistoryWindowOutcome, ChatHistoryWindowRequest, FoldSectionOutcome,
    ReceiptState, SessionRole,
};
use gpui::Context;

impl StudioPanel {
    pub(super) const fn empty_chat_surface(&self) -> StudioSurface {
        if self.host_owns_shell_top_bar {
            StudioSurface::Chat
        } else {
            StudioSurface::Home
        }
    }

    pub fn set_surface(
        &mut self,
        surface: StudioSurface,
        cx: &mut Context<'_, Self>,
    ) {
        let prev_surface = self.surface;
        if matches!(surface, StudioSurface::Home) && self.work_stage.is_active()
        {
            self.return_to_router_stage(cx);
        }
        let surface = if surface == StudioSurface::Home {
            self.empty_chat_surface()
        } else {
            surface
        };
        if matches!(surface, StudioSurface::Chat) {
            self.session_opened_by_user = true;
        }
        if prev_surface != surface || self.surface != surface {
            if surface != StudioSurface::Home
                && self.popover == ActivePopover::WorkspacePicker
            {
                self.close_all_popovers();
            }
            self.invalidate_submission(cx);
            self.close_all_popovers();
            self.close_board_modal_state(cx);
            if surface != StudioSurface::Chat {
                self.clear_isolated_memory_qa(cx);
            }
            self.surface = surface;
            if matches!(surface, StudioSurface::Chat) {
                self.refresh_active_workspace_availability();
            }
            self.refresh_popover_works(cx);
            if matches!(surface, StudioSurface::Board) {
                self.refresh_board_snapshot_for_reason(
                    crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                    cx,
                );
            }
            self.refresh_trace_cache(cx);
            cx.notify();
        }
    }

    pub fn reset_session(&mut self, cx: &mut Context<'_, Self>) {
        let had_active_session = self.agent.active_session_id().is_some();
        if let Some(current) = self.agent.active_session_id() {
            self.draft_quotes.remove(&current);
        }
        self.active_quote = None;
        self.quote_session = None;
        self.invalidate_submission(cx);
        self.close_all_popovers();
        self.close_board_drawer_state(cx);
        self.reset_drawer(cx);
        let was_work = self.work_stage.is_active();
        self.work_stage.reset_to_router();
        self.revision_target = None;
        self.clear_pending_composer_inputs();
        self.pending_cards_expanded = false;
        let _ = self.agent.clear_active();
        self.apply_draft_workspace(None);
        self.surface = self.empty_chat_surface();
        self.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
            composer.sync_draft_context(
                crate::composer::ComposerSurfaceMode::HomeDraft,
                None,
            );
        });
        if was_work || had_active_session {
            self.set_prompt_text("", cx);
        }
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.refresh_chat(cx);
        self.refresh_board_snapshot_for_reason(
            crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
            cx,
        );
        self.refresh_mention_threads();
        self.emit_notice(None, cx);
        cx.emit(StudioEvent::SessionsChanged);
        cx.notify();
    }

    pub fn new_task(&mut self, cx: &mut Context<'_, Self>) {
        self.start_new_task(None, cx);
    }

    pub fn new_task_with_installed_skill(
        &mut self,
        id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(skill) = self
            .installed_skills
            .iter()
            .find(|chip| chip.id == id)
            .cloned()
        {
            if self.host_owns_shell_top_bar {
                self.close_all_popovers();
                self.close_board_drawer_state(cx);
                self.open_primary_router(cx);
                self.revision_target = None;
                let content = self.composer.update(cx, |composer, _| {
                    composer.prepare_skill_prefill_content(&skill, "")
                });
                self.set_prompt_content(content, cx);
                self.emit_notice(None, cx);
                cx.notify();
                return;
            }
            self.start_new_task(Some(skill), cx);
        }
    }

    /// Stashes the active view's unsent composer text, inline tokens,
    /// attachments, and quote strictly under its owning view key before
    /// switching to Home or another conversation.
    pub fn stash_current_session_draft(&mut self, cx: &mut Context<'_, Self>) {
        self.stash_active_view_draft(cx);
    }

    fn start_new_task(
        &mut self,
        skill: Option<crate::ports::SkillChip>,
        cx: &mut Context<'_, Self>,
    ) {
        let already_home_draft = self.surface == StudioSurface::Home
            && self.agent.active_session_id().is_none()
            && !self.work_stage.is_active();
        if already_home_draft && skill.is_none() {
            self.close_all_popovers();
            self.close_board_drawer_state(cx);
            self.work_stage.reset_to_router();
            self.revision_target = None;
            self.apply_draft_workspace(None);
            self.emit_notice(None, cx);
            self.starter_confirm = None;
            self.home_hero.reset_clicks();
            cx.notify();
            return;
        }
        self.stash_current_session_draft(cx);
        match self.agent.clear_active() {
            Ok(()) => {
                self.invalidate_submission(cx);
                self.close_all_popovers();
                self.close_board_drawer_state(cx);
                self.reset_drawer(cx);
                self.work_stage.reset_to_router();
                self.revision_target = None;
                self.active_quote = None;
                self.quote_session = None;
                self.pending_cards_expanded = false;
                self.apply_draft_workspace(None);
                self.surface = self.empty_chat_surface();
                self.composer.update(cx, |composer, _| {
                    composer.clear_transient_state();
                });
                self.composer.update(cx, |composer, _| {
                    composer.sync_draft_context(
                        crate::composer::ComposerSurfaceMode::HomeDraft,
                        None,
                    );
                });
                self.sync_dialogue_memory_context(false, cx);
                self.sync_dialogue_memory_popovers(cx);
                self.refresh_chat(cx);
                self.refresh_board_snapshot(cx);
                self.refresh_mention_threads();
                self.emit_notice(None, cx);
                self.starter_confirm = None;
                self.home_hero.reset_clicks();
                self.home_recovery_available = false;
                self.clear_pending_composer_inputs();
                if let Some(skill) = skill {
                    let content = self.composer.update(cx, |composer, _| {
                        composer.prepare_skill_prefill_content(&skill, "")
                    });
                    self.set_prompt_content(content, cx);
                } else {
                    self.set_prompt_text("", cx);
                }
                cx.emit(StudioEvent::SessionsChanged);
                cx.notify();
            }
            Err(key) => self.emit_notice(Some(key), cx),
        }
    }

    /// Bind a local folder directly to the current Home draft without
    /// discarding typed prompt text, selected skill, or active quote.
    pub fn bind_draft_workspace(
        &mut self,
        folder: &std::path::Path,
        cx: &mut Context<'_, Self>,
    ) -> Result<std::path::PathBuf, &'static str> {
        if self.recent_workspace_store_failed {
            self.emit_notice(Some("project.storage_error"), cx);
            return Err("project.storage_error");
        }
        let entry = crate::workspaces::record_recent(
            &self.store_root,
            &mut self.recent_workspaces,
            folder,
        )
        .map_err(|error| {
            let key = error.notice_key();
            self.emit_notice(Some(key), cx);
            key
        })?;
        if self.host_owns_shell_top_bar {
            if self.work_stage.is_active() {
                self.return_to_router_stage(cx);
            }
            self.revision_target = None;
            self.close_board_modal_state(cx);
            self.apply_draft_workspace(Some(entry.root.clone()));
            self.drawer.update(cx, |drawer, cx| {
                drawer.bind_team_folder(Some(entry.root.clone()), cx);
            });
            self.sync_dialogue_memory_context(false, cx);
            self.sync_dialogue_memory_popovers(cx);
            self.refresh_local_env();
            self.emit_notice(None, cx);
            cx.notify();
            return Ok(entry.root);
        }
        let _ = self.exit_work_stage_for_home(cx);
        if self.agent.active_session_id().is_some() {
            let _ = self.agent.clear_active();
            self.sync_quote_session();
            self.invalidate_submission(cx);
            self.revision_target = None;
            self.cached_queued_followups = std::sync::Arc::from([]);
            self.close_board_modal_state(cx);
            self.reset_drawer(cx);
            self.composer.update(cx, |c, cx| {
                let _ = c.clear_memory_preview(cx);
            });
        }
        self.apply_draft_workspace(Some(entry.root.clone()));
        self.close_board_modal_state(cx);
        self.surface = self.empty_chat_surface();
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.refresh_local_env();
        self.emit_notice(None, cx);
        cx.notify();
        Ok(entry.root)
    }

    /// Remove a directory from the recent workspace MRU without touching any
    /// files on disk.
    pub fn remove_recent_workspace(
        &mut self,
        folder: &std::path::Path,
        cx: &mut Context<'_, Self>,
    ) {
        if self.recent_workspace_store_failed {
            self.emit_notice(Some("project.storage_error"), cx);
            return;
        }
        if let Err(error) = crate::workspaces::remove_recent(
            &self.store_root,
            &mut self.recent_workspaces,
            folder,
        ) {
            self.emit_notice(Some(error.notice_key()), cx);
            return;
        }
        self.refresh_local_env();
        cx.notify();
    }

    /// Pin or unpin a recent workspace entry in `recent_workspaces.json`
    /// without altering the folder on disk or discarding composer drafts.
    pub fn toggle_recent_workspace_pinned(
        &mut self,
        folder: &std::path::Path,
        cx: &mut Context<'_, Self>,
    ) {
        if self.recent_workspace_store_failed {
            self.emit_notice(Some("project.storage_error"), cx);
            return;
        }
        if let Err(error) = crate::workspaces::toggle_pinned(
            &self.store_root,
            &mut self.recent_workspaces,
            folder,
        ) {
            self.emit_notice(Some(error.notice_key()), cx);
            return;
        }
        self.refresh_recent_workspace_availability();
        cx.notify();
    }

    /// Open a validated bound workspace folder in the OS file manager.
    pub(crate) fn open_workspace_folder(
        &mut self,
        root: &std::path::Path,
        cx: &mut Context<'_, Self>,
    ) {
        let safe_dir = crate::ports::resolve_safe_local_dir(root)
            .filter(|dir| flowy_core::fs::read_dir(dir).is_ok());
        self.workspace_availability
            .set_active_status(root, safe_dir.is_some());
        let Some(safe_dir) = safe_dir else {
            self.emit_notice(Some("project.folder_unavailable"), cx);
            return;
        };
        if open::that(&safe_dir).is_err() {
            self.emit_notice(Some("project.view_failed"), cx);
        }
        cx.notify();
    }

    /// Present a global-home state after the host has cleared the active
    /// session and prepared its origin on a background worker.
    pub fn show_new_home(&mut self, cx: &mut Context<'_, Self>) {
        self.sync_quote_session();
        self.invalidate_submission(cx);
        self.close_all_popovers();
        self.close_board_drawer_state(cx);
        self.reset_drawer(cx);
        self.work_stage.reset_to_router();
        self.revision_target = None;
        self.active_quote = None;
        self.quote_session = None;
        self.pending_cards_expanded = false;
        self.clear_pending_composer_inputs();
        self.draft_workspace = None;
        self.submission = None;
        self.surface = self.empty_chat_surface();
        self.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
        });
        self.composer.update(cx, |composer, _| {
            composer.sync_draft_context(
                crate::composer::ComposerSurfaceMode::HomeDraft,
                None,
            );
        });
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.set_prompt_text("", cx);
        self.refresh_chat(cx);
        self.refresh_board_snapshot(cx);
        self.refresh_mention_threads();
        self.emit_notice(None, cx);
        cx.emit(StudioEvent::SessionsChanged);
        cx.notify();
    }

    /// Toggles the floating background-tasks popover anchored above the composer.
    pub fn toggle_bg_tasks(&mut self, cx: &mut Context<'_, Self>) {
        self.toggle_popover(ActivePopover::BgTasks);
        if self.is_bg_tasks_open() {
            self.refresh_popover_works(cx);
        }
        cx.notify();
    }

    /// Running sessions shown in the background-works popover: on Chat,
    /// excludes the active foreground session (already surfaced by the inline
    /// process capsule and `WorkingIndicator`); on Home, includes all running
    /// sessions so folded work stays reachable.
    #[must_use]
    pub(crate) fn background_running_session_ids(&self) -> Vec<String> {
        let active = self.agent.active_session_id();
        let exclude_active = self.surface == StudioSurface::Chat;
        let mut ids: Vec<String> = self
            .agent
            .busy_session_ids()
            .into_iter()
            .filter(|id| {
                !(exclude_active && active.as_deref() == Some(id.as_str()))
            })
            .collect();
        if !exclude_active
            && ids.is_empty()
            && (self.status.is_busy() || self.submission_pending)
            && let Some(active_id) = active
        {
            ids.push(active_id);
        }
        ids
    }

    /// Visible receipts shown in the background-tasks popover, skipping any
    /// `Running` receipt whose target session is already represented in
    /// `running_ids` so running work is never listed twice.
    pub(crate) fn popover_visible_receipts<'a>(
        &'a self,
        running_ids: &[String],
    ) -> Vec<(&'a flowy_agent::AcceptedMessage, ReceiptState)> {
        self.visible_receipts
            .iter()
            .filter(|(receipt, state)| {
                if *state == ReceiptState::Running {
                    let already_listed =
                        receipt.target_session_id.as_deref().is_some_and(
                            |sid| running_ids.iter().any(|id| id == sid),
                        );
                    return !already_listed;
                }
                !matches!(
                    state,
                    ReceiptState::Completed | ReceiptState::Cancelled
                ) && !self.dismissed_receipt_ids.contains(&receipt.id)
            })
            .map(|(receipt, state)| (receipt, *state))
            .collect()
    }

    /// Total active/attention/queued works shown in the background-tasks pill
    /// and Home resume pill (backed by the cached `popover_works` snapshot).
    #[must_use]
    pub const fn background_work_count(&self) -> usize {
        self.popover_total_count()
    }

    /// Total active/queued works across all sessions (including foreground),
    /// for the sidebar Chief Assistant status badge.
    #[must_use]
    pub fn total_active_work_count(&self) -> usize {
        let busy_ids = self.agent.busy_session_ids();
        let mut running = busy_ids.len();
        if (self.status.is_busy() || self.submission_pending) && running == 0 {
            running = 1;
        }
        running + self.popover_visible_receipts(&busy_ids).len()
    }

    /// Jumps to the latest active conversation (regardless of whether it is
    /// bound to a local workspace), or lands calmly on the Home stage.
    pub fn open_chief_assistant(&mut self, cx: &mut Context<'_, Self>) {
        self.close_all_popovers();
        let sessions = self.agent.list_sessions();
        let active_is_live =
            self.agent.active_session_id().as_deref().is_some_and(
                |active_id| {
                    sessions.iter().any(|s| s.id == active_id && !s.archived)
                },
            );
        if active_is_live
            && (self.host_owns_shell_top_bar || self.agent.has_messages())
        {
            self.session_opened_by_user = true;
            if self.surface != StudioSurface::Chat {
                self.close_board_modal_state(cx);
            }
            self.surface = StudioSurface::Chat;
            self.sync_dialogue_memory_context(false, cx);
            self.sync_dialogue_memory_popovers(cx);
            self.refresh_chat(cx);
            self.refresh_trace_cache(cx);
            self.refresh_popover_works(cx);
            if let Some(active_id) = self.agent.active_session_id() {
                cx.emit(StudioEvent::SessionOpened(
                    self.agent.root_session_id(&active_id),
                ));
            }
            cx.notify();
            return;
        }
        let latest = sessions.into_iter().find(|session| !session.archived);
        if let Some(session) = latest {
            self.open_session(&session.id, cx);
        } else {
            self.reset_session(cx);
        }
    }

    /// Marks the cloud route ready and refreshes receipts/board state.
    /// In autonomous mode, `AgentHandle::apply_config` wakes draining itself;
    /// deterministic unit tests still use the legacy check below.
    pub fn notify_cloud_ready(&mut self, cx: &mut Context<'_, Self>) {
        self.cloud_ready = true;
        self.refresh_local_env();
        if self.agent.autonomous_drain() {
            self.sync_receipts();
            self.refresh_board_snapshot(cx);
            cx.notify();
        } else if self.initialized {
            self.refresh_active_context_reports();
            self.refresh_pending_receipts(cx);
        } else {
            self.refresh_active_context_reports();
            cx.notify();
        }
    }

    /// Re-read the acceptance journal, finish a settled claim, and start the
    /// next receipt when the agent is idle.
    pub(super) fn refresh_pending_receipts(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        // A manual submit in flight must not interleave with a queued receipt;
        // the pump re-checks when it settles.
        if self.submission_pending {
            self.sync_receipts();
            cx.notify();
            return;
        }
        if self.agent.has_active_claim() {
            let claimed_status = self.agent.claimed_session_status();
            if claimed_status
                .as_ref()
                .is_some_and(flowy_agent::TurnStatus::is_busy)
            {
                self.sync_receipts();
                cx.notify();
                return;
            }
            // Completed and DeliveryFailed already finished their LLM work
            // (DeliveryFailed has its own Retry Delivery surface). Stopped
            // (e.g. provider stream abort), Error, and Idle must NOT be stamped
            // Completed so queued prompts are never silently lost.
            let attempts = self.agent.accepted_attempts().unwrap_or(0);
            let completed = claimed_status.is_some_and(|status| {
                matches!(
                    status,
                    flowy_agent::TurnStatus::Completed
                        | flowy_agent::TurnStatus::DeliveryFailed
                )
            });
            match self.agent.finish_accepted(completed) {
                Ok(true) => {
                    self.emit_notice(Some("notice.receipt_gave_up"), cx);
                }
                Ok(false) if !completed && attempts == 3 => {
                    self.emit_notice(Some("notice.receipt_retrying"), cx);
                }
                Ok(false) => {}
                Err(error) => self.emit_notice(Some(error), cx),
            }
        }
        let can_drain = !self.status.is_busy()
            && !self.catalog_loading
            && (self.cloud_ready || !self.agent.requires_cloud_ready());
        if can_drain && !self.agent.pending_acceptances().is_empty() {
            let previous = self.agent.active_session_id();
            match self.agent.run_accepted_once() {
                Ok(Some(run)) => {
                    if self.surface == StudioSurface::Home && previous.is_none()
                    {
                        // Draining in the background from a blank Home stage
                        // must not bind the user's next Home prompt to the
                        // drained session.
                        let _ = self.agent.clear_active();
                    }
                    self.sync_receipts();
                    self.refresh_chat_after_drain(cx);
                    if previous.as_deref() != Some(run.session_id.as_str()) {
                        self.emit_notice(Some("notice.accepted_ran"), cx);
                    }
                    return;
                }
                Ok(None) => {}
                Err(error) => self.emit_notice(Some(error), cx),
            }
        }
        self.sync_receipts();
        cx.notify();
    }

    pub fn open_session(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        self.open_session_with_focus_policy(id, false, cx);
    }

    pub(crate) fn open_session_with_focus_policy(
        &mut self,
        id: &str,
        preserve_card_focus: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.agent.session_role(id) == SessionRole::Worker {
            let root = self.agent.root_session_id(id);
            let title = self
                .agent
                .child_works(&root)
                .into_iter()
                .find(|w| w.work_id == id)
                .map_or_else(|| self.t("chat.bg_task_fallback"), |w| w.title);
            self.open_work_detail(&root, id, title, cx);
            return;
        }
        self.session_opened_by_user = true;
        // Reopening the current session must not round-trip its own draft.
        let same = self.agent.active_session_id().as_deref() == Some(id);
        if !same {
            self.stash_active_view_draft(cx);
        }
        match self.agent.select_session(id) {
            Ok(()) => {
                self.invalidate_submission(cx);
                if self.surface == StudioSurface::Board {
                    self.close_board_drawer_state(cx);
                    self.clear_preview_state(cx);
                } else if !same {
                    self.close_board_modal_state(cx);
                }
                if same {
                    if self.work_stage.is_active() {
                        self.return_to_router_stage(cx);
                    }
                } else {
                    self.close_all_popovers();
                    self.clear_pending_composer_inputs();
                    self.starter_confirm = None;
                    self.home_hero.reset_clicks();
                    if !preserve_card_focus {
                        self.pending_card_focus = None;
                        self.pending_card_scroll_target = None;
                        self.pending_card_focus_target = None;
                        self.pending_cards_expanded = false;
                        self.stale_attention_notice = None;
                    }
                    self.work_stage.reset_to_router();
                    self.revision_target = None;
                    self.restore_router_draft_for(id, cx);
                    self.reset_drawer(cx);
                }
                // The journal is global, but re-read it on every open so the
                // strip can never show a state older than the click that
                // brought the user here.
                self.sync_receipts();
                let bound_root = self.agent.active_bound_workspace();
                self.draft_workspace = None;
                self.surface = if self.host_owns_shell_top_bar
                    || self.agent.has_messages()
                    || !self.agent.root_pending_cards(id).is_empty()
                    || !self.agent.session_attention_items(id).is_empty()
                {
                    StudioSurface::Chat
                } else {
                    self.close_board_modal_state(cx);
                    StudioSurface::Home
                };
                if self.surface != StudioSurface::Home
                    && self.popover == ActivePopover::WorkspacePicker
                {
                    self.close_all_popovers();
                }
                let draft_mode = match self.surface {
                    StudioSurface::Home => {
                        crate::composer::ComposerSurfaceMode::HomeDraft
                    }
                    StudioSurface::Chat | StudioSurface::Board => {
                        crate::composer::ComposerSurfaceMode::ActiveChat
                    }
                };
                self.composer.update(cx, |composer, _| {
                    composer.sync_draft_context(draft_mode, Some(id));
                });
                self.sync_dialogue_memory_context(false, cx);
                self.sync_dialogue_memory_popovers(cx);
                self.refresh_active_workspace_availability();
                self.refresh_chat(cx);
                if !same {
                    self.sync_drawer_for_active_work_stage(cx);
                }
                self.refresh_active_context_reports();
                self.refresh_trace_cache(cx);
                self.refresh_mention_threads();
                self.emit_notice(
                    bound_root
                        .as_ref()
                        .filter(|root| !self.is_bound_workspace_available(root))
                        .map(|_| "project.folder_unavailable"),
                    cx,
                );
                cx.emit(StudioEvent::SessionsChanged);
                cx.emit(StudioEvent::SessionOpened(
                    self.agent.root_session_id(id),
                ));
                cx.notify();
            }
            Err(key) => self.emit_notice(Some(key), cx),
        }
    }

    /// Replace the file metadata projection without duplicating managed paths
    /// or reading disk on the UI thread.
    pub fn set_artifacts(
        &mut self,
        artifacts: Vec<crate::library::LibraryItem>,
        cx: &mut Context<'_, Self>,
    ) {
        self.feed
            .update(cx, |feed, cx| feed.set_artifacts(artifacts, cx));
        self.drawer
            .update(cx, crate::drawer::WorkbenchDrawer::prune_preview_sources);
        self.refresh_mention_deliverables(cx);
        if self.drawer.read(cx).is_open() {
            self.drawer
                .update(cx, |d, cx| d.refresh_drawer_metadata(cx));
            cx.notify();
        }
    }

    /// Explicit override bound to a specific session and real non-empty
    /// verification `report_id` (required by kernel `f8fb6b491`). Runs on a
    /// background worker with an in-flight guard so large SHA-256 hashes and
    /// `sync_all` never stall the GPUI frame or accept duplicate clicks.
    pub(crate) fn confirm_override_for_session(
        &mut self,
        session_id: &str,
        report_id: &str,
        artifact_path: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if report_id.trim().is_empty() {
            self.emit_notice(Some("verify.override.missing_report"), cx);
            return;
        }
        if !self.overriding_reports.insert(report_id.to_owned()) {
            return;
        }
        cx.notify();
        let expected_epoch = self.agent.service_epoch();
        let agent = self.agent.clone();
        let sid = session_id.to_owned();
        let rid = report_id.to_owned();
        let apath = artifact_path.to_owned();
        let guard_key = rid.clone();
        let job = cx.background_executor().spawn(async move {
            if agent.service_epoch() != expected_epoch {
                return (Err("notice.agent_busy"), Vec::new());
            }
            let result = agent.apply_card_action(CardAction::OverrideDeliver {
                session_id: sid,
                report_id: rid,
                artifact_path: apath,
            });
            let updates = agent.drain_updates();
            (result, updates)
        });
        cx.spawn(async move |weak, cx| {
            let (result, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                panel.overriding_reports.remove(guard_key.as_str());
                if panel.agent.service_epoch() != expected_epoch {
                    return;
                }
                panel.process_agent_updates(updates, cx);
                match result {
                    Ok(_) => {
                        panel.clear_board_override_ack(cx);
                        panel.refresh_chat(cx);
                        panel.refresh_board_snapshot(cx);
                        panel.emit_notice(None, cx);
                        cx.emit(StudioEvent::ArtifactsChanged);
                    }
                    Err(error) => panel.emit_notice(Some(error), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Resolve a durable artifact anchor only after the session projection is
    /// ready. The feed translates it to the visible virtual-list row.
    pub fn focus_artifact(
        &mut self,
        artifact_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        super::history_paging::focus_artifact_windowed(self, artifact_id, cx)
    }

    pub fn artifact_focus(
        &self,
        artifact_id: &str,
        cx: &gpui::App,
    ) -> Option<gpui::FocusHandle> {
        self.feed.read(cx).artifact_focus(artifact_id)
    }

    /// Refresh the projection after the host has deleted a conversation on a
    /// background worker. This method never mutates durable history itself.
    pub fn refresh_sessions_after_delete(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let sessions = self.agent.list_sessions();
        let live_ids: std::collections::HashSet<&str> =
            sessions.iter().map(|s| s.id.as_str()).collect();
        self.draft_quotes
            .retain(|sid, _| live_ids.contains(sid.as_str()));
        if let Some(tracked) =
            self.history_window.session_id().map(str::to_owned)
            && !live_ids.contains(tracked.as_str())
        {
            self.history_window.clear_for_deleted_session(&tracked);
        }
        self.feed.update(cx, |feed, _| {
            feed.retain_sessions(&live_ids);
        });
        if self.agent.active_session_id().is_none() {
            self.close_all_popovers();
            self.clear_pending_composer_inputs();
            self.active_quote = None;
            self.quote_session = None;
            self.invalidate_submission(cx);
            self.close_board_modal_state(cx);
            self.clear_isolated_memory_qa(cx);
            self.reset_drawer(cx);
            self.work_stage.reset_to_router();
            self.revision_target = None;
            self.pending_cards_expanded = false;
            self.surface = self.empty_chat_surface();
            self.apply_draft_workspace(None);
            self.composer.update(cx, |composer, _| {
                composer.clear_transient_state();
            });
            self.composer.update(cx, |composer, _| {
                composer.sync_draft_context(
                    crate::composer::ComposerSurfaceMode::HomeDraft,
                    None,
                );
            });
            self.set_prompt_text("", cx);
        } else {
            let still_exists = |id: &str| {
                sessions.iter().any(|session| {
                    session.id == id
                        || (self.agent.session_role(&session.id)
                            == flowy_agent::SessionRole::Router
                            && self
                                .agent
                                .child_works(&session.id)
                                .iter()
                                .any(|work| work.work_id == id))
                })
            };
            let active_sid = self.agent.active_session_id();
            let stale_work_stage = match &self.work_stage.active_view {
                crate::work_stage::ActiveWorkView::WorkSession {
                    root_session_id,
                    work_id,
                    ..
                } => {
                    active_sid.as_deref() != Some(root_session_id.as_str())
                        || !still_exists(root_session_id)
                        || !still_exists(work_id)
                }
                #[cfg(test)]
                crate::work_stage::ActiveWorkView::ReadOnlyReceipt {
                    root_session_id: Some(root_id),
                    ..
                } => {
                    active_sid.as_deref() != Some(root_id.as_str())
                        || !still_exists(root_id)
                }
                _ => false,
            };
            let stale_revision_target =
                self.revision_target.as_ref().is_some_and(|t| {
                    !still_exists(&t.root_session_id)
                        || !still_exists(&t.work_id)
                });
            let (changed, close_popovers, needs_ctx) =
                self.drawer.update(cx, |d, cx| {
                    d.evict_missing_session_inspectors_local(still_exists, cx)
                });
            if stale_work_stage {
                self.work_stage.reset_to_router();
                self.revision_target = None;
                self.clear_pending_composer_inputs();
                if let Some(sid) = active_sid.as_deref() {
                    self.restore_router_draft_for(sid, cx);
                }
            } else if stale_revision_target {
                self.revision_target = None;
            }
            self.sync_drawer_host_quiet(cx);
            if close_popovers {
                self.close_all_popovers();
            }
            if needs_ctx {
                self.refresh_active_context_reports();
            }
            if changed {
                self.refresh_trace_cache(cx);
            } else if needs_ctx {
                self.sync_drawer_host_quiet(cx);
            }
        }
        self.refresh_chat(cx);
        self.refresh_board_snapshot(cx);
        cx.emit(StudioEvent::SessionsChanged);
        cx.notify();
    }

    pub fn open_artifact_source(
        &mut self,
        session_id: &str,
        artifact_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), &'static str> {
        let target_root = self.agent.root_session_id(session_id);
        if !self
            .agent
            .list_sessions()
            .iter()
            .any(|session| session.id == target_root)
        {
            return Err("library.source.unavailable");
        }
        let previous = self.agent.active_session_id();
        let switching_root = previous.as_deref() != Some(target_root.as_str());
        if switching_root {
            self.stash_active_view_draft(cx);
        }
        self.agent.select_session(&target_root)?;
        self.invalidate_submission(cx);
        self.refresh_chat(cx);
        if !self.focus_artifact(artifact_id, cx) {
            if let Some(previous) = previous {
                let _ = self.agent.select_session(&previous);
            } else {
                let _ = self.agent.clear_active();
            }
            self.refresh_chat(cx);
            return Err("library.source.unavailable");
        }
        if switching_root {
            self.work_stage.reset_to_router();
            self.revision_target = None;
            self.composer.update(cx, |composer, _| {
                composer.sync_draft_context(
                    crate::composer::ComposerSurfaceMode::ActiveChat,
                    Some(&target_root),
                );
            });
            self.restore_router_draft_for(&target_root, cx);
        } else {
            self.return_to_router_stage(cx);
        }
        self.draft_workspace = None;
        self.close_all_popovers();
        self.session_opened_by_user = true;
        self.surface = StudioSurface::Chat;
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.refresh_active_workspace_availability();
        self.close_board_drawer_state(cx);
        self.reset_drawer(cx);
        self.refresh_active_context_reports();
        self.refresh_trace_cache(cx);
        self.emit_notice(None, cx);
        cx.emit(StudioEvent::SessionOpened(target_root));
        cx.emit(StudioEvent::SessionsChanged);
        cx.notify();
        Ok(())
    }

    /// Render and focus the session that the host has already selected and
    /// verified on a worker. This method only reads the in-memory projection.
    pub fn show_selected_artifact(
        &mut self,
        artifact_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), &'static str> {
        self.invalidate_submission(cx);
        self.refresh_chat(cx);
        if !self.focus_artifact(artifact_id, cx) {
            return Err("library.source.unavailable");
        }
        self.draft_workspace = None;
        self.close_all_popovers();
        self.session_opened_by_user = true;
        self.surface = StudioSurface::Chat;
        if self.work_stage.is_active() {
            let active_id = self.agent.active_session_id();
            let same_root = active_id.is_some()
                && self.work_stage.active_view.root_session_id()
                    == active_id.as_deref();
            if same_root {
                self.return_to_router_stage(cx);
            } else {
                self.work_stage.reset_to_router();
                self.revision_target = None;
                self.clear_pending_composer_inputs();
                if let Some(sid) = active_id.as_deref() {
                    self.restore_router_draft_for(sid, cx);
                }
            }
        }
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.refresh_active_workspace_availability();
        self.close_board_drawer_state(cx);
        self.reset_drawer(cx);
        self.refresh_active_context_reports();
        self.refresh_trace_cache(cx);
        self.emit_notice(None, cx);
        if let Some(active_id) = self.agent.active_session_id() {
            cx.emit(StudioEvent::SessionOpened(
                self.agent.root_session_id(&active_id),
            ));
        }
        cx.emit(StudioEvent::SessionsChanged);
        cx.notify();
        Ok(())
    }

    /// Whether the user opened a conversation in this run. The app shell uses
    /// this to keep launch on Home while still restoring an opened session.
    pub const fn session_opened_by_user(&self) -> bool {
        self.session_opened_by_user
    }

    pub fn clear_thread(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(sid) = self.agent.active_session_id() {
            self.draft_quotes.remove(&sid);
        }
        self.active_quote = None;
        self.quote_session = None;
        self.new_task(cx);
    }

    /// Syncs whether the left dock sidebar is visible so the embedded top bar
    /// and right drawer clamp adapt cleanly.
    pub fn set_dock_visible(
        &mut self,
        visible: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.shell_nav.dock_visible != visible {
            self.shell_nav.dock_visible = visible;
            cx.notify();
        }
    }

    /// Syncs shell navigation state (dock visibility + back/forward availability)
    /// rendered by the embedded top bar when the left dock is collapsed.
    pub fn sync_shell_nav(
        &mut self,
        state: flowy_ui::ShellNavState,
        cx: &mut Context<'_, Self>,
    ) {
        if self.shell_nav != state {
            self.shell_nav = state;
            cx.notify();
        }
    }

    /// Controls whether the outer host mounts global status popovers (`Credits`
    /// and `EnvStatus`) at the window root instead of inside `StudioPanel`.
    pub const fn set_host_owns_global_popovers(&mut self, owned: bool) {
        self.host_owns_global_popovers = owned;
    }

    /// Whether the active main-stage Router conversation has an unfolded tail
    /// that can be folded via [`Self::fold_current_section`].
    #[must_use]
    pub fn can_fold_current_section(&self) -> bool {
        if self.work_stage.is_active() {
            return false;
        }
        let Some(sid) = self.agent.active_session_id() else {
            return false;
        };
        if self.agent.session_role(&sid) == SessionRole::Worker {
            return false;
        }
        self.agent.fold_state(&sid).can_fold
    }

    /// Persists a section-fold boundary (or pending intent if the Router's own
    /// user turn is streaming) for the active main-stage conversation (`R04`).
    ///
    /// Never calls `clear_active`, never clears composer draft/attachments/quote,
    /// and never creates a new root session.
    pub fn fold_current_section(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> Result<FoldSectionOutcome, &'static str> {
        if self.work_stage.is_active() {
            return Err("notice.agent_failed");
        }
        let Some(sid) = self.agent.active_session_id() else {
            return Ok(FoldSectionOutcome::EmptySection);
        };
        match self.agent.request_fold_section(&sid) {
            Ok(outcome) => {
                self.sync_feed_fold_state(&sid, cx);
                cx.notify();
                Ok(outcome)
            }
            Err(err) => {
                self.emit_notice(Some(err), cx);
                Err(err)
            }
        }
    }

    /// Returns to the bound personal-space primary Router if one exists,
    /// without creating a ghost Router or claiming legacy multi-root fixtures.
    pub fn open_primary_router(&mut self, cx: &mut Context<'_, Self>) {
        self.show_primary_router(false, cx);
    }

    /// The top bar hides the live chat without detaching its session. Selecting
    /// it again must not persist the index or invalidate an in-flight submission.
    pub fn resume_primary_chat(&mut self, cx: &mut Context<'_, Self>) {
        self.show_primary_router(true, cx);
    }

    fn show_primary_router(
        &mut self,
        resume: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(router_id) = self.agent.primary_router_id() {
            if resume
                && self.surface == StudioSurface::Chat
                && !self.work_stage.is_active()
                && self.agent.active_session_id().as_deref()
                    == Some(router_id.as_str())
            {
                return;
            }
            self.open_session(&router_id, cx);
            self.sync_feed_fold_state(&router_id, cx);
            return;
        }
        if self.work_stage.is_active() {
            self.return_to_router_stage(cx);
        } else if self.agent.active_session_id().is_none() {
            self.set_surface(StudioSurface::Home, cx);
        } else if self.host_owns_shell_top_bar || self.agent.has_messages() {
            self.set_surface(StudioSurface::Chat, cx);
        }
    }

    /// Navigates directly to a message anchor inside a Router or Worker
    /// session (`D08` / `R06` / `FIX-05`), pre-validating target identity and
    /// anchor existence before mutating active view, draft, send target, or
    /// drawer preview state.
    pub fn open_message_in_session(
        &mut self,
        session_id: &str,
        expected_root_session_id: Option<&str>,
        expected_work_id: Option<&str>,
        anchor: ChatHistoryAnchor,
        fold_boundary_id: Option<&str>,
        cx: &mut Context<'_, Self>,
    ) -> Result<(), &'static str> {
        let target_root = self.agent.root_session_id(session_id);
        if expected_root_session_id
            .is_some_and(|expected| expected != target_root)
        {
            return Err("notice.quote_target_missing");
        }
        let root_exists = self
            .agent
            .list_sessions()
            .iter()
            .any(|session| session.id == target_root);
        if !root_exists {
            return Err("library.source.unavailable");
        }
        if self.agent.active_session_id().as_deref()
            != Some(target_root.as_str())
        {
            return Err("notice.work_cross_root_blocked");
        }
        let is_worker_target = expected_work_id.is_some()
            || (session_id != target_root
                && self.agent.session_role(session_id) == SessionRole::Worker);
        if is_worker_target {
            if expected_work_id.is_some_and(|wid| wid != session_id)
                || session_id == target_root
                || self.agent.session_role(session_id) != SessionRole::Worker
            {
                return Err("notice.quote_target_missing");
            }
            let work = self
                .agent
                .child_works(&target_root)
                .into_iter()
                .find(|item| item.work_id == session_id)
                .ok_or("library.source.unavailable")?;
            let snap = self.agent.session_inspector_snapshot(session_id, false);
            crate::work_stage::resolve_work_stage_anchor(
                &snap.lines,
                &snap.turn_status,
                &anchor,
                &self.i18n,
            )
            .ok_or("notice.quote_target_missing")?;
            if self.open_work_detail(&target_root, session_id, work.title, cx) {
                self.drawer.update(cx, |drawer, cx| {
                    drawer.inspector_scroll.set_offset(gpui::Point::default());
                    drawer.inspector_anchor =
                        Some((session_id.to_owned(), anchor));
                    cx.notify();
                });
                return Ok(());
            }
            return Err("library.source.unavailable");
        }
        let probe = self.agent.chat_history_window(&ChatHistoryWindowRequest {
            session_id: target_root.clone(),
            view_instance: 0,
            request_seq: 0,
            direction: ChatHistoryDirection::Around(anchor.clone()),
            max_turns: 1,
            max_bytes: 64 * 1024,
            known_revision: None,
            known_summary_revision: None,
        });
        if matches!(
            probe.outcome,
            ChatHistoryWindowOutcome::SessionMissing
                | ChatHistoryWindowOutcome::TargetMissing
                | ChatHistoryWindowOutcome::AnchorMissing
        ) {
            return Err("notice.quote_target_missing");
        }
        let same_active_router = !self.work_stage.is_active()
            && self.surface == StudioSurface::Chat
            && self.agent.active_session_id().as_deref()
                == Some(target_root.as_str());
        let return_anchor = same_active_router
            .then(|| self.feed.read(cx).capture_current_return_anchor())
            .flatten();
        if let Some(boundary_id) = fold_boundary_id {
            self.feed.update(cx, |feed, cx| {
                feed.expand_fold_section_for_session(
                    &target_root,
                    boundary_id,
                    cx,
                );
            });
        }
        self.open_session(&target_root, cx);
        if self.agent.active_session_id().as_deref()
            != Some(target_root.as_str())
        {
            return Err("notice.session_storage_failed");
        }
        self.sync_feed_fold_state(&target_root, cx);
        if self.surface != StudioSurface::Chat {
            self.surface = StudioSurface::Chat;
        }
        let focused = self.feed.update(cx, |feed, cx| {
            feed.focus_message_anchor(&anchor, return_anchor, cx)
        });
        cx.notify();
        if focused {
            Ok(())
        } else {
            Err("notice.quote_target_missing")
        }
    }

    pub(super) fn sync_feed_fold_state(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let state = self.agent.fold_state(session_id);
        let is_worker =
            self.agent.session_role(session_id) == SessionRole::Worker;
        self.cached_can_fold = !is_worker && state.can_fold;
        let pending = state.pending.map(|intent| intent.target_turn_id);
        self.last_fold_sync_session = Some(session_id.to_owned());
        self.pending_fold_active = pending.is_some();
        self.fold_state_dirty = false;
        self.feed.update(cx, |feed, cx| {
            feed.set_fold_state(
                Some(session_id),
                state.boundaries,
                pending,
                cx,
            );
        });
    }
}
