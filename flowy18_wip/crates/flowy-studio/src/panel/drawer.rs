//! Right-hand workbench drawer shell lifecycle, tab deck transitions, search,
//! and resize dragging.
//!
//! Delegates file preview loading (`preview`), workspace deliverables sync and
//! composer bridges (`workspace_sync`), execution steps state (`steps`), and
//! diagnostics state (`diagnostics`).

mod diagnostics;
mod preview;
mod steps;
mod workspace_sync;

pub(super) use diagnostics::DiagnosticsDrawerState;
pub(super) use steps::ExecutionStepsDrawerState;

use super::{ActivePopover, StudioEvent, StudioPanel};
use crate::drawer::DrawerTabId;
use gpui::{App, Context, Window};

impl StudioPanel {
    pub(crate) fn reset_drawer(&mut self, cx: &mut Context<'_, Self>) {
        self.drawer_open = false;
        self.drawer_expanded = false;
        self.drawer_resize = None;
        self.drawer_width_spring_epoch =
            self.drawer_width_spring_epoch.wrapping_add(1);
        self.drawer_tab_epoch = 0;
        self.drawer_tab_dir = 1.0;
        self.drawer_files_expanded = false;
        self.drawer_works_expanded = false;
        self.steps_drawer.reset_transient();
        self.diagnostics_drawer.reset();
        self.drawer_search_pending_clear = true;
        self.drawer_deck.on_session_changed();
        self.deliverables = None;
        self.inspected_work = None;
        self.inspected_work_cache.clear();
        self.preview_state.clear();
        if matches!(
            self.popover,
            ActivePopover::DrawerAddTab | ActivePopover::DrawerDiagCopy
        ) {
            self.close_all_popovers();
        }
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        self.drawer_meta_task = None;
        self.deliverable_statuses.clear();
        self.refresh_trace_cache(cx);
    }

    fn record_drawer_tab_transition(
        &mut self,
        was_open: bool,
        prev_ix: usize,
        prev_tab: &DrawerTabId,
    ) {
        if !was_open || !self.drawer_open {
            return;
        }
        if self.drawer_deck.active() != prev_tab {
            let next_ix = self.drawer_deck.active_index();
            self.drawer_tab_dir = if next_ix < prev_ix { -1.0 } else { 1.0 };
            self.drawer_tab_epoch =
                self.drawer_tab_epoch.wrapping_add(1).max(1);
        }
    }

    pub(crate) fn open_drawer_tab(
        &mut self,
        tab: DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        self.drawer_open = true;
        self.drawer_deck.open_or_focus(tab);
        self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
        self.sync_active_drawer_tab(cx);
    }

    pub(crate) fn select_drawer_tab(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        if self.drawer_deck.set_active(tab) {
            self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
            self.sync_active_drawer_tab(cx);
        }
    }

    pub(crate) fn close_drawer_tab(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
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
            DrawerTabId::Diagnostics => {
                self.diagnostics_drawer.on_tab_closed();
                if self.popover == ActivePopover::DrawerDiagCopy {
                    self.close_all_popovers();
                }
            }
            DrawerTabId::Deliverables | DrawerTabId::Steps => {}
        }
        self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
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
                        .map(crate::drawer::DeliverablesSource::Latest);
                }
                self.refresh_drawer_metadata(cx);
            }
            DrawerTabId::Steps => {
                self.inspected_work = None;
            }
            DrawerTabId::Diagnostics => {
                self.inspected_work = None;
                if self.diagnostics_drawer.sub_view
                    == crate::ports::DiagnosticsSubView::Context
                    && self
                        .diagnostics_cache
                        .cached_active_context_reports
                        .is_none()
                {
                    self.refresh_active_context_reports();
                }
            }
            DrawerTabId::FilePreview(path) => {
                self.inspected_work = None;
                let path_str = path.to_string_lossy().into_owned();
                if self.preview_state.file.as_deref() == Some(path_str.as_str())
                {
                    self.check_active_preview_freshness(cx);
                } else {
                    self.start_preview_load(path_str, cx);
                }
            }
            DrawerTabId::WorkInspector(work_id) => {
                self.inspected_work =
                    self.inspected_work_cache.get(&work_id).cloned();
            }
        }
        self.refresh_trace_cache(cx);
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

    pub(crate) fn drawer_search_query(&self, cx: &App) -> String {
        if self.drawer_search_pending_clear {
            return String::new();
        }
        self.drawer_search.read(cx).value().to_string()
    }

    pub(crate) fn clear_drawer_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_search_pending_clear = false;
        if !self.drawer_search.read(cx).value().is_empty() {
            self.drawer_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn apply_drawer_search_pending(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.drawer_search_pending_clear {
            return;
        }
        self.drawer_search_pending_clear = false;
        if !self.drawer_search.read(cx).value().is_empty() {
            self.drawer_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
    }

    pub(crate) fn toggle_drawer_files_expanded(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_files_expanded = !self.drawer_files_expanded;
        cx.notify();
    }

    pub(crate) fn toggle_drawer_works_expanded(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_works_expanded = !self.drawer_works_expanded;
        cx.notify();
    }

    /// Opens the right-hand inspector sheet for one running session or queued
    /// receipt without interrupting the user's current conversation.
    ///
    /// Reuses the single `WorkInspector` tab slot in-place when inspecting a
    /// sibling sub-Work so the tab strip never floods.
    pub(crate) fn open_work_inspector(
        &mut self,
        work: crate::drawer::InspectedWork,
        cx: &mut Context<'_, Self>,
    ) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        let work_id = work.tab_id();
        self.drawer_open = true;
        self.inspected_work_cache
            .insert(work_id.clone(), work.clone());
        self.inspected_work = Some(work);
        self.drawer_deck
            .open_or_focus(DrawerTabId::WorkInspector(work_id));
        self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
        self.close_all_popovers();
        self.refresh_trace_cache(cx);
        cx.notify();
    }

    /// Closes whichever right-hand sheet is open immediately without reflowing
    /// widths back to zero.
    pub(crate) fn close_drawer(&mut self, cx: &mut Context<'_, Self>) {
        self.reset_drawer(cx);
        cx.notify();
    }

    /// Number of deliverables available in the current session's latest turn.
    pub(crate) fn deliverable_count(&self, cx: &Context<'_, Self>) -> usize {
        self.feed.read(cx).latest_deliverable_count()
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
            self.drawer_width_spring_epoch =
                self.drawer_width_spring_epoch.wrapping_add(1);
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
}
