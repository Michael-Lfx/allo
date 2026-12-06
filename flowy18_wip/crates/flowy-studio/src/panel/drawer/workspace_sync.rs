//! Deliverables probing, live drawer reconciliation, and composer/board bridges.
//!
//! Owns Hub deliverables opening/scoping, background `symlink_metadata` file
//! indexing, streaming-safe drawer file synchronization, and actions that jump
//! from drawer items back to Chat composer or verification cards. Does not own
//! tab deck chrome, preview loading, execution steps, or diagnostics state.

use flowy_agent::FileEntry;
use gpui::{Context, Focusable, Window};

use super::super::{StudioEvent, StudioPanel, StudioSurface};
use crate::drawer::{DrawerTabId, probe_file_index_status};

impl StudioPanel {
    pub(crate) fn open_deliverables(
        &mut self,
        files: Vec<FileEntry>,
        cx: &mut Context<'_, Self>,
    ) {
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
            self.emit_notice(Some("verify.card.failed"), cx);
            return;
        }
        let quick_single = (filtered.len() == 1
            && self.feed.read(cx).failed_verifications().is_empty()
            && self.feed.read(cx).session_artifacts().is_empty())
        .then(|| filtered[0].path.clone());
        self.reset_drawer(cx);
        self.drawer_open = true;
        self.deliverables =
            Some(crate::drawer::DeliverablesSource::TurnSnapshot(filtered));
        self.deliverables_view_scope =
            crate::drawer::DeliverablesFilterMode::Latest;
        self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
        self.close_all_popovers();
        self.refresh_drawer_metadata(cx);
        if let Some(single_path) = quick_single {
            self.set_preview_file(Some(single_path), cx);
            // Opening straight into a single-file preview from closed state
            // uses only the sheet entrance spring without stacking tab slide.
            self.drawer_tab_epoch = 0;
        } else {
            cx.notify();
        }
    }

    /// Toggles the unified right-hand workbench drawer on pinned Tab 0 (Hub).
    pub(crate) fn toggle_deliverables(&mut self, cx: &mut Context<'_, Self>) {
        if self.drawer_open {
            self.close_drawer(cx);
            return;
        }
        let (latest_files, has_all) = {
            let feed = self.feed.read(cx);
            (
                feed.latest_deliverables(),
                feed.all_deliverable_items().is_some_and(|v| !v.is_empty()),
            )
        };
        self.reset_drawer(cx);
        self.drawer_open = true;
        if let Some(files) = latest_files {
            self.deliverables =
                Some(crate::drawer::DeliverablesSource::Latest(files));
            self.deliverables_view_scope =
                crate::drawer::DeliverablesFilterMode::Latest;
        } else if has_all {
            self.deliverables_view_scope =
                crate::drawer::DeliverablesFilterMode::All;
        } else {
            self.deliverables_view_scope =
                crate::drawer::DeliverablesFilterMode::Latest;
        }
        self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
        self.refresh_drawer_metadata(cx);
        self.close_all_popovers();
        cx.notify();
    }

    pub(crate) fn set_deliverables_view_scope(
        &mut self,
        scope: crate::drawer::DeliverablesFilterMode,
        cx: &mut Context<'_, Self>,
    ) {
        self.deliverables_view_scope = scope;
        if matches!(
            self.deliverables,
            Some(crate::drawer::DeliverablesSource::TurnSnapshot(_))
        ) {
            self.deliverables = self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(crate::drawer::DeliverablesSource::Latest);
        }
        self.refresh_drawer_metadata(cx);
        cx.notify();
    }

    pub(crate) fn open_step_file_in_deliverables(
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
                .map(crate::drawer::DeliverablesSource::Latest);
        }
        if self.feed.read(cx).is_path_failed(path) {
            self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
            self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
            self.preview_state.clear();
            self.emit_notice(Some("verify.card.failed"), cx);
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
            self.deliverables_view_scope =
                crate::drawer::DeliverablesFilterMode::All;
        }
        self.refresh_drawer_metadata(cx);
        self.set_preview_file(Some(path.to_owned()), cx);
    }

    fn ensure_composer_surface_from_board(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.surface != StudioSurface::Board {
            return;
        }
        self.close_board_drawer_state(cx);
        self.preview_state.clear();
        let board_sid = self
            .board_state(cx)
            .selected_session_id()
            .filter(|id| *id != crate::ports::UNASSIGNED_QUEUE_SESSION_ID)
            .map(str::to_owned);
        if let Some(sid) = board_sid {
            self.open_session(&sid, cx);
        } else {
            self.surface = StudioSurface::Home;
            self.emit_notice(None, cx);
            cx.emit(StudioEvent::SessionsChanged);
            cx.notify();
        }
    }

    pub(crate) fn quote_file_to_composer(
        &mut self,
        path: &str,
        window: Option<&mut Window>,
        cx: &mut Context<'_, Self>,
    ) {
        self.ensure_composer_surface_from_board(cx);
        let name = crate::ports::basename(path);
        let display = crate::ports::display_path_str(path);
        let quote_text = self.tf(
            "drawer.quote_file_text",
            &[("name", &name), ("path", &display)],
        );
        self.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            &quote_text,
            cx,
        );
        if let Some(window) = window {
            self.prompt.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(crate) fn request_fix_in_chat(
        &mut self,
        summary: String,
        path: Option<String>,
        window: Option<&mut Window>,
        cx: &mut Context<'_, Self>,
    ) {
        self.ensure_composer_surface_from_board(cx);
        let fix_text = if let Some(path) = path.as_deref() {
            let name = crate::ports::basename(path);
            self.tf(
                "drawer.fix_prompt",
                &[("name", &name), ("issue", &summary)],
            )
        } else {
            self.tf("drawer.fix_prompt_generic", &[("issue", &summary)])
        };
        if self.prompt_text(cx).trim().is_empty() {
            self.fill_prompt(&fix_text, cx);
        } else {
            // Preserve the user's in-progress draft and attach fix context as a quote.
            self.set_active_quote(
                crate::quote::QuoteRole::Assistant,
                &fix_text,
                cx,
            );
        }
        if let Some(window) = window {
            self.prompt.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(crate) fn locate_verification_card(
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

    pub(crate) fn visible_workspace_deliverables(
        &self,
        cx: &Context<'_, Self>,
    ) -> Vec<crate::feed::DeliverableItem> {
        let feed = self.feed.read(cx);
        match &self.deliverables {
            Some(crate::drawer::DeliverablesSource::TurnSnapshot(files)) => {
                feed.filter_settled_deliverable_items(files.clone())
            }
            _ => match self.deliverables_view_scope {
                crate::drawer::DeliverablesFilterMode::Latest => feed
                    .latest_deliverable_items()
                    .or_else(|| feed.all_deliverable_items())
                    .unwrap_or_default(),
                crate::drawer::DeliverablesFilterMode::All => {
                    feed.all_deliverable_items().unwrap_or_default()
                }
            },
        }
    }

    /// Probes safe local file status (`Available { len, modified }` or
    /// `MissingOrMoved`) in one single `symlink_metadata` pass per path.
    pub(crate) fn refresh_drawer_metadata(&mut self, cx: &Context<'_, Self>) {
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        let generation = self.drawer_meta_generation;
        let items = self.visible_workspace_deliverables(cx);
        let paths: Vec<String> =
            items.into_iter().map(|item| item.entry.path).collect();
        if paths.is_empty() {
            self.deliverable_statuses.clear();
            self.drawer_meta_task = None;
            return;
        }
        let job = cx.background_executor().spawn(async move {
            let mut statuses =
                std::collections::HashMap::with_capacity(paths.len());
            for path in &paths {
                let key = crate::ports::canonical_path_key(path);
                statuses.insert(key, probe_file_index_status(path));
            }
            statuses
        });
        self.drawer_meta_task = Some(cx.spawn(async move |weak, cx| {
            let statuses = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.drawer_meta_generation != generation {
                    return;
                }
                panel.deliverable_statuses = statuses;
                panel.drawer_meta_task = None;
                cx.notify();
            });
        }));
    }

    pub(crate) fn sync_drawer_files(&mut self, cx: &mut Context<'_, Self>) {
        if !self.drawer_open {
            return;
        }
        let mut changed = false;
        let next = match &self.deliverables {
            Some(crate::drawer::DeliverablesSource::TurnSnapshot(existing)) => {
                let filtered = self
                    .feed
                    .read(cx)
                    .filter_settled_deliverables(existing.clone());
                (!filtered.is_empty()).then_some(
                    crate::drawer::DeliverablesSource::TurnSnapshot(filtered),
                )
            }
            Some(crate::drawer::DeliverablesSource::Latest(_)) | None => self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(crate::drawer::DeliverablesSource::Latest),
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
        if deck_changed {
            // Background eviction of a failed preview falls back silently
            // without bumping `drawer_tab_epoch` / playing a tab slide.
            self.sync_active_drawer_tab_inner(false, cx);
            changed = false;
        } else if matches!(
            self.drawer_deck.active(),
            DrawerTabId::FilePreview(_)
        ) {
            self.check_active_preview_freshness(cx);
        } else if self.drawer_open
            && self.drawer_deck.active() == &DrawerTabId::Diagnostics
            && let Some(diag_sid) = self.active_diagnostics_session_id(cx)
        {
            // Gate diagnostics refresh on structural changes so streaming text
            // deltas never acquire the agent engine mutex per token.
            let (line_count, running_tools, verifications) =
                self.feed.read(cx).diagnostics_structural_stamp();
            let stamp = (
                diag_sid,
                line_count,
                running_tools,
                verifications,
                self.visible_receipts.len(),
                std::mem::discriminant(&self.status),
                self.agent.telemetry_revision(),
            );
            if self.diagnostics_cache.cached_diagnostics.is_none()
                || self.diagnostics_drawer.sync_stamp.as_ref() != Some(&stamp)
            {
                self.diagnostics_drawer.sync_stamp = Some(stamp);
                self.refresh_diagnostics_cache(cx);
            }
        }
        if evicted_failed_preview {
            self.emit_notice(Some("verify.card.failed"), cx);
            changed = false;
        }
        if changed {
            cx.notify();
        }
    }
}
