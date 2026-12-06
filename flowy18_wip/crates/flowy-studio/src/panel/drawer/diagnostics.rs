//! Diagnostics drawer tab state machine, focus resolution, and copy actions.
//!
//! Owns `DiagnosticsDrawerState` (sub-view selection, turn/span/context-category
//! expansion, collapse animation guards, focus highlight, epoch-guarded copy
//! feedback, and structural sync stamp) plus `StudioPanel` handlers for
//! `InspectRequest`, popout modals, and redacted clipboard exports. Does not
//! render GPUI diagnostics panes or manage tab deck navigation.

use std::collections::HashSet;

use gpui::{Context, Task};

use super::super::StudioPanel;
use crate::drawer::DrawerTabId;
use crate::ports::{
    DiagnosticsSubView, InspectFocus, InspectRequest, InvocationKind,
    InvocationSpan, InvocationStatus,
};

/// Structural fingerprint used by `sync_drawer_files` to skip diagnostics
/// cache refreshes on streaming text deltas.
pub type DiagnosticsSyncStamp = (
    String,
    usize,
    usize,
    usize,
    usize,
    std::mem::Discriminant<flowy_agent::TurnStatus>,
    u64,
);

/// Encapsulated state for the right-hand Diagnostics drawer tab.
pub struct DiagnosticsDrawerState {
    pub(crate) sub_view: DiagnosticsSubView,
    pub(crate) session_id: Option<String>,
    pub(crate) context_agent: String,
    pub(crate) expanded_turns: HashSet<usize>,
    pub(crate) closing_turn: Option<usize>,
    closing_turn_task: Option<Task<()>>,
    pub(crate) expanded_spans: HashSet<String>,
    pub(crate) closing_span: Option<String>,
    closing_span_task: Option<Task<()>>,
    pub(crate) expanded_ctx_cats: HashSet<String>,
    pub(crate) focused_span_id: Option<String>,
    pub(crate) copied_key: Option<(String, u64)>,
    copy_epoch: u64,
    copy_task: Option<Task<()>>,
    /// Structural fingerprint of the last `sync_drawer_files` diagnostics
    /// refresh so streaming text deltas stay 0-mutex / 120fps.
    pub(crate) sync_stamp: Option<DiagnosticsSyncStamp>,
}

impl Default for DiagnosticsDrawerState {
    fn default() -> Self {
        Self {
            sub_view: DiagnosticsSubView::Calls,
            session_id: None,
            context_agent: crate::board::state::ROUTER_AGENT_ID.to_owned(),
            expanded_turns: HashSet::new(),
            closing_turn: None,
            closing_turn_task: None,
            expanded_spans: HashSet::new(),
            closing_span: None,
            closing_span_task: None,
            expanded_ctx_cats: HashSet::new(),
            focused_span_id: None,
            copied_key: None,
            copy_epoch: 0,
            copy_task: None,
            sync_stamp: None,
        }
    }
}

impl DiagnosticsDrawerState {
    /// Resets all 15 diagnostics drawer state fields back to defaults on
    /// drawer close or session switch.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Clears session-pinned focus when the Diagnostics tab is closed.
    pub(super) fn on_tab_closed(&mut self) {
        self.session_id = None;
        self.focused_span_id = None;
    }

    fn apply_focus(
        &mut self,
        spans: Option<&[InvocationSpan]>,
        focus: Option<InspectFocus>,
    ) {
        let Some(spans) = spans else {
            self.focused_span_id = None;
            return;
        };
        let Some(focus) = focus else {
            self.focused_span_id = None;
            if self.expanded_turns.is_empty()
                && let Some(last) = spans.iter().map(|s| s.turn_index).max()
            {
                self.expanded_turns.insert(last);
            }
            return;
        };

        let matched = match focus {
            InspectFocus::SpanId(id) => spans.iter().find(|s| s.span_id == id),
            InspectFocus::ToolCallId(cid) => spans
                .iter()
                .find(|s| s.tool_call_id.as_deref() == Some(cid.as_str()))
                .or_else(|| {
                    spans
                        .iter()
                        .rev()
                        .find(|s| matches!(s.status, InvocationStatus::Error))
                }),
            InspectFocus::VerificationReport(rid) => spans
                .iter()
                .find(|s| s.report_id.as_deref() == Some(rid.as_str())),
            InspectFocus::TurnError => spans
                .iter()
                .rev()
                .find(|s| matches!(s.kind, InvocationKind::Error))
                .or_else(|| {
                    spans
                        .iter()
                        .rev()
                        .find(|s| matches!(s.status, InvocationStatus::Error))
                }),
            InspectFocus::Turn(turn_ix) => {
                self.expanded_turns.insert(turn_ix);
                spans.iter().find(|s| s.turn_index == turn_ix)
            }
        };

        if let Some(span) = matched {
            self.expanded_turns.insert(span.turn_index);
            self.expanded_spans.insert(span.span_id.clone());
            self.focused_span_id = Some(span.span_id.clone());
        } else {
            self.focused_span_id = None;
        }
    }

    fn toggle_turn_state(
        &mut self,
        turn_ix: usize,
        was_expanded: bool,
    ) -> bool {
        if was_expanded {
            // If turns set was empty (relying on default-latest), ensure it no
            // longer expands via empty-default when collapsing the latest turn.
            if self.expanded_turns.is_empty() {
                self.expanded_turns.insert(usize::MAX);
            }
            self.expanded_turns.remove(&turn_ix);
            self.closing_turn = Some(turn_ix);
            self.closing_turn_task = None;
            true
        } else {
            self.expanded_turns.remove(&usize::MAX);
            self.expanded_turns.insert(turn_ix);
            if self.closing_turn == Some(turn_ix) {
                self.closing_turn = None;
                self.closing_turn_task = None;
            }
            false
        }
    }

    fn toggle_span_state(&mut self, span_id: String) -> Option<String> {
        if self.expanded_spans.remove(&span_id) {
            self.closing_span = Some(span_id.clone());
            self.closing_span_task = None;
            Some(span_id)
        } else {
            if self.closing_span.as_deref() == Some(span_id.as_str()) {
                self.closing_span = None;
                self.closing_span_task = None;
            }
            self.expanded_spans.insert(span_id);
            None
        }
    }

    fn clear_closing_turn_if(&mut self, turn_ix: usize) -> bool {
        if self.closing_turn == Some(turn_ix) {
            self.closing_turn = None;
            self.closing_turn_task = None;
            true
        } else {
            false
        }
    }

    fn clear_closing_span_if(&mut self, span_id: &str) -> bool {
        if self.closing_span.as_deref() == Some(span_id) {
            self.closing_span = None;
            self.closing_span_task = None;
            true
        } else {
            false
        }
    }

    fn begin_copy(&mut self, key: String) -> u64 {
        self.copy_epoch = self.copy_epoch.wrapping_add(1);
        let epoch = self.copy_epoch;
        self.copied_key = Some((key, epoch));
        epoch
    }

    fn clear_copy_if(&mut self, key: &str, epoch: u64) -> bool {
        if self
            .copied_key
            .as_ref()
            .is_some_and(|(id, ep)| id == key && *ep == epoch)
        {
            self.copied_key = None;
            self.copy_task = None;
            true
        } else {
            false
        }
    }
}

impl StudioPanel {
    /// Unified handler for decoupled [`crate::ports::InspectRequest`] events
    /// emitted by Chat history blocks, `WorkingIndicator`, and Hub rows.
    pub(crate) fn handle_inspect(
        &mut self,
        req: InspectRequest,
        cx: &mut Context<'_, Self>,
    ) {
        match req {
            InspectRequest::FilePreview { path } => {
                self.open_drawer_file_preview(
                    path.to_string_lossy().into_owned(),
                    cx,
                );
            }
            InspectRequest::Work { work_id } => {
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
            InspectRequest::Diagnostics {
                session_id,
                sub_view,
                filter,
                focus,
            } => {
                self.close_all_popovers();
                self.diagnostics_drawer.session_id = session_id;
                self.diagnostics_drawer.sub_view = sub_view;
                if let Some(next_filter) = filter {
                    self.trace_filter = next_filter;
                }
                if sub_view == DiagnosticsSubView::Context {
                    self.diagnostics_cache.cached_active_context_reports = None;
                }
                self.open_drawer_tab(DrawerTabId::Diagnostics, cx);
                self.apply_diagnostics_focus(focus);
                self.sync_board_view(cx);
                cx.notify();
            }
        }
    }

    fn apply_diagnostics_focus(&mut self, focus: Option<InspectFocus>) {
        let spans = self
            .diagnostics_cache
            .cached_diagnostics
            .as_ref()
            .map(|(_, rows)| rows.as_slice());
        self.diagnostics_drawer.apply_focus(spans, focus);
    }

    pub(crate) fn set_diagnostics_sub_view(
        &mut self,
        sub_view: DiagnosticsSubView,
        cx: &mut Context<'_, Self>,
    ) {
        if self.diagnostics_drawer.sub_view == sub_view {
            return;
        }
        self.diagnostics_drawer.sub_view = sub_view;
        if sub_view == DiagnosticsSubView::Context {
            self.refresh_active_context_reports();
        } else {
            self.refresh_diagnostics_cache(cx);
        }
        cx.notify();
    }

    pub(crate) fn popout_diagnostics_modal(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(sid) = self
            .active_diagnostics_session_id(cx)
            .or_else(|| self.agent.active_session_id())
        else {
            return;
        };
        match self.diagnostics_drawer.sub_view {
            DiagnosticsSubView::Calls => {
                self.open_session_trace_modal(sid, cx);
            }
            DiagnosticsSubView::Context => {
                let agent_id = self.diagnostics_drawer.context_agent.clone();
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
        if self
            .diagnostics_drawer
            .toggle_turn_state(turn_ix, was_expanded)
        {
            self.diagnostics_drawer.closing_turn_task =
                Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(crate::motion::SLOW * 2)
                        .await;
                    let _ = weak.update(cx, |panel, cx| {
                        if panel
                            .diagnostics_drawer
                            .clear_closing_turn_if(turn_ix)
                        {
                            panel.sync_board_view(cx);
                            cx.notify();
                        }
                    });
                }));
        }
        self.sync_board_view(cx);
        cx.notify();
    }

    pub(crate) fn toggle_diagnostics_span(
        &mut self,
        span_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(closing_id) =
            self.diagnostics_drawer.toggle_span_state(span_id)
        {
            self.diagnostics_drawer.closing_span_task =
                Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(crate::motion::SLOW * 2)
                        .await;
                    let _ = weak.update(cx, |panel, cx| {
                        if panel
                            .diagnostics_drawer
                            .clear_closing_span_if(&closing_id)
                        {
                            panel.sync_board_view(cx);
                            cx.notify();
                        }
                    });
                }));
        }
        self.sync_board_view(cx);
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
            self.diagnostics_cache.cached_diagnostics.as_ref().and_then(
                |(_, spans)| {
                    spans
                        .iter()
                        .find(|span| span.span_id == span_id)
                        .map(crate::ports::format_span_copy_text)
                },
            )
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
        let epoch = self.diagnostics_drawer.begin_copy(key.clone());
        self.diagnostics_drawer.copy_task =
            Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                    .await;
                let _ = weak.update(cx, |panel, cx| {
                    if panel.diagnostics_drawer.clear_copy_if(&key, epoch) {
                        panel.sync_board_view(cx);
                        cx.notify();
                    }
                });
            }));
        self.sync_board_view(cx);
        cx.notify();
    }

    pub(crate) fn copy_diagnostics_filtered_jsonl(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let jsonl = self
            .diagnostics_cache
            .cached_diagnostics
            .as_ref()
            .map_or_else(String::new, |(_, spans)| {
                crate::ports::format_diagnostics_jsonl(spans, self.trace_filter)
            });
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(jsonl));
        self.emit_notice(Some("trace.copied"), cx);
    }

    pub(crate) fn copy_diagnostics_summary_bundle(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let sid = self
            .active_diagnostics_session_id(cx)
            .or_else(|| self.agent.active_session_id())
            .unwrap_or_default();
        let ctx_line = self.active_context_clipboard_summary(&sid);
        let spans = self
            .diagnostics_cache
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

#[cfg(test)]
mod tests {
    use super::DiagnosticsDrawerState;
    use crate::board::state::ROUTER_AGENT_ID;
    use crate::ports::{
        DiagnosticsSubView, InspectFocus, InvocationKind, InvocationSpan,
        InvocationStatus,
    };

    fn sample_span(
        span_id: &str,
        turn_index: usize,
        kind: InvocationKind,
        status: InvocationStatus,
        tool_call_id: Option<&str>,
        report_id: Option<&str>,
    ) -> InvocationSpan {
        InvocationSpan {
            span_id: span_id.to_owned(),
            parent_span_id: None,
            turn_index,
            turn_title: format!("Turn {turn_index}"),
            agent_id: ROUTER_AGENT_ID.to_owned(),
            kind,
            name: span_id.to_owned(),
            status,
            summary: String::new(),
            input_payload: None,
            output_payload: None,
            error_message: None,
            tool_call_id: tool_call_id.map(str::to_owned),
            report_id: report_id.map(str::to_owned),
            telemetry: None,
        }
    }

    #[test]
    fn default_and_reset_restore_all_fields() {
        let mut state = DiagnosticsDrawerState::default();
        assert_eq!(state.sub_view, DiagnosticsSubView::Calls);
        assert_eq!(state.context_agent, ROUTER_AGENT_ID);
        assert!(state.session_id.is_none());

        state.sub_view = DiagnosticsSubView::Context;
        state.session_id = Some("sid-42".to_owned());
        state.context_agent = "worker-alpha".to_owned();
        state.expanded_turns.insert(2);
        state.closing_turn = Some(1);
        state.expanded_spans.insert("sp-1".to_owned());
        state.closing_span = Some("sp-0".to_owned());
        state.expanded_ctx_cats.insert("system_prompt".to_owned());
        state.focused_span_id = Some("sp-1".to_owned());
        let epoch = state.begin_copy("sp-1".to_owned());
        assert_eq!(epoch, 1);
        state.sync_stamp = Some((
            "sid-42".to_owned(),
            4,
            1,
            0,
            2,
            std::mem::discriminant(&flowy_agent::TurnStatus::Completed),
            9,
        ));

        state.reset();

        assert_eq!(state.sub_view, DiagnosticsSubView::Calls);
        assert!(state.session_id.is_none());
        assert_eq!(state.context_agent, ROUTER_AGENT_ID);
        assert!(state.expanded_turns.is_empty());
        assert!(state.closing_turn.is_none());
        assert!(state.expanded_spans.is_empty());
        assert!(state.closing_span.is_none());
        assert!(state.expanded_ctx_cats.is_empty());
        assert!(state.focused_span_id.is_none());
        assert!(state.copied_key.is_none());
        assert_eq!(state.copy_epoch, 0);
        assert!(state.sync_stamp.is_none());
    }

    #[test]
    fn on_tab_closed_clears_session_and_focus_only() {
        let mut state = DiagnosticsDrawerState {
            sub_view: DiagnosticsSubView::Context,
            session_id: Some("sid-1".to_owned()),
            focused_span_id: Some("sp-1".to_owned()),
            ..DiagnosticsDrawerState::default()
        };
        state.expanded_turns.insert(0);

        state.on_tab_closed();

        assert!(state.session_id.is_none());
        assert!(state.focused_span_id.is_none());
        assert_eq!(state.sub_view, DiagnosticsSubView::Context);
        assert!(state.expanded_turns.contains(&0));
    }

    #[test]
    fn apply_focus_handles_all_five_variants_and_none_default_latest() {
        let spans = vec![
            sample_span(
                "sp-t0",
                0,
                InvocationKind::LlmCall,
                InvocationStatus::Ok,
                None,
                None,
            ),
            sample_span(
                "sp-tool",
                1,
                InvocationKind::ToolCall,
                InvocationStatus::Ok,
                Some("call-7"),
                None,
            ),
            sample_span(
                "sp-verify",
                1,
                InvocationKind::Verification,
                InvocationStatus::Warn,
                None,
                Some("rep-9"),
            ),
            sample_span(
                "sp-err-kind",
                2,
                InvocationKind::Error,
                InvocationStatus::Error,
                None,
                None,
            ),
        ];

        // When cached spans are unavailable, focus clears stale highlight and
        // does not mutate expanded_turns.
        let mut state = DiagnosticsDrawerState {
            focused_span_id: Some("stale".to_owned()),
            ..DiagnosticsDrawerState::default()
        };
        state.apply_focus(None, Some(InspectFocus::Turn(1)));
        assert!(state.focused_span_id.is_none());
        assert!(state.expanded_turns.is_empty());

        // `None` focus expands latest turn only when expanded_turns is empty.
        state.apply_focus(Some(&spans), None);
        assert!(state.focused_span_id.is_none());
        assert!(state.expanded_turns.contains(&2));
        assert_eq!(state.expanded_turns.len(), 1);

        // With `usize::MAX` sentinel present, `None` focus must not re-expand latest.
        let mut collapsed_latest = DiagnosticsDrawerState::default();
        assert!(collapsed_latest.toggle_turn_state(2, true));
        collapsed_latest.apply_focus(Some(&spans), None);
        assert!(!collapsed_latest.expanded_turns.contains(&2));
        assert!(collapsed_latest.expanded_turns.contains(&usize::MAX));

        // Variant 1: SpanId
        state.apply_focus(
            Some(&spans),
            Some(InspectFocus::SpanId("sp-t0".to_owned())),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-t0"));
        assert!(state.expanded_turns.contains(&0));
        assert!(state.expanded_spans.contains("sp-t0"));

        // Variant 2: ToolCallId (exact match)
        state.apply_focus(
            Some(&spans),
            Some(InspectFocus::ToolCallId("call-7".to_owned())),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-tool"));
        assert!(state.expanded_turns.contains(&1));
        assert!(state.expanded_spans.contains("sp-tool"));

        // Variant 3: VerificationReport (exact match + missing clears focus)
        state.apply_focus(
            Some(&spans),
            Some(InspectFocus::VerificationReport("rep-9".to_owned())),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-verify"));
        assert!(state.expanded_spans.contains("sp-verify"));

        state.apply_focus(
            Some(&spans),
            Some(InspectFocus::VerificationReport("missing".to_owned())),
        );
        assert!(state.focused_span_id.is_none());

        // Variant 4: TurnError (prefers latest InvocationKind::Error)
        state.apply_focus(Some(&spans), Some(InspectFocus::TurnError));
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-err-kind"));
        assert!(state.expanded_spans.contains("sp-err-kind"));

        // Variant 5: Turn (expands turn even when no spans exist for it)
        state.apply_focus(Some(&spans), Some(InspectFocus::Turn(1)));
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-tool"));
        state.apply_focus(Some(&spans), Some(InspectFocus::Turn(99)));
        assert!(state.expanded_turns.contains(&99));
        assert!(state.focused_span_id.is_none());
    }

    #[test]
    fn apply_focus_error_fallbacks_pick_latest_error_status_or_clear() {
        let spans_with_failed_tools = vec![
            sample_span(
                "sp-err-1",
                0,
                InvocationKind::ToolCall,
                InvocationStatus::Error,
                Some("call-1"),
                None,
            ),
            sample_span(
                "sp-err-2",
                1,
                InvocationKind::ToolCall,
                InvocationStatus::Error,
                Some("call-2"),
                None,
            ),
        ];

        let mut state = DiagnosticsDrawerState::default();
        // Missing ToolCallId falls back to latest Error-status span.
        state.apply_focus(
            Some(&spans_with_failed_tools),
            Some(InspectFocus::ToolCallId("unknown-call".to_owned())),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-err-2"));
        assert!(state.expanded_turns.contains(&1));
        assert!(state.expanded_spans.contains("sp-err-2"));

        // TurnError with no InvocationKind::Error falls back to latest Error-status span.
        state.focused_span_id = None;
        state.apply_focus(
            Some(&spans_with_failed_tools),
            Some(InspectFocus::TurnError),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-err-2"));

        // When no Error spans exist, TurnError clears stale focus.
        let ok_spans = vec![sample_span(
            "sp-ok",
            0,
            InvocationKind::LlmCall,
            InvocationStatus::Ok,
            None,
            None,
        )];
        state.apply_focus(Some(&ok_spans), Some(InspectFocus::TurnError));
        assert!(state.focused_span_id.is_none());
    }

    #[test]
    fn toggle_turn_state_preserves_usize_max_sentinel_and_closing_guard() {
        let mut state = DiagnosticsDrawerState::default();

        // Collapsing latest turn from empty set inserts usize::MAX sentinel so
        // empty-default expansion stays suppressed.
        assert!(state.toggle_turn_state(3, true));
        assert!(state.expanded_turns.contains(&usize::MAX));
        assert!(!state.expanded_turns.contains(&3));
        assert_eq!(state.closing_turn, Some(3));

        // Stale close timer does not clear active closing turn.
        assert!(!state.clear_closing_turn_if(2));
        assert_eq!(state.closing_turn, Some(3));

        // Expanding another turn clears usize::MAX sentinel while preserving turn 3 guard.
        assert!(!state.toggle_turn_state(1, false));
        assert!(!state.expanded_turns.contains(&usize::MAX));
        assert!(state.expanded_turns.contains(&1));
        assert_eq!(state.closing_turn, Some(3));

        // Immediately re-expanding the closing turn cancels its closing guard.
        assert!(!state.toggle_turn_state(3, false));
        assert!(state.expanded_turns.contains(&3));
        assert!(state.closing_turn.is_none());

        // Collapsing again and firing matching timer clears the guard.
        assert!(state.toggle_turn_state(3, true));
        assert!(state.clear_closing_turn_if(3));
        assert!(state.closing_turn.is_none());
    }

    #[test]
    fn toggle_span_state_and_copy_epoch_reject_stale_callbacks() {
        let mut state = DiagnosticsDrawerState::default();
        assert!(state.toggle_span_state("sp-1".to_owned()).is_none());
        assert!(state.expanded_spans.contains("sp-1"));

        assert_eq!(
            state.toggle_span_state("sp-1".to_owned()).as_deref(),
            Some("sp-1")
        );
        assert!(!state.expanded_spans.contains("sp-1"));
        assert_eq!(state.closing_span.as_deref(), Some("sp-1"));

        assert!(!state.clear_closing_span_if("sp-other"));
        assert!(state.toggle_span_state("sp-1".to_owned()).is_none());
        assert!(state.closing_span.is_none());

        assert_eq!(
            state.toggle_span_state("sp-1".to_owned()).as_deref(),
            Some("sp-1")
        );
        assert!(state.clear_closing_span_if("sp-1"));
        assert!(state.closing_span.is_none());

        let first_epoch = state.begin_copy("sp-1".to_owned());
        let second_epoch = state.begin_copy("sp-1".to_owned());
        assert_ne!(first_epoch, second_epoch);
        assert!(!state.clear_copy_if("sp-1", first_epoch));
        assert!(!state.clear_copy_if("sp-2", second_epoch));
        assert_eq!(state.copied_key, Some(("sp-1".to_owned(), second_epoch)));
        assert!(state.clear_copy_if("sp-1", second_epoch));
        assert!(state.copied_key.is_none());
    }
}
