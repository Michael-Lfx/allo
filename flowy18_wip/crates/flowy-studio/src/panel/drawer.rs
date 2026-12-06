//! Right-hand workbench drawer shell lifecycle, tab deck transitions, search,
//! and resize dragging.
//!
//! Delegates file preview loading (`preview`), workspace deliverables sync and
//! composer bridges (`workspace_sync`), and in subsequent slices execution
//! steps and diagnostics sub-states.

mod preview;
mod workspace_sync;

use super::{ActivePopover, StudioEvent, StudioPanel};
use crate::drawer::DrawerTabId;
use gpui::{App, Context, Window};

impl StudioPanel {
    pub(crate) fn reset_drawer(&mut self) {
        self.drawer_open = false;
        self.drawer_expanded = false;
        self.drawer_resize = None;
        self.drawer_width_spring_epoch =
            self.drawer_width_spring_epoch.wrapping_add(1);
        self.drawer_tab_epoch = 0;
        self.drawer_tab_dir = 1.0;
        self.drawer_files_expanded = false;
        self.drawer_works_expanded = false;
        self.closing_step_turn = None;
        self.closing_step_turn_task = None;
        self.closing_step_item = None;
        self.closing_step_item_task = None;
        self.diagnostics_sub_view = crate::ports::DiagnosticsSubView::Calls;
        self.diagnostics_session_id = None;
        crate::board::state::ROUTER_AGENT_ID
            .clone_into(&mut self.diagnostics_context_agent);
        self.diagnostics_expanded_turns.clear();
        self.diagnostics_closing_turn = None;
        self.diagnostics_closing_turn_task = None;
        self.diagnostics_expanded_spans.clear();
        self.diagnostics_closing_span = None;
        self.diagnostics_closing_span_task = None;
        self.diagnostics_expanded_ctx_cats.clear();
        self.diagnostics_focused_span_id = None;
        self.diagnostics_copied_key = None;
        self.diagnostics_copy_task = None;
        self.diagnostics_sync_stamp = None;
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
        self.refresh_trace_cache();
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
                self.diagnostics_session_id = None;
                self.diagnostics_focused_span_id = None;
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
                if self.diagnostics_sub_view
                    == crate::ports::DiagnosticsSubView::Context
                    && self.cached_active_context_reports.is_none()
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
        self.refresh_trace_cache();
        cx.notify();
    }

    /// Closes whichever right-hand sheet is open immediately without reflowing
    /// widths back to zero.
    pub(crate) fn close_drawer(&mut self, cx: &mut Context<'_, Self>) {
        self.reset_drawer();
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

    fn arm_closing_step_turn(
        &mut self,
        session_id: String,
        turn_ix: usize,
        cx: &Context<'_, Self>,
    ) {
        let key = (session_id, turn_ix);
        self.closing_step_turn = Some(key.clone());
        self.closing_step_turn_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::SLOW * 2)
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.closing_step_turn.as_ref() == Some(&key) {
                    panel.closing_step_turn = None;
                    panel.closing_step_turn_task = None;
                    cx.notify();
                }
            });
        }));
    }

    fn arm_closing_step_item(
        &mut self,
        item_id: String,
        cx: &Context<'_, Self>,
    ) {
        self.closing_step_item = Some(item_id.clone());
        self.closing_step_item_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::SLOW * 2)
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.closing_step_item.as_deref() == Some(item_id.as_str())
                {
                    panel.closing_step_item = None;
                    panel.closing_step_item_task = None;
                    cx.notify();
                }
            });
        }));
    }

    pub(crate) fn toggle_step_turn(
        &mut self,
        session_id: &str,
        turn_ix: usize,
        was_expanded: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let entry = self
            .step_turn_toggled
            .entry(session_id.to_owned())
            .or_default();
        if !entry.remove(&turn_ix) {
            entry.insert(turn_ix);
        }
        if was_expanded {
            self.arm_closing_step_turn(session_id.to_owned(), turn_ix, cx);
        } else if self
            .closing_step_turn
            .as_ref()
            .is_some_and(|(sid, ix)| sid == session_id && *ix == turn_ix)
        {
            self.closing_step_turn = None;
            self.closing_step_turn_task = None;
        }
        cx.notify();
    }

    pub(crate) fn toggle_step_item(
        &mut self,
        item_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.expanded_step_items.remove(&item_id) {
            self.arm_closing_step_item(item_id, cx);
        } else {
            if self.closing_step_item.as_deref() == Some(item_id.as_str()) {
                self.closing_step_item = None;
                self.closing_step_item_task = None;
            }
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

    /// Unified handler for decoupled [`crate::ports::InspectRequest`] events
    /// emitted by Chat history blocks, `WorkingIndicator`, and Hub rows.
    pub(crate) fn handle_inspect(
        &mut self,
        req: crate::ports::InspectRequest,
        cx: &mut Context<'_, Self>,
    ) {
        match req {
            crate::ports::InspectRequest::FilePreview { path } => {
                self.open_drawer_file_preview(
                    path.to_string_lossy().into_owned(),
                    cx,
                );
            }
            crate::ports::InspectRequest::Work { work_id } => {
                let title = self
                    .active_session_child_works()
                    .into_iter()
                    .find(|w| w.work_id == work_id)
                    .map_or_else(
                        || self.t("chat.bg_task_fallback"),
                        |w| w.title,
                    );
                self.open_work_inspector(
                    crate::drawer::InspectedWork::Session {
                        id: work_id,
                        title,
                    },
                    cx,
                );
            }
            crate::ports::InspectRequest::Diagnostics {
                session_id,
                sub_view,
                filter,
                focus,
            } => {
                self.close_all_popovers();
                self.diagnostics_session_id = session_id;
                self.diagnostics_sub_view = sub_view;
                if let Some(next_filter) = filter {
                    self.trace_filter = next_filter;
                }
                if sub_view == crate::ports::DiagnosticsSubView::Context {
                    self.cached_active_context_reports = None;
                }
                self.open_drawer_tab(DrawerTabId::Diagnostics, cx);
                self.apply_diagnostics_focus(focus);
                cx.notify();
            }
        }
    }

    fn apply_diagnostics_focus(
        &mut self,
        focus: Option<crate::ports::InspectFocus>,
    ) {
        let Some((_, spans)) = self.cached_diagnostics.as_ref() else {
            self.diagnostics_focused_span_id = None;
            return;
        };
        let Some(focus) = focus else {
            self.diagnostics_focused_span_id = None;
            if self.diagnostics_expanded_turns.is_empty()
                && let Some(last) = spans.iter().map(|s| s.turn_index).max()
            {
                self.diagnostics_expanded_turns.insert(last);
            }
            return;
        };

        let matched = match focus {
            crate::ports::InspectFocus::SpanId(id) => {
                spans.iter().find(|s| s.span_id == id)
            }
            crate::ports::InspectFocus::ToolCallId(cid) => spans
                .iter()
                .find(|s| s.tool_call_id.as_deref() == Some(cid.as_str()))
                .or_else(|| {
                    spans.iter().rev().find(|s| {
                        matches!(
                            s.status,
                            crate::ports::InvocationStatus::Error
                        )
                    })
                }),
            crate::ports::InspectFocus::VerificationReport(rid) => spans
                .iter()
                .find(|s| s.report_id.as_deref() == Some(rid.as_str())),
            crate::ports::InspectFocus::TurnError => spans
                .iter()
                .rev()
                .find(|s| matches!(s.kind, crate::ports::InvocationKind::Error))
                .or_else(|| {
                    spans.iter().rev().find(|s| {
                        matches!(
                            s.status,
                            crate::ports::InvocationStatus::Error
                        )
                    })
                }),
            crate::ports::InspectFocus::Turn(turn_ix) => {
                self.diagnostics_expanded_turns.insert(turn_ix);
                spans.iter().find(|s| s.turn_index == turn_ix)
            }
        };

        if let Some(span) = matched {
            self.diagnostics_expanded_turns.insert(span.turn_index);
            self.diagnostics_expanded_spans.insert(span.span_id.clone());
            self.diagnostics_focused_span_id = Some(span.span_id.clone());
        } else {
            self.diagnostics_focused_span_id = None;
        }
    }

    pub(crate) fn set_diagnostics_sub_view(
        &mut self,
        sub_view: crate::ports::DiagnosticsSubView,
        cx: &mut Context<'_, Self>,
    ) {
        if self.diagnostics_sub_view == sub_view {
            return;
        }
        self.diagnostics_sub_view = sub_view;
        if sub_view == crate::ports::DiagnosticsSubView::Context {
            self.refresh_active_context_reports();
        } else {
            self.refresh_diagnostics_cache();
        }
        cx.notify();
    }

    pub(crate) fn popout_diagnostics_modal(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(sid) = self
            .active_diagnostics_session_id()
            .or_else(|| self.agent.active_session_id())
        else {
            return;
        };
        match self.diagnostics_sub_view {
            crate::ports::DiagnosticsSubView::Calls => {
                self.open_session_trace_modal(sid, cx);
            }
            crate::ports::DiagnosticsSubView::Context => {
                let agent_id = self.diagnostics_context_agent.clone();
                let cat = self.primary_context_focus_category();
                self.open_session_context_modal(sid, agent_id, cat, cx);
            }
        }
    }

    pub(crate) fn toggle_diagnostics_turn(
        &mut self,
        turn_ix: usize,
        was_expanded: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if was_expanded {
            // If turns set was empty (relying on default-latest), ensure it no
            // longer expands via empty-default when collapsing the latest turn.
            if self.diagnostics_expanded_turns.is_empty() {
                self.diagnostics_expanded_turns.insert(usize::MAX);
            }
            self.diagnostics_expanded_turns.remove(&turn_ix);
            self.diagnostics_closing_turn = Some(turn_ix);
            self.diagnostics_closing_turn_task =
                Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(crate::motion::SLOW * 2)
                        .await;
                    let _ = weak.update(cx, |panel, cx| {
                        if panel.diagnostics_closing_turn == Some(turn_ix) {
                            panel.diagnostics_closing_turn = None;
                            panel.diagnostics_closing_turn_task = None;
                            cx.notify();
                        }
                    });
                }));
        } else {
            self.diagnostics_expanded_turns.remove(&usize::MAX);
            self.diagnostics_expanded_turns.insert(turn_ix);
            if self.diagnostics_closing_turn == Some(turn_ix) {
                self.diagnostics_closing_turn = None;
                self.diagnostics_closing_turn_task = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_diagnostics_span(
        &mut self,
        span_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.diagnostics_expanded_spans.remove(&span_id) {
            self.diagnostics_closing_span = Some(span_id.clone());
            self.diagnostics_closing_span_task =
                Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(crate::motion::SLOW * 2)
                        .await;
                    let _ = weak.update(cx, |panel, cx| {
                        if panel.diagnostics_closing_span.as_deref()
                            == Some(span_id.as_str())
                        {
                            panel.diagnostics_closing_span = None;
                            panel.diagnostics_closing_span_task = None;
                            cx.notify();
                        }
                    });
                }));
        } else {
            if self.diagnostics_closing_span.as_deref()
                == Some(span_id.as_str())
            {
                self.diagnostics_closing_span = None;
                self.diagnostics_closing_span_task = None;
            }
            self.diagnostics_expanded_spans.insert(span_id);
        }
        cx.notify();
    }

    /// Formats and copies a single diagnostic span lazily on click so
    /// `Render::render` never allocates per-row copy payloads.
    pub(crate) fn copy_diagnostics_span(
        &mut self,
        span_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(payload) =
            self.cached_diagnostics.as_ref().and_then(|(_, spans)| {
                spans
                    .iter()
                    .find(|span| span.span_id == span_id)
                    .map(crate::ports::format_span_copy_text)
            })
        else {
            return;
        };
        self.copy_diagnostics_text(span_id, payload, cx);
    }

    pub(crate) fn copy_diagnostics_text(
        &mut self,
        key: String,
        payload: String,
        cx: &mut Context<'_, Self>,
    ) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(payload));
        self.diagnostics_copy_epoch =
            self.diagnostics_copy_epoch.wrapping_add(1);
        let epoch = self.diagnostics_copy_epoch;
        self.diagnostics_copied_key = Some((key.clone(), epoch));
        self.diagnostics_copy_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.diagnostics_copied_key == Some((key, epoch)) {
                    panel.diagnostics_copied_key = None;
                    panel.diagnostics_copy_task = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(crate) fn copy_diagnostics_filtered_jsonl(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let jsonl = self.cached_diagnostics.as_ref().map_or_else(
            String::new,
            |(_, spans)| {
                crate::ports::format_diagnostics_jsonl(spans, self.trace_filter)
            },
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(jsonl));
        self.emit_notice(Some("trace.copied"), cx);
    }

    pub(crate) fn copy_diagnostics_summary_bundle(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let sid = self
            .active_diagnostics_session_id()
            .or_else(|| self.agent.active_session_id())
            .unwrap_or_default();
        let ctx_line = self.active_context_clipboard_summary(&sid);
        let spans = self
            .cached_diagnostics
            .as_ref()
            .map_or(&[][..], |(_, rows)| rows.as_slice());
        let summary = crate::ports::format_diagnostic_summary(
            &sid,
            ctx_line.as_deref(),
            spans,
            self.trace_filter,
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(summary));
        self.emit_notice(Some("trace.copied"), cx);
    }

    pub(crate) fn copy_active_turn_error(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = match &self.status {
            flowy_agent::TurnStatus::Error { message }
                if !message.trim().is_empty() =>
            {
                crate::ports::redact_diagnostic_payload(message)
            }
            flowy_agent::TurnStatus::DeliveryFailed => {
                self.t("chat.status_delivery_failed")
            }
            _ => crate::ports::redact_diagnostic_payload(
                &self.working_label(&self.status),
            ),
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(raw));
        self.working.update(cx, |working, cx| {
            working.mark_error_copied(cx);
        });
        self.emit_notice(Some("chat.copied"), cx);
    }
}
