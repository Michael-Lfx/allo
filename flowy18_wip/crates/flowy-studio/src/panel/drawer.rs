use std::path::PathBuf;

use super::{ActivePopover, StudioEvent, StudioPanel, StudioSurface};
use crate::drawer::{DrawerTabId, PreviewBody, PreviewMode, load_file_preview};
use flowy_agent::FileEntry;
use gpui::{Context, Focusable, Window};

impl StudioPanel {
    pub(crate) fn reset_drawer(&mut self) {
        self.drawer_open = false;
        self.drawer_expanded = false;
        self.drawer_deck.on_session_changed();
        self.deliverables = None;
        self.inspected_work = None;
        self.inspected_work_cache.clear();
        self.preview_state.clear();
        if self.popover == ActivePopover::DrawerAddTab {
            self.close_all_popovers();
        }
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        self.drawer_meta_task = None;
        self.deliverable_sizes.clear();
        self.refresh_trace_cache();
    }

    pub(crate) fn open_drawer_tab(
        &mut self,
        tab: DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_open = true;
        self.drawer_deck.open_or_focus(tab);
        self.sync_active_drawer_tab(cx);
    }

    pub(crate) fn select_drawer_tab(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        if self.drawer_deck.set_active(tab) {
            self.sync_active_drawer_tab(cx);
        }
    }

    pub(crate) fn close_drawer_tab(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.drawer_deck.close(tab) {
            return;
        }
        match tab {
            DrawerTabId::FilePreview(path) => {
                let path_str = path.to_string_lossy();
                if self.preview_state.file.as_deref() == Some(path_str.as_ref())
                {
                    self.preview_state.clear();
                }
            }
            DrawerTabId::WorkInspector(work_id) => {
                self.inspected_work_cache.remove(work_id);
                if self
                    .inspected_work
                    .as_ref()
                    .is_some_and(|work| work.tab_id() == *work_id)
                {
                    self.inspected_work = None;
                }
            }
            DrawerTabId::Deliverables
            | DrawerTabId::Steps
            | DrawerTabId::Trace => {}
        }
        self.sync_active_drawer_tab(cx);
    }

    fn sync_active_drawer_tab(&mut self, cx: &mut Context<'_, Self>) {
        self.sync_active_drawer_tab_inner(true, cx);
    }

    fn sync_active_drawer_tab_inner(
        &mut self,
        backfill_deliverables: bool,
        cx: &mut Context<'_, Self>,
    ) {
        // Evict any failed FilePreview tabs if fallback landed on another failed file.
        while let DrawerTabId::FilePreview(path) =
            self.drawer_deck.active().clone()
        {
            let path_str = path.to_string_lossy();
            if self.is_preview_path_failed(&path_str, cx) {
                self.drawer_deck.close(&DrawerTabId::FilePreview(path));
            } else {
                break;
            }
        }
        let active = self.drawer_deck.active().clone();
        match active {
            DrawerTabId::Deliverables => {
                self.inspected_work = None;
                if backfill_deliverables && self.deliverables.is_none() {
                    self.deliverables = self
                        .feed
                        .read(cx)
                        .latest_deliverables()
                        .map(crate::drawer::DeliverableScope::Latest);
                }
                self.refresh_drawer_metadata(cx);
            }
            DrawerTabId::Steps | DrawerTabId::Trace => {
                self.inspected_work = None;
            }
            DrawerTabId::FilePreview(path) => {
                self.inspected_work = None;
                let path_str = path.to_string_lossy().into_owned();
                if self.preview_state.file.as_deref() != Some(path_str.as_str())
                {
                    self.start_preview_load(path_str, cx);
                }
            }
            DrawerTabId::WorkInspector(work_id) => {
                self.inspected_work =
                    self.inspected_work_cache.get(&work_id).cloned();
            }
        }
        self.refresh_trace_cache();
        cx.notify();
    }

    pub(crate) fn toggle_drawer_expanded(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_resize = None;
        self.drawer_expanded = !self.drawer_expanded;
        cx.notify();
    }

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
        self.reset_drawer();
        self.drawer_open = true;
        self.deliverables =
            Some(crate::drawer::DeliverableScope::TurnSnapshot(filtered));
        self.deliverables_view_scope =
            crate::drawer::DeliverablesViewScope::Latest;
        self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
        self.close_all_popovers();
        self.refresh_drawer_metadata(cx);
        if let Some(single_path) = quick_single {
            self.set_preview_file(Some(single_path), cx);
        } else {
            cx.notify();
        }
    }

    /// Opens the right-hand inspector sheet for one running session or queued
    /// receipt without interrupting the user's current conversation.
    pub(crate) fn open_work_inspector(
        &mut self,
        work: crate::drawer::InspectedWork,
        cx: &mut Context<'_, Self>,
    ) {
        let work_id = work.tab_id();
        self.drawer_open = true;
        self.inspected_work_cache
            .insert(work_id.clone(), work.clone());
        self.inspected_work = Some(work);
        self.drawer_deck
            .open_or_focus(DrawerTabId::WorkInspector(work_id));
        self.close_all_popovers();
        self.refresh_trace_cache();
        cx.notify();
    }

    /// Toggles the unified right-hand workbench drawer, opening `Deliverables`
    /// when files/artifacts exist or `Steps` before the turn produces files.
    pub(crate) fn toggle_deliverables(&mut self, cx: &mut Context<'_, Self>) {
        if self.drawer_open {
            self.close_drawer(cx);
            return;
        }
        let (latest_files, has_all, has_failures, has_artifacts) = {
            let feed = self.feed.read(cx);
            (
                feed.latest_deliverables(),
                feed.all_deliverable_items().is_some_and(|v| !v.is_empty()),
                !feed.failed_verifications().is_empty(),
                !feed.session_artifacts().is_empty(),
            )
        };
        self.reset_drawer();
        self.drawer_open = true;
        if let Some(files) = latest_files {
            self.deliverables =
                Some(crate::drawer::DeliverableScope::Latest(files));
            self.deliverables_view_scope =
                crate::drawer::DeliverablesViewScope::Latest;
            self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
        } else if has_all || has_failures || has_artifacts {
            self.deliverables_view_scope = if has_all {
                crate::drawer::DeliverablesViewScope::All
            } else {
                crate::drawer::DeliverablesViewScope::Latest
            };
            self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
        } else {
            self.drawer_deck.open_or_focus(DrawerTabId::Steps);
        }
        self.refresh_drawer_metadata(cx);
        self.close_all_popovers();
        cx.notify();
    }

    /// Closes whichever right-hand sheet is open (deliverables or single-work
    /// step inspector).
    pub(crate) fn close_drawer(&mut self, cx: &mut Context<'_, Self>) {
        self.reset_drawer();
        cx.notify();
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

    /// Number of deliverables available in the current session's latest turn.
    pub(crate) fn deliverable_count(&self, cx: &Context<'_, Self>) -> usize {
        self.feed.read(cx).latest_deliverable_count()
    }

    fn is_preview_path_failed(
        &self,
        path: &str,
        cx: &Context<'_, Self>,
    ) -> bool {
        if self.surface == StudioSurface::Board {
            let target_key = crate::ports::canonical_path_key(path);
            return self.active_board_session_group().is_some_and(|group| {
                group.branches.iter().any(|branch| {
                    matches!(
                        &branch.phase,
                        crate::ports::BranchPhase::NeedsApproval {
                            artifact_path,
                            ..
                        } if crate::ports::canonical_path_key(artifact_path)
                            == target_key
                            || branch
                                .deliverable_path
                                .as_deref()
                                .is_some_and(|p| {
                                    crate::ports::canonical_path_key(p)
                                        == target_key
                                })
                    )
                })
            });
        }
        self.feed.read(cx).is_path_failed(path)
    }

    fn start_preview_load(&mut self, target: String, cx: &Context<'_, Self>) {
        self.preview_state.clear();
        let generation = self.preview_state.generation;
        self.preview_state.file = Some(target.clone());
        self.preview_state.mode = PreviewMode::Rendered;
        self.preview_state.body = Some(PreviewBody::Loading);
        let load_path = target;
        let job = cx
            .background_executor()
            .spawn(async move { load_file_preview(&load_path) });
        self.preview_state.task = Some(cx.spawn(async move |weak, cx| {
            let loaded = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.preview_state.generation != generation {
                    return;
                }
                if let Some(failed_path) = panel
                    .preview_state
                    .file
                    .clone()
                    .filter(|p| panel.is_preview_path_failed(p, cx))
                {
                    panel.preview_state.clear();
                    if panel.surface != StudioSurface::Board {
                        panel.drawer_deck.close(&DrawerTabId::FilePreview(
                            PathBuf::from(failed_path),
                        ));
                        panel.sync_active_drawer_tab(cx);
                    }
                    panel.emit_notice(Some("verify.card.failed"), cx);
                    return;
                }
                panel.preview_state.body = Some(loaded);
                panel.preview_state.task = None;
                cx.notify();
            });
        }));
    }

    /// Picks a file to preview asynchronously inside the drawer; `None` closes
    /// the active file preview tab (or clears Board preview).
    pub(crate) fn set_preview_file(
        &mut self,
        path: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(target) = path.as_deref()
            && self.is_preview_path_failed(target, cx)
        {
            self.preview_state.clear();
            if self.surface != StudioSurface::Board {
                self.drawer_deck
                    .close(&DrawerTabId::FilePreview(PathBuf::from(target)));
                self.sync_active_drawer_tab(cx);
            }
            self.emit_notice(Some("verify.card.failed"), cx);
            return;
        }
        let Some(target) = path else {
            self.preview_state.clear();
            if self.surface != StudioSurface::Board {
                if let DrawerTabId::FilePreview(active_path) =
                    self.drawer_deck.active().clone()
                {
                    self.drawer_deck
                        .close(&DrawerTabId::FilePreview(active_path));
                }
                if matches!(
                    self.drawer_deck.active(),
                    DrawerTabId::FilePreview(_)
                ) {
                    self.drawer_deck.set_active(&DrawerTabId::Deliverables);
                }
                self.sync_active_drawer_tab(cx);
            } else {
                cx.notify();
            }
            return;
        };
        if self.surface != StudioSurface::Board {
            self.inspected_work = None;
            self.drawer_deck.open_or_focus(DrawerTabId::FilePreview(
                PathBuf::from(&target),
            ));
        }
        self.start_preview_load(target, cx);
        cx.notify();
    }

    pub(crate) fn toggle_preview_state_mode(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.preview_state.mode = match self.preview_state.mode {
            PreviewMode::Rendered => PreviewMode::Source,
            PreviewMode::Source => PreviewMode::Rendered,
        };
        cx.notify();
    }

    pub(crate) fn copy_preview_state(
        &mut self,
        generation: u64,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.preview_state.generation != generation {
            return;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.preview_state.copied_generation = Some(generation);
        self.preview_state.copy_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.preview_state.copied_generation == Some(generation) {
                    panel.preview_state.copied_generation = None;
                    panel.preview_state.copy_task = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(crate) fn begin_drawer_resize(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let initial_w = if self.drawer_expanded {
            crate::drawer::compute_drawer_width_expanded(
                self.workspace_width_px,
                self.drawer_width,
                true,
            )
            .min(crate::drawer::DRAWER_MAX_W)
        } else {
            self.drawer_width
        };
        self.drawer_expanded = false;
        self.drawer_resize = Some(flowy_ui::PanelResizeDrag::new(
            position,
            initial_w,
            flowy_ui::PanelResizeEdge::Leading,
            crate::drawer::DRAWER_MIN_W,
            crate::drawer::DRAWER_MAX_W,
            crate::drawer::DRAWER_DEFAULT_W,
        ));
        cx.notify();
    }

    pub(crate) fn update_drawer_resize(
        &mut self,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(drag) = self.drawer_resize.as_mut() {
            drag.width_at(event.position);
            cx.notify();
        }
    }

    pub(crate) fn finish_drawer_resize(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(drag) = self.drawer_resize.take() {
            self.drawer_width =
                crate::drawer::clamp_drawer_preferred(drag.current_width);
            cx.emit(StudioEvent::DrawerWidthChanged(self.drawer_width));
            cx.notify();
        }
    }

    pub(crate) fn reset_drawer_width(&mut self, cx: &mut Context<'_, Self>) {
        self.drawer_resize = None;
        self.drawer_expanded = false;
        self.drawer_width = crate::drawer::DRAWER_DEFAULT_W;
        cx.emit(StudioEvent::DrawerWidthChanged(self.drawer_width));
        cx.notify();
    }

    pub(crate) fn set_deliverables_view_scope(
        &mut self,
        scope: crate::drawer::DeliverablesViewScope,
        cx: &mut Context<'_, Self>,
    ) {
        self.deliverables_view_scope = scope;
        if matches!(
            self.deliverables,
            Some(crate::drawer::DeliverableScope::TurnSnapshot(_))
        ) {
            self.deliverables = self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(crate::drawer::DeliverableScope::Latest);
        }
        self.refresh_drawer_metadata(cx);
        cx.notify();
    }

    pub(crate) fn toggle_step_turn(
        &mut self,
        session_id: &str,
        turn_ix: usize,
        cx: &mut Context<'_, Self>,
    ) {
        let entry = self
            .step_turn_toggled
            .entry(session_id.to_owned())
            .or_default();
        if !entry.remove(&turn_ix) {
            entry.insert(turn_ix);
        }
        cx.notify();
    }

    pub(crate) fn toggle_step_item(
        &mut self,
        item_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.expanded_step_items.remove(&item_id) {
            self.expanded_step_items.insert(item_id);
        }
        cx.notify();
    }

    pub(crate) fn copy_drawer_step_text(
        &mut self,
        item_id: String,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.drawer_step_copy_epoch =
            self.drawer_step_copy_epoch.wrapping_add(1);
        let epoch = self.drawer_step_copy_epoch;
        self.drawer_step_copied = Some((item_id.clone(), epoch));
        self.drawer_step_copy_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.drawer_step_copied == Some((item_id, epoch)) {
                    panel.drawer_step_copied = None;
                    panel.drawer_step_copy_task = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(crate) fn open_step_file_in_deliverables(
        &mut self,
        path: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_open = true;
        self.inspected_work = None;
        if self.deliverables.is_none() {
            self.deliverables = self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(crate::drawer::DeliverableScope::Latest);
        }
        if self.feed.read(cx).is_path_failed(path) {
            self.drawer_deck.open_or_focus(DrawerTabId::Deliverables);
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
                crate::drawer::DeliverablesViewScope::All;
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
        self.board_state.close_action_drawer();
        self.preview_state.clear();
        let board_sid = self
            .board_state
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
            crate::composer::QuoteRole::Assistant,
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
                crate::composer::QuoteRole::Assistant,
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
            Some(crate::drawer::DeliverableScope::TurnSnapshot(files)) => {
                feed.filter_settled_deliverable_items(files.clone())
            }
            _ => match self.deliverables_view_scope {
                crate::drawer::DeliverablesViewScope::Latest => feed
                    .latest_deliverable_items()
                    .or_else(|| feed.all_deliverable_items())
                    .unwrap_or_default(),
                crate::drawer::DeliverablesViewScope::All => {
                    feed.all_deliverable_items().unwrap_or_default()
                }
            },
        }
    }

    pub(crate) fn refresh_drawer_metadata(&mut self, cx: &Context<'_, Self>) {
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        let generation = self.drawer_meta_generation;
        let items = self.visible_workspace_deliverables(cx);
        let paths: Vec<String> =
            items.into_iter().map(|item| item.entry.path).collect();
        if paths.is_empty() {
            self.deliverable_sizes.clear();
            self.drawer_meta_task = None;
            return;
        }
        let job = cx.background_executor().spawn(async move {
            let mut sizes =
                std::collections::HashMap::with_capacity(paths.len());
            for path in &paths {
                let key = crate::ports::canonical_path_key(path);
                let size = crate::ports::resolve_safe_local_file(path)
                    .and_then(|safe| {
                        std::fs::symlink_metadata(&safe).ok().map(|m| (safe, m))
                    })
                    .filter(|(safe, meta)| {
                        meta.is_file()
                            && !crate::ports::is_link_or_unsafe_reparse(
                                safe, meta,
                            )
                    })
                    .map(|(_, meta)| meta.len());
                sizes.insert(key, size);
            }
            sizes
        });
        self.drawer_meta_task = Some(cx.spawn(async move |weak, cx| {
            let sizes = job.await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.drawer_meta_generation != generation {
                    return;
                }
                panel.deliverable_sizes = sizes;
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
            Some(crate::drawer::DeliverableScope::TurnSnapshot(existing)) => {
                let filtered = self
                    .feed
                    .read(cx)
                    .filter_settled_deliverables(existing.clone());
                (!filtered.is_empty()).then_some(
                    crate::drawer::DeliverableScope::TurnSnapshot(filtered),
                )
            }
            Some(crate::drawer::DeliverableScope::Latest(_)) | None => self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(crate::drawer::DeliverableScope::Latest),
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
            self.sync_active_drawer_tab_inner(false, cx);
            changed = false;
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
