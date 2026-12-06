//! Visual Board, Flowchart Modal, local environment, popover reset, and
//! decoupled task control actions (`cancel_task` / `apply_card_action`) on
//! `StudioPanel`.

use flowy_agent::{
    AttentionItem, AttentionKind, AttentionTargetResolution, CancelOutcome,
    CardAction, CardActionOutcome, ReceiptState, TaskTarget,
};
use gpui::{Context, Window};

use crate::panel::{ActivePopover, StudioPanel, StudioSurface};

/// Target specification used identically by all 4 attention entry points
/// (original chat question, background queue, sidebar dock, and Progress Board).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttentionNavTarget {
    pub root_session_id: String,
    pub owner_session_id: Option<String>,
    pub card_id: Option<String>,
    pub receipt_id: Option<String>,
    pub event_key: Option<String>,
    pub fallback_title: Option<String>,
}

impl AttentionNavTarget {
    #[must_use]
    pub fn from_item(item: &AttentionItem) -> Self {
        Self {
            root_session_id: item.root_session_id.clone(),
            owner_session_id: Some(item.owner_session_id.clone()),
            card_id: item.card_id.clone(),
            receipt_id: item.receipt_id.clone(),
            event_key: Some(item.event_key.clone()),
            fallback_title: (!item.title.trim().is_empty())
                .then(|| item.title.clone()),
        }
    }
}

/// Inline status banner shown when a targeted card or task is already resolved,
/// superseded, archived, or missing — preventing blind fallback to card #1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleAttentionNotice {
    pub root_session_id: String,
    pub owner_session_id: Option<String>,
    pub title: String,
    pub detail_key: &'static str,
}

/// Validates and opens a local file in the OS default application.
///
/// Checks `can_open_with_default_app` both before and after canonical local
/// file resolution (closing TOCTOU symlink-to-executable swap windows).
pub fn open_safe_local_file(path: &str) -> Result<(), &'static str> {
    let safe_path = flowy_agent::can_open_with_default_app(path)
        .then(|| crate::ports::resolve_safe_local_file(path))
        .flatten()
        .filter(|canon| {
            canon
                .to_str()
                .is_some_and(flowy_agent::can_open_with_default_app)
        })
        .ok_or("library.error.open")?;
    open::that(&safe_path).map_err(|_| "library.error.open")
}

impl StudioPanel {
    /// Synchronizes both claimable pending receipts (for legacy tests/counts)
    /// and all non-terminal visible receipts (`Queued`/`Running`/`Retrying`/
    /// `Quarantined`/`Dead`) from the kernel's durable journal.
    pub(crate) fn sync_receipts(&mut self) {
        self.pending_receipts = self.agent.pending_acceptances();
        self.visible_receipts = self.agent.visible_acceptances();
        self.dismissed_receipt_ids = self.agent.dismissed_receipt_ids();
        self.refresh_popover_works();
        if let Some(sid) = self.agent.active_session_id() {
            let root = self.agent.root_session_id(&sid);
            self.active_attentions = self
                .all_attentions_map
                .get(&root)
                .into_iter()
                .flatten()
                .filter(|item| root == sid || item.owner_session_id == sid)
                .cloned()
                .collect();
        } else {
            self.active_attentions.clear();
        }
    }

    /// Whether `path` is an existing safe local regular file allowed to launch
    /// in the OS default application (blocks executables/scripts, UNC shares,
    /// device namespaces, symlinks, and NTFS reparse points).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn can_open_file_externally(path: &str) -> bool {
        flowy_agent::can_open_with_default_app(path)
            && crate::ports::resolve_safe_local_file(path).is_some_and(
                |canon| {
                    canon
                        .to_str()
                        .is_some_and(flowy_agent::can_open_with_default_app)
                },
            )
    }

    /// Opens `path` in the OS default application after verifying the
    /// safe-extension allowlist before AND after resolving the canonical local
    /// file path (closes TOCTOU symlink-to-executable swap windows).
    pub(crate) fn open_file_externally(
        &mut self,
        path: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(notice) = open_safe_local_file(path) {
            self.emit_notice(Some(notice), cx);
        }
    }

    /// Clears cloud credentials, stops any in-flight submission, applies the
    /// disconnected config (locking out autonomous drain), synchronously
    /// cancels all running sessions and non-terminal receipts, and resets UI v2
    /// overlays, filters, cache, and retry state on sign-out.
    pub fn prepare_for_sign_out(
        &mut self,
        disconnected: flowy_agent::LlmConfig,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(stop) = &self.submission_stop {
            stop.store(true, std::sync::atomic::Ordering::Release);
        }
        self.invalidate_submission(cx);
        self.cloud_ready = false;
        self.catalog_loading = false;
        self.catalog = flowy_agent::ProviderCatalog::new();
        self.tiers.clear();
        self.plan = flowy_agent::Plan::Free;
        self.credits = crate::CreditsViewState::Unavailable;
        self.board_credits
            .reset_for_mode(crate::BillingMode::SignedOut);
        self.retrying_receipts.clear();
        self.pending_card_selected.clear();
        self.resolving_cards.clear();
        self.dismissing_attentions.clear();
        self.pending_card_focus = None;
        self.pending_card_scroll_target = None;
        self.pending_card_focus_target = None;
        self.stale_attention_notice = None;
        self.expanded_reason_keys.clear();
        self.retrying_delivery = None;
        self.revision_target = None;
        self.close_all_popovers();
        self.board_state.reset_for_sign_out();
        self.reset_drawer();
        self.cached_trace = None;
        // Apply disconnected config first so autonomous drain cannot claim new
        // receipts while we synchronously cancel in-flight work.
        let _ = self.agent.apply_config(disconnected);
        let mut busy = self.agent.busy_session_ids();
        if busy.is_empty()
            && let Some(active) = self.agent.active_session_id()
        {
            busy.push(active);
        }
        for session_id in busy {
            let _ = self.agent.cancel_task(TaskTarget::Session(session_id));
        }
        for (receipt, state) in self.agent.visible_acceptances() {
            if matches!(
                state,
                ReceiptState::Queued
                    | ReceiptState::Running
                    | ReceiptState::Retrying
            ) {
                let _ = self.agent.cancel_task(TaskTarget::Receipt(receipt.id));
            }
        }
        self.sync_receipts();
        self.refresh_local_env();
        self.refresh_board_snapshot();
        cx.notify();
    }

    /// Rebinds new sessions to the default isolated workspace without
    /// discarding the user's in-progress composer draft.
    pub(crate) fn bind_default_workspace(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.draft_workspace.is_none()
            && self.agent.active_session_id().is_none()
        {
            self.apply_draft_workspace(None);
            self.refresh_local_env();
            cx.notify();
            return;
        }
        let clear_error = if self.agent.active_session_id().is_some() {
            self.agent.clear_active().err()
        } else {
            None
        };
        self.invalidate_submission(cx);
        self.revision_target = None;
        self.board_state.close_modal();
        self.reset_drawer();
        self.apply_draft_workspace(None);
        if self.surface == StudioSurface::Chat {
            self.surface = StudioSurface::Home;
            self.refresh_chat(cx);
        }
        self.refresh_popover_works();
        self.refresh_local_env();
        self.emit_notice(clear_error, cx);
        cx.emit(crate::panel::StudioEvent::SessionsChanged);
        cx.notify();
    }

    /// Resolves whichever session (or synthetic unassigned bucket) is currently
    /// displaying the window-root Trace modal across Progress Board or Chat.
    #[must_use]
    pub(crate) fn active_trace_session_id(&self) -> Option<String> {
        if matches!(self.surface, StudioSurface::Board | StudioSurface::Chat)
            && let Some(crate::board::state::BoardModal::AgentTrace {
                session_id,
                ..
            }) = &self.board_state.active_modal
        {
            return Some(session_id.clone());
        }
        None
    }

    /// Resolves whichever session is actively displaying either the window-root
    /// `BoardModal::AgentTrace` modal or the drawer `DrawerTabId::Diagnostics`
    /// tab. Returns `None` when neither is open so `cached_diagnostics` is freed.
    #[must_use]
    pub(crate) fn active_diagnostics_session_id(&self) -> Option<String> {
        if let Some(modal_sid) = self.active_trace_session_id() {
            return Some(modal_sid);
        }
        if matches!(self.surface, StudioSurface::Home | StudioSurface::Chat)
            && self.drawer_open
            && self.drawer_deck.active()
                == &crate::drawer::DrawerTabId::Diagnostics
        {
            return self
                .diagnostics_drawer
                .session_id
                .clone()
                .or_else(|| self.agent.active_session_id());
        }
        None
    }

    /// Recomputes the dirty-cached redacted Trace rows AND Diagnostics spans
    /// for an explicit session.
    pub(crate) fn refresh_trace_cache_for(&mut self, session_id: &str) {
        let entries = crate::ports::collect_session_traces(
            &self.agent,
            session_id,
            &self.visible_receipts,
        );
        self.cached_trace = Some((session_id.to_owned(), entries));
        self.refresh_diagnostics_cache_for(session_id);
    }

    /// Recomputes the dirty-cached Diagnostics spans for an explicit session.
    pub(crate) fn refresh_diagnostics_cache_for(&mut self, session_id: &str) {
        let active_status = (self.agent.active_session_id().as_deref()
            == Some(session_id))
        .then_some(&self.status);
        let spans = crate::ports::collect_session_diagnostics(
            &self.agent,
            session_id,
            &self.visible_receipts,
            active_status,
        );
        self.cached_diagnostics = Some((session_id.to_owned(), spans));
    }

    /// Recomputes or clears `cached_diagnostics` according to the strict memory
    /// invariant (`None` whenever neither Diagnostics tab nor `AgentTrace` modal
    /// is open).
    pub(crate) fn refresh_diagnostics_cache(&mut self) {
        let Some(session_id) = self.active_diagnostics_session_id() else {
            self.cached_diagnostics = None;
            self.diagnostics_drawer.sync_stamp = None;
            return;
        };
        self.refresh_diagnostics_cache_for(&session_id);
    }

    /// Returns the cached Router (or primary) context report for `active_sid`
    /// without touching `AgentHandle` locks during render.
    #[must_use]
    pub(crate) fn active_router_context_report(
        &self,
        active_sid: Option<&str>,
    ) -> Option<&crate::board::context_report::AgentContextReport> {
        let sid = active_sid?;
        self.cached_active_context_reports
            .as_ref()
            .filter(|(cached_sid, _)| cached_sid == sid)
            .and_then(|(_, reports)| {
                reports
                    .iter()
                    .find(|report| {
                        report.agent_id == crate::board::state::ROUTER_AGENT_ID
                    })
                    .or_else(|| reports.first())
            })
    }

    /// Recomputes the dirty-cached context reports directly for the active
    /// conversation without relying on a potentially stale global `board_snapshot`,
    /// so `Render::render` never allocates or recomputes context estimates.
    pub(crate) fn refresh_active_context_reports(&mut self) {
        use crate::ports::BoardDataSource as _;
        let Some(active_sid) = self.agent.active_session_id() else {
            self.cached_active_context_reports = None;
            return;
        };
        let root_sid = self.agent.root_session_id(&active_sid);
        let default_label = self.t("studio.space_default_sub");
        let i18n = self.i18n.clone();
        let reports = self
            .agent
            .build_session_board_group(
                &root_sid,
                &self.visible_receipts,
                &default_label,
                &|key| i18n.t(key),
            )
            .map(|group| self.build_session_context_reports(&group));
        self.cached_active_context_reports =
            reports.map(|list| (active_sid, list));
    }

    /// Updates `cached_active_context_reports` from a freshly rebuilt
    /// `self.board_snapshot` so `refresh_board_snapshot()` avoids double work.
    fn sync_active_context_reports_from_board_snapshot(&mut self) {
        let Some(active_sid) = self.agent.active_session_id() else {
            self.cached_active_context_reports = None;
            return;
        };
        let root_sid = self.agent.root_session_id(&active_sid);
        let reports = self
            .board_snapshot
            .sessions
            .iter()
            .find(|group| group.session_id == root_sid)
            .map(|group| self.build_session_context_reports(group));
        self.cached_active_context_reports =
            reports.map(|list| (active_sid, list));
    }

    /// Recomputes the dirty-cached redacted Trace rows for the open Trace modal
    /// and keeps `cached_diagnostics` synchronized (never called inside `Render::render`).
    pub(crate) fn refresh_trace_cache(&mut self) {
        if let Some(session_id) = self.active_trace_session_id() {
            self.refresh_trace_cache_for(&session_id);
        } else {
            self.cached_trace = None;
            self.refresh_diagnostics_cache();
        }
    }

    /// Overlay scope identifier of the currently open Studio popover, if any.
    #[must_use]
    pub const fn active_popup_scope(&self) -> Option<&'static str> {
        self.popover.scope()
    }

    /// Overlay scope identifier of the active window-root Board/Chat modal, if any.
    #[must_use]
    pub fn active_board_modal_scope(&self) -> Option<&'static str> {
        let modal = self.board_state.active_modal.as_ref()?;
        let allowed =
            matches!(self.surface, StudioSurface::Board | StudioSurface::Chat);
        allowed.then(|| modal.scope())
    }

    /// Opens the window-root `BoardModal::ContextDetail` modal (560px fixed
    /// height) for `session_id` / `agent_id` from Chat or Board surfaces.
    pub(crate) fn open_session_context_modal(
        &mut self,
        session_id: String,
        agent_id: String,
        focus_category: crate::board::context_report::ContextCategoryKind,
        cx: &mut Context<'_, Self>,
    ) {
        if !matches!(self.surface, StudioSurface::Board | StudioSurface::Chat)
            || session_id.trim().is_empty()
        {
            return;
        }
        let root_sid = self.agent.root_session_id(&session_id);
        let target_agent = if agent_id.trim().is_empty() {
            crate::board::state::ROUTER_AGENT_ID.to_owned()
        } else {
            agent_id
        };
        self.open_board_context_detail(
            target_agent,
            root_sid,
            focus_category,
            cx,
        );
    }

    /// Opens the window-root `BoardModal::AgentTrace` modal for `session_id`
    /// from Chat (right drawer) or Board surfaces and primes `cached_trace`.
    pub(crate) fn open_session_trace_modal(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if !matches!(self.surface, StudioSurface::Board | StudioSurface::Chat)
            || session_id.trim().is_empty()
        {
            return;
        }
        if let Some(worker) = self
            .board_snapshot
            .sessions
            .iter()
            .flat_map(|group| group.child_workers.iter())
            .find(|worker| worker.session_id == session_id)
        {
            self.open_board_agent_trace(
                worker.session_id.clone(),
                session_id,
                worker.title.clone(),
                worker.live_activity.role,
                cx,
            );
            return;
        }
        if self.agent.session_role(&session_id)
            == flowy_agent::SessionRole::Worker
        {
            let root_id = self.agent.root_session_id(&session_id);
            let title = self
                .agent
                .child_works(&root_id)
                .into_iter()
                .find(|work| work.work_id == session_id)
                .map_or_else(
                    || self.t("chat.bg_task_fallback"),
                    |work| work.title,
                );
            self.open_board_agent_trace(
                session_id.clone(),
                session_id,
                title,
                crate::ports::AgentPersonaRole::Helper,
                cx,
            );
            return;
        }
        let agent_title = self.t("board.lead_assistant_name");
        self.open_board_agent_trace(
            crate::board::state::ROUTER_AGENT_ID.to_owned(),
            session_id,
            agent_title,
            crate::ports::AgentPersonaRole::Lead,
            cx,
        );
    }

    /// Opens the Progress Board Agent Execution Trace modal and primes `cached_trace`.
    pub(crate) fn open_board_agent_trace(
        &mut self,
        agent_id: String,
        session_id: String,
        agent_title: String,
        role: crate::ports::AgentPersonaRole,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        self.board_state
            .trace_modal_scroll_handle
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        self.board_state.open_agent_trace(
            agent_id,
            session_id.clone(),
            agent_title,
            role,
        );
        self.refresh_trace_cache_for(&session_id);
        cx.notify();
    }

    /// Opens the Progress Board Context Usage Detail modal focused on `focus_category`.
    pub(crate) fn open_board_context_detail(
        &mut self,
        agent_id: String,
        session_id: String,
        focus_category: crate::board::context_report::ContextCategoryKind,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        self.board_state.open_context_detail(
            agent_id,
            session_id,
            focus_category,
        );
        cx.notify();
    }

    /// Closes any active window-root Progress Board modal cleanly.
    pub fn close_board_modal(&mut self, cx: &mut Context<'_, Self>) {
        if self.board_state.active_modal.take().is_some() {
            self.refresh_trace_cache();
            cx.notify();
        }
    }

    /// Whether a host-mounted global status popover (`Credits` or `EnvStatus`)
    /// is currently open.
    #[must_use]
    pub const fn has_global_status_popover(&self) -> bool {
        matches!(
            self.popover,
            ActivePopover::Credits | ActivePopover::EnvStatus
        )
    }

    /// Dismisses whichever Studio popover, Board modal, or Board narrow drawer matches `scope`.
    /// Returns `true` when state changed and notified observers.
    pub fn dismiss_overlay(
        &mut self,
        scope: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if matches!(scope, "board-agent-trace" | "board-context-detail") {
            if self.active_board_modal_scope() == Some(scope) {
                self.close_board_modal(cx);
                return true;
            }
            return false;
        }
        if scope == "board-inspector-drawer" {
            if !self.has_board_drawer() {
                return false;
            }
            self.close_board_drawer(cx);
            return true;
        }
        if (scope == "credit-card" && self.popover == ActivePopover::Credits)
            || self.popover.scope() == Some(scope)
        {
            self.close_all_popovers();
            cx.notify();
            return true;
        }
        false
    }

    /// Closes all mutually exclusive transient popovers in one place so new
    /// cockpit menus cannot be missed by navigation or dialog transitions.
    pub fn close_all_popovers(&mut self) {
        self.popover = ActivePopover::None;
        self.add_menu_page = crate::panel::AddMenuPage::Root;
        self.credits_close = None;
    }

    pub(crate) fn toggle_popover(&mut self, next: ActivePopover) {
        self.credits_close = None;
        self.add_menu_page = crate::panel::AddMenuPage::Root;
        self.popover = if self.popover == next {
            ActivePopover::None
        } else {
            next
        };
        if matches!(self.popover, ActivePopover::WorkspacePicker) {
            self.refresh_recent_workspace_availability();
        }
    }

    pub(crate) fn open_popover(&mut self, next: ActivePopover) {
        self.credits_close = None;
        self.add_menu_page = crate::panel::AddMenuPage::Root;
        self.popover = next;
        if matches!(self.popover, ActivePopover::WorkspacePicker) {
            self.refresh_recent_workspace_availability();
        }
    }

    /// Probes the active session's bound external workspace once outside
    /// `Render::render` and caches the result for header pill display.
    pub(crate) fn refresh_active_workspace_availability(&mut self) {
        self.active_workspace_status =
            self.agent.active_bound_workspace().map(|root| {
                let key = crate::workspaces::lexical_path_key(&root);
                let ok = crate::workspaces::root_available(&root);
                (key, ok)
            });
    }

    /// Reads the cached availability for `root` without touching disk.
    #[must_use]
    pub(crate) fn is_bound_workspace_available(
        &self,
        root: &std::path::Path,
    ) -> bool {
        let key = crate::workspaces::lexical_path_key(root);
        self.active_workspace_status
            .as_ref()
            .filter(|(cached_key, _)| cached_key == &key)
            .is_none_or(|(_, ok)| *ok)
    }

    /// Probes MRU workspace folders once on popover open / workspace mutation
    /// so `WorkspacePicker` renders with zero per-frame filesystem I/O.
    pub(crate) fn refresh_recent_workspace_availability(&mut self) {
        self.recent_workspace_unavailable = self
            .recent_workspaces
            .iter()
            .filter(|ws| !crate::workspaces::root_available(&ws.root))
            .map(|ws| crate::workspaces::lexical_path_key(&ws.root))
            .collect();
    }

    /// Returns whether a recent workspace entry was last probed unavailable
    /// (pure in-memory lookup).
    #[must_use]
    pub(crate) fn is_recent_workspace_unavailable(
        &self,
        root: &std::path::Path,
    ) -> bool {
        let key = crate::workspaces::lexical_path_key(root);
        self.recent_workspace_unavailable.contains(&key)
    }

    #[must_use]
    pub(crate) const fn is_model_menu_open(&self) -> bool {
        matches!(self.popover, ActivePopover::ModelMenu)
    }

    #[must_use]
    pub(crate) const fn is_bg_tasks_open(&self) -> bool {
        matches!(self.popover, ActivePopover::BgTasks)
    }

    #[must_use]
    pub(crate) const fn is_add_menu_open(&self) -> bool {
        matches!(self.popover, ActivePopover::AddMenu)
    }

    #[must_use]
    pub(crate) const fn is_workspace_menu_open(&self) -> bool {
        matches!(self.popover, ActivePopover::WorkspacePicker)
    }

    pub(crate) fn cancel_task_target(
        &self,
        target: TaskTarget,
        cx: &Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        let job = cx.background_executor().spawn(async move {
            let outcome = agent.cancel_task(target);
            let updates = agent.drain_updates();
            (outcome, updates)
        });
        cx.spawn(async move |weak, cx| {
            let (outcome, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                panel.process_agent_updates(updates, cx);
                match outcome {
                    Ok(
                        CancelOutcome::Cancelled
                        | CancelOutcome::AlreadySettled,
                    ) => {
                        panel.sync_receipts();
                        panel.refresh_chat(cx);
                        panel.refresh_board_snapshot();
                    }
                    Ok(CancelOutcome::FinalizingNotCancellable) => {
                        panel.emit_notice(Some("notice.cancel_finalizing"), cx);
                    }
                    Err(error) => {
                        panel.emit_notice(Some(error), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Requests a graceful stop for one specific session, routing strictly by
    /// session role (`Worker` -> `cancel_work`, `Router` -> `stop_router_reply`,
    /// `Standard` -> `cancel_task`) without coupling to the focused session (Q6).
    pub(crate) fn stop_session_turn(
        &self,
        session_id: &str,
        cx: &Context<'_, Self>,
    ) {
        match self.agent.session_role(session_id) {
            flowy_agent::SessionRole::Worker => {
                let root_id = self.agent.root_session_id(session_id);
                self.cancel_child_work(&root_id, session_id, cx);
            }
            flowy_agent::SessionRole::Router => {
                self.stop_router_reply_target(session_id, cx);
            }
            flowy_agent::SessionRole::Standard => {
                self.cancel_task_target(
                    TaskTarget::Session(session_id.to_owned()),
                    cx,
                );
            }
        }
    }

    fn run_stop_work_action<F>(
        &self,
        sync_receipts: bool,
        op: F,
        cx: &Context<'_, Self>,
    ) where
        F: FnOnce(
                &flowy_agent::AgentHandle,
            )
                -> Result<flowy_agent::StopWorkResult, &'static str>
            + Send
            + 'static,
    {
        let agent = self.agent.clone();
        let job = cx.background_executor().spawn(async move {
            let outcome = op(&agent);
            let updates = agent.drain_updates();
            (outcome, updates)
        });
        cx.spawn(async move |weak, cx| {
            let (outcome, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                panel.process_agent_updates(updates, cx);
                match outcome {
                    Ok(res) if res.outcome == "finalizing_not_cancellable" => {
                        panel.emit_notice(Some("notice.cancel_finalizing"), cx);
                    }
                    Ok(_) => {
                        if sync_receipts {
                            panel.sync_receipts();
                        }
                        panel.refresh_chat(cx);
                        panel.refresh_board_snapshot();
                    }
                    Err(error) => {
                        panel.emit_notice(Some(error), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Stops ONLY the Router's active reply without cancelling child Workers or
    /// discarding queued follow-ups (Q6).
    pub(crate) fn stop_router_reply_target(
        &self,
        router_id: &str,
        cx: &Context<'_, Self>,
    ) {
        let rid = router_id.to_owned();
        self.run_stop_work_action(
            false,
            move |agent| agent.stop_router_reply(&rid),
            cx,
        );
    }

    /// Cancels one specific child Worker owned by `root_session_id`, leaving
    /// the parent Router and all sibling Workers untouched (Q6).
    pub(crate) fn cancel_child_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
        cx: &Context<'_, Self>,
    ) {
        let rid = root_session_id.to_owned();
        let wid = worker_id.to_owned();
        self.run_stop_work_action(
            true,
            move |agent| agent.cancel_work(&rid, &wid),
            cx,
        );
    }

    #[must_use]
    pub fn pending_card_focus_id(&self) -> Option<&str> {
        self.pending_card_focus.as_deref()
    }

    #[must_use]
    pub fn is_pending_card_focused(
        &self,
        card_id: &str,
        window: &Window,
    ) -> bool {
        self.pending_card_focus_handles
            .get(card_id)
            .is_some_and(|handle| handle.is_focused(window))
    }

    /// Returns a read-only view of the dirty-cached unified attention map
    /// (`root_session_id` -> active items) for sidebar dock and cross-surface badges.
    #[must_use]
    pub const fn session_attention_map(
        &self,
    ) -> &std::collections::HashMap<String, Vec<AttentionItem>> {
        &self.all_attentions_map
    }

    /// Ensures each active pending card for `active_session_id` has a stable
    /// `FocusHandle`, scrolls an overflowing target card into `pending-cards-stack`
    /// once mounted, and moves GPUI focus onto that card (or next frame after switch).
    pub(crate) fn apply_pending_card_scroll_and_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.surface != StudioSurface::Chat {
            return;
        }
        let Some(active_sid) = self.agent.active_session_id() else {
            return;
        };
        let routed_cards = self.agent.root_pending_cards(&active_sid);
        if routed_cards.is_empty() {
            self.pending_card_scroll_target = None;
            self.pending_card_focus_target = None;
            return;
        }
        for routed in &routed_cards {
            let cid = routed.card.card_id();
            if !self.pending_card_focus_handles.contains_key(cid) {
                self.pending_card_focus_handles
                    .insert(cid.to_owned(), cx.focus_handle());
            }
        }
        if let Some(target_cid) = self.pending_card_scroll_target.clone() {
            if let Some(idx) = routed_cards
                .iter()
                .position(|c| c.card.card_id() == target_cid)
            {
                self.pending_cards_scroll.scroll_to_item(idx);
                if self.pending_cards_scroll.bounds_for_item(idx).is_none() {
                    let weak = cx.weak_entity();
                    window.on_next_frame(move |_, cx| {
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    });
                    return;
                }
            }
            self.pending_card_scroll_target = None;
        }
        if let Some(focus_cid) = self.pending_card_focus_target.take()
            && let Some(handle) =
                self.pending_card_focus_handles.get(&focus_cid).cloned()
        {
            handle.focus(window, cx);
            // Closing an overlay schedules `OverlayHost::restore_after_paint`
            // via `window.defer`; re-apply focus afterwards so queue-popover
            // jumps stay on the selected card instead of snapping back.
            window.defer(cx, move |window, cx| {
                handle.focus(window, cx);
            });
        }
    }

    pub(crate) fn toggle_attention_reason(
        &mut self,
        event_key: String,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.expanded_reason_keys.insert(event_key.clone()) {
            self.expanded_reason_keys.remove(&event_key);
        }
        cx.notify();
    }

    pub(crate) fn clear_stale_attention_notice(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.stale_attention_notice = None;
        cx.notify();
    }

    /// Shared navigator called identically by original chat questions, background
    /// queue rows, sidebar items, and Progress Board actions.
    pub fn open_attention_target(
        &mut self,
        target: AttentionNavTarget,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        self.board_state.close_action_drawer();
        self.stale_attention_notice = None;
        let resolution = self.agent.lookup_attention_target(
            &target.root_session_id,
            target.owner_session_id.as_deref(),
            target.card_id.as_deref(),
            target.receipt_id.as_deref(),
            target.event_key.as_deref(),
        );
        match resolution {
            AttentionTargetResolution::SessionMissing => {
                self.pending_card_focus = None;
                self.pending_card_scroll_target = None;
                self.pending_card_focus_target = None;
                self.emit_notice(Some("notice.target_card_unavailable"), cx);
                cx.notify();
            }
            AttentionTargetResolution::AlreadyResolved {
                detail_key,
                detail,
                owner_session_id,
                owner_title,
            } => {
                if self.agent.active_session_id().as_deref()
                    != Some(target.root_session_id.as_str())
                    || self.surface != StudioSurface::Chat
                {
                    self.open_session_with_focus_policy(
                        &target.root_session_id,
                        true,
                        cx,
                    );
                }
                self.reset_drawer();
                self.surface = StudioSurface::Chat;
                // Strictly refuse to fall back to card #1 when target card disappeared.
                self.pending_card_focus = None;
                self.pending_card_scroll_target = None;
                self.pending_card_focus_target = None;
                let title = owner_title
                    .or(target.fallback_title)
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or(detail);
                self.stale_attention_notice = Some(StaleAttentionNotice {
                    root_session_id: target.root_session_id,
                    owner_session_id,
                    title,
                    detail_key,
                });
                self.emit_notice(Some(detail_key), cx);
                cx.notify();
            }
            AttentionTargetResolution::Active(item) => {
                let item = *item;
                if self.agent.active_session_id().as_deref()
                    != Some(item.root_session_id.as_str())
                    || self.surface != StudioSurface::Chat
                {
                    self.open_session_with_focus_policy(
                        &item.root_session_id,
                        true,
                        cx,
                    );
                }
                self.reset_drawer();
                if self.agent.has_messages()
                    || !self
                        .agent
                        .root_pending_cards(&item.root_session_id)
                        .is_empty()
                    || !self
                        .agent
                        .session_attention_items(&item.root_session_id)
                        .is_empty()
                {
                    self.surface = StudioSurface::Chat;
                }
                if item.kind == AttentionKind::PendingCard
                    && let Some(cid) = item.card_id
                {
                    self.pending_card_focus = Some(cid.clone());
                    self.pending_card_scroll_target = Some(cid.clone());
                    self.pending_card_focus_target = Some(cid);
                } else {
                    self.pending_card_focus = None;
                    self.pending_card_scroll_target = None;
                    self.pending_card_focus_target = None;
                    self.expanded_reason_keys.insert(item.event_key);
                }
                self.sync_receipts();
                cx.notify();
            }
        }
    }

    /// Opens a conversation from sidebar/board, preserving and focusing its active
    /// attention target when one exists instead of blindly clearing card focus.
    pub fn open_session_focusing_attention(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let items = self.agent.session_attention_items(session_id);
        if let Some(top) = items.first() {
            self.open_attention_target(AttentionNavTarget::from_item(top), cx);
        } else {
            self.open_session(session_id, cx);
        }
    }

    pub(crate) fn open_task_target(
        &mut self,
        task_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let root_id = self.agent.root_session_id(task_id);
        if self.agent.session_role(task_id) == flowy_agent::SessionRole::Worker
        {
            let title = self
                .agent
                .child_works(&root_id)
                .into_iter()
                .find(|work| work.work_id == task_id)
                .map_or_else(
                    || self.t("chat.bg_task_fallback"),
                    |work| work.title,
                );
            self.open_child_work_in_parent(&root_id, task_id, title, cx);
        } else {
            self.open_session(task_id, cx);
        }
    }

    pub fn dismiss_attention(
        &mut self,
        session_id: String,
        event_key: String,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.dismissing_attentions.insert(event_key.clone()) {
            return;
        }
        let agent = self.agent.clone();
        let key_job = event_key.clone();
        let job = cx.background_executor().spawn(async move {
            let outcome =
                agent.apply_card_action(CardAction::DismissAttention {
                    session_id,
                    event_key: key_job,
                });
            let updates = agent.drain_updates();
            (outcome, updates)
        });
        cx.spawn(async move |weak, cx| {
            let (outcome, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                panel.dismissing_attentions.remove(&event_key);
                panel.process_agent_updates(updates, cx);
                match outcome {
                    Ok(_) => {
                        panel.expanded_reason_keys.remove(&event_key);
                        panel.sync_receipts();
                        panel.refresh_chat(cx);
                        panel.refresh_board_snapshot();
                        cx.emit(crate::panel::StudioEvent::SessionsChanged);
                    }
                    Err(err) => {
                        panel.emit_notice(Some(err), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Focus a child Worker's own pending confirmation card in its parent
    /// conversation, or open its work inspector without falling back to card #1.
    pub(crate) fn open_child_work_in_parent(
        &mut self,
        root_session_id: &str,
        worker_id: &str,
        title: String,
        cx: &mut Context<'_, Self>,
    ) {
        let own_card_id = self
            .agent
            .root_pending_cards(root_session_id)
            .into_iter()
            .find(|routed| routed.owner_session_id == worker_id)
            .map(|routed| routed.card.card_id().to_owned());
        if let Some(cid) = own_card_id {
            self.open_attention_target(
                AttentionNavTarget {
                    root_session_id: root_session_id.to_owned(),
                    owner_session_id: Some(worker_id.to_owned()),
                    card_id: Some(cid),
                    receipt_id: None,
                    event_key: None,
                    fallback_title: Some(title),
                },
                cx,
            );
            return;
        }
        if self.agent.active_session_id().as_deref() != Some(root_session_id)
            || self.surface != StudioSurface::Chat
        {
            self.open_session(root_session_id, cx);
        }
        self.open_work_inspector(
            crate::drawer::InspectedWork::Session {
                id: worker_id.to_owned(),
                title,
            },
            cx,
        );
    }

    /// Cancels a queued or active deferred acceptance receipt directly.
    pub(crate) fn cancel_receipt(
        &self,
        receipt_id: &str,
        cx: &Context<'_, Self>,
    ) {
        self.cancel_task_target(TaskTarget::Receipt(receipt_id.to_owned()), cx);
    }

    /// Requeues a `Dead` receipt through the kernel's unified card-action
    /// gateway; the kernel supersedes the old dead receipt automatically.
    pub(crate) fn retry_dead_receipt(
        &mut self,
        receipt_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.retrying_receipts.insert(receipt_id.to_owned()) {
            return;
        }
        cx.notify();
        let agent = self.agent.clone();
        let target_id = receipt_id.to_owned();
        let job_id = target_id.clone();
        let job = cx.background_executor().spawn(async move {
            let result =
                agent.apply_card_action(CardAction::RetryDeadReceipt {
                    receipt_id: job_id,
                });
            let updates = agent.drain_updates();
            (result, updates)
        });
        cx.spawn(async move |weak, cx| {
            let (result, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                panel.retrying_receipts.remove(target_id.as_str());
                panel.process_agent_updates(updates, cx);
                match result {
                    Ok(CardActionOutcome::ReceiptRequeued { .. }) => {
                        panel.sync_receipts();
                        panel.refresh_board_snapshot();
                        panel.emit_notice(None, cx);
                    }
                    Ok(_) => {
                        panel.sync_receipts();
                        panel.refresh_board_snapshot();
                    }
                    Err(error) => panel.emit_notice(Some(error), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forces an immediate board snapshot rebuild and notifies observers.
    pub fn refresh_board_now(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_board_snapshot();
        cx.notify();
    }

    /// Rebuilds the cached Visual Board snapshot from `AgentHandle`.
    /// Called strictly on structural `AgentUpdate`, project changes, or opening
    /// the Board — never per-token or inside `Render::render`.
    pub(crate) fn refresh_board_snapshot(&mut self) {
        use crate::ports::BoardDataSource as _;
        let observed_telemetry_rev = self.agent.telemetry_revision();
        self.board_generation = self.board_generation.wrapping_add(1);
        let default_label = self.t("studio.space_default_sub");
        let unassigned_title = self.t("chat.bg_tasks_title");
        let i18n = self.i18n.clone();
        self.board_snapshot = self.agent.build_board_snapshot(
            &self.visible_receipts,
            &default_label,
            &unassigned_title,
            self.board_generation,
            &|key| i18n.t(key),
        );
        self.all_attentions_map =
            self.board_snapshot.session_attentions.clone();
        let mut board_scope_vanished = false;
        if let Some(selected_sid) = self.board_state.selected_session_id() {
            match self
                .board_snapshot
                .sessions
                .iter()
                .find(|group| group.session_id == selected_sid)
            {
                None => {
                    let saved_modal = (self.surface == StudioSurface::Chat)
                        .then(|| self.board_state.active_modal.take())
                        .flatten();
                    self.board_state.enter_global();
                    self.board_state.active_modal = saved_modal;
                    board_scope_vanished = true;
                }
                Some(group) => {
                    let selected_agent =
                        self.board_state.selected_agent_id.as_str();
                    if selected_agent != crate::board::state::ROUTER_AGENT_ID
                        && !group
                            .child_workers
                            .iter()
                            .any(|w| w.session_id == selected_agent)
                    {
                        self.board_state.select_agent(
                            crate::board::state::ROUTER_AGENT_ID.to_owned(),
                        );
                    }
                }
            }
        }
        let modal_stale = match (
            self.surface,
            self.board_state.active_modal.as_ref(),
        ) {
            (_, None) => false,
            (StudioSurface::Board, Some(modal)) => {
                if board_scope_vanished {
                    true
                } else if let Some(group) = self.active_board_session_group() {
                    match modal {
                        crate::board::state::BoardModal::AgentTrace {
                            agent_id,
                            session_id,
                            ..
                        } => {
                            if agent_id == crate::board::state::ROUTER_AGENT_ID
                            {
                                session_id != &group.session_id
                            } else {
                                !group
                                    .child_workers
                                    .iter()
                                    .any(|w| w.session_id == *agent_id)
                            }
                        }
                        crate::board::state::BoardModal::ContextDetail {
                            agent_id,
                            session_id,
                            ..
                        } => {
                            session_id != &group.session_id
                                || (agent_id
                                    != crate::board::state::ROUTER_AGENT_ID
                                    && !group
                                        .child_workers
                                        .iter()
                                        .any(|w| w.session_id == *agent_id))
                        }
                    }
                } else {
                    false
                }
            }
            (StudioSurface::Chat, Some(modal)) => {
                match self.agent.active_session_id() {
                    None => true,
                    Some(active_sid) => {
                        let root_sid = self.agent.root_session_id(&active_sid);
                        let group_opt = self
                            .board_snapshot
                            .sessions
                            .iter()
                            .find(|group| group.session_id == root_sid);
                        match group_opt {
                                None => true,
                                Some(group) if group.archived => true,
                                Some(group) => match modal {
                                    crate::board::state::BoardModal::AgentTrace {
                                        agent_id,
                                        session_id,
                                        ..
                                    } => {
                                        if agent_id
                                            == crate::board::state::ROUTER_AGENT_ID
                                        {
                                            session_id != &group.session_id
                                        } else {
                                            !group.child_workers.iter().any(
                                                |w| {
                                                    w.session_id == *agent_id
                                                        && w.session_id
                                                            == *session_id
                                                },
                                            )
                                        }
                                    }
                                    crate::board::state::BoardModal::ContextDetail {
                                        agent_id,
                                        session_id,
                                        ..
                                    } => {
                                        session_id != &group.session_id
                                            || (agent_id
                                                != crate::board::state::ROUTER_AGENT_ID
                                                && !group
                                                    .child_workers
                                                    .iter()
                                                    .any(|w| {
                                                        w.session_id
                                                            == *agent_id
                                                    }))
                                    }
                                },
                            }
                    }
                }
            }
            (StudioSurface::Home | StudioSurface::Automation, Some(_)) => true,
        };
        if modal_stale {
            self.board_state.close_modal();
        }
        self.refresh_popover_snapshot();
        self.last_context_telemetry_revision = observed_telemetry_rev;
        self.sync_active_context_reports_from_board_snapshot();
        self.refresh_trace_cache();
        self.last_board_refresh = Some(std::time::Instant::now());
    }

    /// Rebuilds the cached local environment health snapshot (never called per
    /// render frame).
    pub(crate) fn refresh_local_env(&mut self) {
        self.refresh_recent_workspace_availability();
        self.refresh_active_workspace_availability();
        let model_ready = self.agent.can_run_turns()
            && (self.cloud_ready || !self.agent.requires_cloud_ready());
        self.local_env = crate::ports::probe_local_env(
            &self.recent_workspaces,
            &self.installed_skills,
            model_ready,
            self.agent.semantic_verify_enabled(),
        );
    }

    /// Public entry point for `flowy-app` after mutating `cloud_ready`.
    pub fn refresh_env_status(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_local_env();
        cx.notify();
    }

    /// Opens the Global Visual Board (`StudioSurface::Board`).
    pub fn open_board(&mut self, cx: &mut Context<'_, Self>) {
        self.board_state.close_action_drawer();
        self.preview_state.clear();
        self.reset_drawer();
        self.close_all_popovers();
        if self.surface != StudioSurface::Board {
            self.board_state.close_modal();
            self.board_state.view_transition_epoch = 0;
        }
        self.surface = StudioSurface::Board;
        self.refresh_board_snapshot();
        self.board_state.scroll_to_top();
        self.refresh_trace_cache();
        cx.notify();
    }

    /// Opens the Progress Board focused directly on the current conversation's
    /// single-session view (the sole Progress Board jump entry from the drawer).
    pub(crate) fn open_board_for_current_session(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let target_sid = self
            .agent
            .active_session_id()
            .map(|id| self.agent.root_session_id(&id));
        self.open_board(cx);
        if let Some(sid) = target_sid {
            self.enter_board_session(sid, cx);
        }
    }

    /// Closes any active Board modal or transient override acknowledgement cleanly.
    pub fn close_board_drawer(&mut self, cx: &mut Context<'_, Self>) {
        if self.board_state.active_modal.is_some()
            || self.board_state.override_ack_key.is_some()
        {
            self.board_state.close_action_drawer();
            self.refresh_trace_cache();
            cx.notify();
        }
    }

    /// The refactored Progress Board routes in-place and never mounts a
    /// canvas-replacing modal slide drawer.
    #[must_use]
    pub const fn has_board_drawer(&self) -> bool {
        false
    }

    /// Retries a failed durable delivery commit for `session_id` on a
    /// background worker (callable from both Chat and Board Inspector).
    pub(crate) fn retry_delivery_for_session(
        &mut self,
        session_id: &str,
        submission_id: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.retrying_delivery.is_some() {
            return;
        }
        let target = session_id.to_owned();
        let agent = self.agent.clone();
        self.retrying_delivery = Some(target.clone());
        self.refresh_working(cx);
        cx.notify();
        let job_target = target.clone();
        let job = cx.background_executor().spawn(async move {
            let result = agent.apply_card_action(CardAction::RetryDelivery {
                session_id: job_target,
                submission_id,
            });
            let updates = agent.drain_updates();
            (result, updates)
        });
        cx.spawn(async move |weak, cx| {
            let (result, updates) = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.retrying_delivery.as_deref() == Some(target.as_str()) {
                    panel.retrying_delivery = None;
                }
                panel.process_agent_updates(updates, cx);
                if let Err(error) = result
                    && error != "chat.status_delivery_failed"
                {
                    panel.emit_notice(Some(error), cx);
                }
                panel.refresh_chat(cx);
                panel.refresh_board_snapshot();
                panel.refresh_working(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Pushes installed skills from `flowy-app` (`flowy-skills`) into Studio.
    pub fn set_installed_skills(
        &mut self,
        skills: Vec<crate::ports::SkillChip>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.installed_skills != skills {
            self.installed_skills = skills;
            self.refresh_local_env();
            cx.notify();
        }
    }

    /// Cached count of sessions waiting for explicit user approval or recovery.
    #[must_use]
    pub const fn board_blocker_count(&self) -> usize {
        self.board_snapshot.kpi.blocker_sessions
    }

    /// Cached count of running/active sessions for dock badge alignment with
    /// `total_active_work_count`.
    #[must_use]
    pub const fn board_active_count(&self) -> usize {
        self.board_snapshot.kpi.running_sessions
    }

    /// Toggles the kernel L3 semantic verification disclosure switch.
    pub(crate) fn toggle_semantic_verify(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let next = !self.agent.semantic_verify_enabled();
        self.agent.set_semantic_verify_enabled(next);
        self.refresh_local_env();
        cx.notify();
    }
}
