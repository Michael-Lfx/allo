//! Deliverables probing, live drawer reconciliation, and host event emitter
//! helpers on [`WorkbenchDrawer`].

use flowy_agent::{AcceptedMessage, FileEntry};
use gpui::{Context, Window};

use super::{DrawerEvent, WorkbenchDrawer};
use crate::board::context_report::AgentContextReport;
use crate::drawer::{
    DeliverablesFilterMode, DeliverablesSource, DrawerTabId,
    probe_file_index_status,
};
use crate::ports::TraceFilter;

/// Host-side refresh flags returned by [`WorkbenchDrawer::sync_drawer_files_local`].
#[derive(Clone, Copy, Debug, Default)]
pub struct DrawerFilesSyncOutcome {
    pub refresh_diag: bool,
    pub refresh_trace: bool,
    pub needs_ctx: bool,
    pub evicted_failed: bool,
}

impl WorkbenchDrawer {
    pub fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    pub fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        self.i18n.tf(key, vars)
    }

    pub fn clean_public_task_title(
        &self,
        raw: &str,
        fallback_key: &'static str,
    ) -> String {
        crate::router_works::clean_public_task_title(
            &self.i18n,
            raw,
            fallback_key,
        )
    }

    pub fn receipt_owner(&self, receipt: &AcceptedMessage) -> String {
        crate::popover_layout::resolve_receipt_owner(
            &self.agent,
            receipt,
            &self.i18n,
        )
    }

    #[must_use]
    pub fn active_router_context_report(
        &self,
        active_sid: Option<&str>,
    ) -> Option<&AgentContextReport> {
        let sid = active_sid?;
        self.host
            .cached_active_context_reports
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

    pub fn set_trace_filter(
        &mut self,
        filter: TraceFilter,
        cx: &mut Context<'_, Self>,
    ) {
        self.host.trace_filter = filter;
        cx.emit(DrawerEvent::SetTraceFilter(filter));
        cx.notify();
    }

    /// Updates active host-side WAL undo targets for `session_id` (notifying
    /// only when the session, load state, or target list actually changed).
    pub fn set_session_undo_targets(
        &mut self,
        session_id: Option<String>,
        targets: Vec<flowy_studio_ports::UndoTargetSummary>,
        cx: &mut Context<'_, Self>,
    ) {
        let loaded = session_id.is_some();
        let clearing_stale = !loaded
            && (self.stale_verify_artifact_path.is_some()
                || self.drawer_meta_task.is_some());
        if self.undo_targets_session_id != session_id
            || self.undo_targets_loaded != loaded
            || self.session_undo_targets != targets
            || clearing_stale
        {
            self.undo_targets_session_id = session_id;
            self.undo_targets_loaded = loaded;
            self.session_undo_targets = targets;
            if !loaded {
                self.drawer_meta_generation =
                    self.drawer_meta_generation.wrapping_add(1);
                self.drawer_meta_task = None;
                self.stale_verify_artifact_path = None;
            } else if self.drawer_open {
                self.refresh_drawer_metadata(cx);
            }
            cx.notify();
        } else if self.drawer_open && loaded {
            self.refresh_drawer_metadata(cx);
        }
    }

    /// Immediately clears stale WAL undo targets and in-flight state whenever
    /// the active session changes so another conversation's rollback anchors
    /// never bleed into the drawer while background refresh is pending.
    ///
    /// Tracks `undo_targets_session_id` separately from `undo_targets_loaded`
    /// so repeated calls for the same session while an async refresh is still
    /// pending never clobber a restored `undo_in_flight` flag (`A -> B -> A`).
    pub fn clear_undo_targets_if_session_changed(
        &mut self,
        active_session: Option<&str>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.undo_targets_session_id.as_deref() != active_session {
            let had_state = !self.session_undo_targets.is_empty()
                || self.undo_in_flight
                || self.undo_targets_loaded
                || self.undo_targets_session_id.is_some()
                || self.stale_verify_artifact_path.is_some()
                || self.drawer_meta_task.is_some();
            self.drawer_meta_generation =
                self.drawer_meta_generation.wrapping_add(1);
            self.drawer_meta_task = None;
            self.session_undo_targets.clear();
            self.stale_verify_artifact_path = None;
            self.undo_targets_session_id = active_session.map(str::to_owned);
            self.undo_targets_loaded = false;
            self.undo_in_flight = false;
            if had_state {
                cx.notify();
            }
        }
    }

    /// Propagates host-owned rollback in-flight state to drawer Undo buttons.
    pub fn set_undo_in_flight(
        &mut self,
        in_flight: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.undo_in_flight != in_flight {
            let undo_finished = self.undo_in_flight && !in_flight;
            self.undo_in_flight = in_flight;
            if undo_finished && self.drawer_open {
                self.refresh_drawer_metadata(cx);
            }
            cx.notify();
        }
    }

    pub fn locate_verification_card(
        &self,
        report_id: &str,
        artifact_path: &str,
        window: Option<&mut Window>,
        cx: &mut Context<'_, Self>,
    ) {
        let found = self.feed.update(cx, |feed, cx| {
            feed.focus_verification_row(report_id, artifact_path, cx)
        });
        if found && let Some(window) = window {
            window.refresh();
        }
        cx.notify();
    }

    /// Opens turn deliverables locally; returns `(notice, opened_drawer)`.
    pub fn open_deliverables_local(
        &mut self,
        files: Vec<FileEntry>,
        cx: &mut Context<'_, Self>,
    ) -> (Option<&'static str>, bool) {
        let had_input = !files.is_empty();
        let filtered = self.feed.read(cx).filter_settled_deliverables(files);
        if had_input && filtered.is_empty() {
            if self
                .preview_state
                .file
                .as_deref()
                .is_some_and(|path| self.feed.read(cx).is_path_failed(path))
            {
                self.preview_state.clear();
            }
            return (Some("verify.card.failed"), false);
        }
        let quick_single = (filtered.len() == 1
            && self.feed.read(cx).failed_verifications().is_empty()
            && self.feed.read(cx).session_artifacts().is_empty())
        .then(|| filtered[0].path.clone());
        let active_session = self.cached_active_session_id();
        let preserved_scope = self
            .active_scope
            .as_work()
            .filter(|_| {
                self.active_scope
                    .matches_active_session(active_session.as_deref())
            })
            .map(|_| self.active_scope.clone());
        let _ = self.reset_local();
        if let Some(scope) = preserved_scope {
            self.active_scope = scope;
            self.bump_scope_rev();
        }
        self.drawer_open = true;
        self.deliverables = Some(DeliverablesSource::TurnSnapshot(filtered));
        self.deliverables_view_scope = DeliverablesFilterMode::Latest;
        self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
        self.refresh_drawer_metadata(cx);
        let notice = if let Some(single_path) = quick_single {
            let (n, _, _) = self.set_preview_file_local(Some(single_path), cx);
            self.drawer_tab_epoch = 0;
            n
        } else {
            cx.notify();
            None
        };
        (notice, true)
    }

    /// Toggles the unified right-hand workbench drawer on pinned Tab 0 (Hub)
    /// synchronously without emitting upward events; returns
    /// `(opened, close_popovers)`.
    pub fn toggle_deliverables_local(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> (bool, bool) {
        if self.drawer_open {
            let close_popovers = self.reset_local();
            cx.notify();
            return (false, close_popovers);
        }
        let (latest_files, has_all) = {
            let feed = self.feed.read(cx);
            (
                feed.latest_deliverables(),
                feed.all_deliverable_items().is_some_and(|v| !v.is_empty()),
            )
        };
        let active_session = self.cached_active_session_id();
        let preserved_scope = self
            .active_scope
            .as_work()
            .filter(|_| {
                self.active_scope
                    .matches_active_session(active_session.as_deref())
            })
            .map(|_| self.active_scope.clone());
        let _ = self.reset_local();
        if let Some(scope) = preserved_scope {
            self.active_scope = scope;
            self.bump_scope_rev();
        }
        self.drawer_open = true;
        if let Some(files) = latest_files {
            self.deliverables = Some(DeliverablesSource::Latest(files));
            self.deliverables_view_scope = DeliverablesFilterMode::Latest;
        } else if has_all {
            self.deliverables_view_scope = DeliverablesFilterMode::All;
        } else {
            self.deliverables_view_scope = DeliverablesFilterMode::Latest;
        }
        self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
        self.refresh_drawer_metadata(cx);
        cx.notify();
        (true, true)
    }

    pub fn set_deliverables_view_scope(
        &mut self,
        scope: DeliverablesFilterMode,
        cx: &mut Context<'_, Self>,
    ) {
        self.deliverables_view_scope = scope;
        if matches!(
            self.deliverables,
            Some(DeliverablesSource::TurnSnapshot(_))
        ) {
            self.deliverables = self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(DeliverablesSource::Latest);
        }
        self.refresh_drawer_metadata(cx);
        cx.notify();
    }

    pub fn open_step_file_in_deliverables(
        &mut self,
        path: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        self.drawer_open = true;
        self.inspected_work = None;
        if self.deliverables.is_none() {
            self.deliverables = self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(DeliverablesSource::Latest);
        }
        if self.feed.read(cx).is_path_failed(path) {
            self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
            self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
            self.preview_state.clear();
            cx.emit(DrawerEvent::Notice(Some("verify.card.failed")));
            return;
        }
        let target_key = crate::ports::canonical_path_key(path);
        let in_latest =
            self.feed.read(cx).latest_deliverable_items().is_some_and(
                |items| {
                    items.iter().any(|item| {
                        crate::ports::canonical_path_key(&item.entry.path)
                            == target_key
                    })
                },
            );
        if !in_latest {
            self.deliverables_view_scope = DeliverablesFilterMode::All;
        }
        self.refresh_drawer_metadata(cx);
        let source = self.resolve_workspace_file_source(path, None);
        self.open_drawer_file_preview_with_source(path.to_owned(), source, cx);
    }

    pub fn visible_workspace_deliverables(
        &self,
        cx: &gpui::App,
    ) -> Vec<crate::feed::DeliverableItem> {
        let active_session = self.cached_active_session_id();
        if let Some(work) = self.active_scope.as_work()
            && self
                .active_scope
                .matches_active_session(active_session.as_deref())
        {
            return work.workspace_files.clone();
        }
        let feed = self.feed.read(cx);
        match &self.deliverables {
            Some(DeliverablesSource::TurnSnapshot(files)) => {
                feed.filter_settled_deliverable_items(files.clone())
            }
            _ => match self.deliverables_view_scope {
                DeliverablesFilterMode::Latest => feed
                    .latest_deliverable_items()
                    .or_else(|| feed.all_deliverable_items())
                    .unwrap_or_default(),
                DeliverablesFilterMode::All => {
                    feed.all_deliverable_items().unwrap_or_default()
                }
            },
        }
    }

    /// Probes safe local file status (`Available { len, modified }` or
    /// `MissingOrMoved`) in one single `symlink_metadata` pass per path.
    pub fn refresh_drawer_metadata(&mut self, cx: &Context<'_, Self>) {
        self.invalidate_deliverable_count_cache();
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        let meta_gen = self.drawer_meta_generation;
        let drawer_gen = self.generation;
        let items = self.visible_workspace_deliverables(cx);
        let paths: Vec<String> =
            items.into_iter().map(|item| item.entry.path).collect();
        if paths.is_empty() {
            self.deliverable_statuses.clear();
            self.stale_verify_artifact_path = None;
            self.drawer_meta_task = None;
            return;
        }
        let agent_bg = self.agent.clone();
        let active_sid = self.agent.active_session_id();
        let expected_sid = active_sid.clone();
        let expected_work_id = self.active_scope.work_id().map(str::to_owned);
        let job = cx.background_executor().spawn(async move {
            let mut statuses =
                std::collections::HashMap::with_capacity(paths.len());
            for path in &paths {
                let key = crate::ports::canonical_path_key(path);
                statuses.insert(key, probe_file_index_status(path));
            }
            let stale_verify_path = active_sid
                .as_deref()
                .and_then(|sid| agent_bg.latest_verify_summary_context(sid))
                .filter(|ctx| ctx.report.is_stale())
                .map(|ctx| {
                    crate::ports::display_path_str(
                        &ctx.artifact_path.to_string_lossy(),
                    )
                });
            (statuses, stale_verify_path)
        });
        self.drawer_meta_task = Some(cx.spawn(async move |weak, cx| {
            let (statuses, stale_verify_path) = job.await;
            let _ = weak.update(cx, |drawer, cx| {
                if drawer.generation != drawer_gen
                    || drawer.drawer_meta_generation != meta_gen
                    || drawer.agent.active_session_id() != expected_sid
                    || drawer.active_scope.work_id()
                        != expected_work_id.as_deref()
                {
                    return;
                }
                let changed = drawer.deliverable_statuses != statuses
                    || drawer.stale_verify_artifact_path != stale_verify_path;
                drawer.deliverable_statuses = statuses;
                drawer.stale_verify_artifact_path = stale_verify_path;
                drawer.drawer_meta_task = None;
                if changed {
                    cx.notify();
                }
            });
        }));
    }

    /// Reconciles live deliverables/previews/diagnostics stamp synchronously;
    /// returns a [`DrawerFilesSyncOutcome`] describing follow-up host sync work.
    pub fn sync_drawer_files_local(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> DrawerFilesSyncOutcome {
        if !self.drawer_open {
            return DrawerFilesSyncOutcome::default();
        }
        let mut changed = false;
        let next = match &self.deliverables {
            Some(DeliverablesSource::TurnSnapshot(existing)) => {
                let filtered = self
                    .feed
                    .read(cx)
                    .filter_settled_deliverables(existing.clone());
                (!filtered.is_empty())
                    .then_some(DeliverablesSource::TurnSnapshot(filtered))
            }
            Some(DeliverablesSource::Latest(_)) | None => self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(DeliverablesSource::Latest),
        };
        if next != self.deliverables {
            self.deliverables = next;
            self.refresh_drawer_metadata(cx);
            changed = true;
        }
        let failed_preview_tabs: Vec<DrawerTabId> = self
            .drawer_deck
            .tabs()
            .iter()
            .filter(|tab| match tab {
                DrawerTabId::FilePreview(path) => {
                    self.feed.read(cx).is_path_failed(&path.to_string_lossy())
                }
                _ => false,
            })
            .cloned()
            .collect();
        let mut evicted_failed_preview = false;
        let mut deck_changed = false;
        for tab in &failed_preview_tabs {
            if self.drawer_deck.close(tab) {
                evicted_failed_preview = true;
                deck_changed = true;
            }
        }
        if self
            .preview_state
            .file
            .as_deref()
            .is_some_and(|path| self.feed.read(cx).is_path_failed(path))
        {
            self.preview_state.clear();
            evicted_failed_preview = true;
        }
        let mut refresh_diagnostics = false;
        let mut refresh_trace = false;
        let mut needs_ctx = false;
        if deck_changed {
            needs_ctx = self.sync_active_drawer_tab_local(false, cx);
            refresh_trace = true;
            changed = false;
        } else if matches!(
            self.drawer_deck.active(),
            DrawerTabId::FilePreview(_)
        ) {
            self.check_active_preview_freshness(cx);
        } else if self.drawer_open
            && self.drawer_deck.active() == &DrawerTabId::Diagnostics
            && let Some(diag_sid) = self.drawer_diagnostics_session_id()
        {
            let (line_count, running_tools, verifications) =
                self.feed.read(cx).diagnostics_structural_stamp();
            let stamp = (
                diag_sid,
                line_count,
                running_tools,
                verifications,
                self.host.visible_receipts.len(),
                std::mem::discriminant(&self.host.status),
                self.agent.telemetry_revision(),
            );
            if self.host.cached_diagnostics.is_none()
                || self.diagnostics_drawer.sync_stamp.as_ref() != Some(&stamp)
            {
                self.diagnostics_drawer.sync_stamp = Some(stamp);
                refresh_diagnostics = true;
            }
        }
        if evicted_failed_preview {
            changed = false;
        }
        if changed {
            cx.notify();
        }
        DrawerFilesSyncOutcome {
            refresh_diag: refresh_diagnostics,
            refresh_trace,
            needs_ctx,
            evicted_failed: evicted_failed_preview,
        }
    }

    #[cfg(test)]
    pub(crate) const fn drawer_meta_fence_for_test(&self) -> (u64, bool) {
        (self.drawer_meta_generation, self.drawer_meta_task.is_some())
    }
}
