//! Diagnostics drawer tab state machine, focus resolution, and copy actions
//! hosted on [`WorkbenchDrawer`].

use std::collections::HashSet;

use gpui::{Context, Task};

use super::{DrawerEvent, WorkbenchDrawer};
use crate::drawer::DrawerTabId;
use crate::ports::{
    DiagnosticsSubView, InspectFocus, InvocationKind, InvocationSpan,
    InvocationStatus,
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
    pub sub_view: DiagnosticsSubView,
    pub session_id: Option<String>,
    pub context_agent: String,
    pub expanded_turns: HashSet<usize>,
    pub closing_turn: Option<usize>,
    closing_turn_task: Option<Task<()>>,
    pub expanded_spans: HashSet<String>,
    pub closing_span: Option<String>,
    closing_span_task: Option<Task<()>>,
    pub expanded_ctx_cats: HashSet<String>,
    pub focused_span_id: Option<String>,
    pub(in crate::drawer) pending_turn: Option<usize>,
    pub(in crate::drawer) calls_scroll: gpui::ScrollHandle,
    pub copied_key: Option<(String, u64)>,
    copy_epoch: u64,
    copy_task: Option<Task<()>>,
    /// Structural fingerprint of the last `sync_drawer_files` diagnostics
    /// refresh so streaming text deltas stay 0-mutex / 120fps.
    pub sync_stamp: Option<DiagnosticsSyncStamp>,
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
            pending_turn: None,
            calls_scroll: gpui::ScrollHandle::new(),
            copied_key: None,
            copy_epoch: 0,
            copy_task: None,
            sync_stamp: None,
        }
    }
}

impl DiagnosticsDrawerState {
    /// Resets all diagnostics drawer state fields back to defaults on
    /// drawer close or session switch.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Clears session-pinned focus when the Diagnostics tab is closed.
    pub fn on_tab_closed(&mut self) {
        self.session_id = None;
        self.pending_turn = None;
        self.focused_span_id = None;
    }

    pub fn apply_focus(
        &mut self,
        spans: Option<&[InvocationSpan]>,
        focus: Option<InspectFocus>,
    ) {
        self.pending_turn = None;
        if let Some(InspectFocus::Turn(turn)) = &focus {
            if spans.is_some() {
                self.toggle_turn_state(*turn, false);
            }
            self.pending_turn = Some(*turn);
        }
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
            if self.pending_turn == Some(turn_ix) {
                self.pending_turn = None;
            }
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

impl WorkbenchDrawer {
    pub fn apply_diagnostics_focus(&mut self, focus: Option<InspectFocus>) {
        let spans = self
            .host
            .cached_diagnostics
            .as_ref()
            .map(|(_, rows)| rows.as_slice());
        self.diagnostics_drawer.apply_focus(spans, focus);
    }

    fn set_diagnostics_sub_view_local(
        &mut self,
        sub_view: DiagnosticsSubView,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.diagnostics_drawer.sub_view == sub_view {
            return false;
        }
        self.diagnostics_drawer.sub_view = sub_view;
        cx.notify();
        true
    }

    pub fn set_diagnostics_sub_view(
        &mut self,
        sub_view: DiagnosticsSubView,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.set_diagnostics_sub_view_local(sub_view, cx) {
            return;
        }
        if sub_view == DiagnosticsSubView::Context {
            cx.emit(DrawerEvent::RefreshActiveContextReports);
        } else {
            cx.emit(DrawerEvent::RefreshDiagnosticsCache);
        }
        cx.emit(DrawerEvent::DiagnosticsStateChanged);
    }

    pub fn popout_diagnostics_modal(&self, cx: &mut Context<'_, Self>) {
        let Some(sid) = self
            .drawer_diagnostics_session_id()
            .or_else(|| self.agent.active_session_id())
        else {
            return;
        };
        match self.diagnostics_drawer.sub_view {
            DiagnosticsSubView::Calls => {
                cx.emit(DrawerEvent::PopoutTraceModal(sid));
            }
            DiagnosticsSubView::Context => {
                let agent_id = self.diagnostics_drawer.context_agent.clone();
                let focus_category = self.primary_context_focus_category();
                cx.emit(DrawerEvent::PopoutContextModal {
                    session_id: sid,
                    agent_id,
                    focus_category,
                });
            }
        }
    }

    #[must_use]
    pub fn drawer_diagnostics_session_id(&self) -> Option<String> {
        if matches!(
            self.host.surface,
            crate::panel::StudioSurface::Home
                | crate::panel::StudioSurface::Chat
        ) && self.drawer_open
            && self.drawer_deck.active() == &DrawerTabId::Diagnostics
        {
            return self
                .diagnostics_drawer
                .session_id
                .clone()
                .or_else(|| self.agent.active_session_id());
        }
        None
    }

    pub fn toggle_diagnostics_turn(
        &mut self,
        turn_ix: usize,
        was_expanded: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .diagnostics_drawer
            .toggle_turn_state(turn_ix, was_expanded)
        {
            let generation = self.generation;
            self.diagnostics_drawer.closing_turn_task =
                Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(crate::motion::SLOW * 2)
                        .await;
                    let _ = weak.update(cx, |drawer, cx| {
                        if drawer.generation == generation
                            && drawer
                                .diagnostics_drawer
                                .clear_closing_turn_if(turn_ix)
                        {
                            cx.emit(DrawerEvent::DiagnosticsStateChanged);
                            cx.notify();
                        }
                    });
                }));
        }
        cx.emit(DrawerEvent::DiagnosticsStateChanged);
        cx.notify();
    }

    pub fn toggle_diagnostics_span(
        &mut self,
        span_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(closing_id) =
            self.diagnostics_drawer.toggle_span_state(span_id)
        {
            let generation = self.generation;
            self.diagnostics_drawer.closing_span_task =
                Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(crate::motion::SLOW * 2)
                        .await;
                    let _ = weak.update(cx, |drawer, cx| {
                        if drawer.generation == generation
                            && drawer
                                .diagnostics_drawer
                                .clear_closing_span_if(&closing_id)
                        {
                            cx.emit(DrawerEvent::DiagnosticsStateChanged);
                            cx.notify();
                        }
                    });
                }));
        }
        cx.emit(DrawerEvent::DiagnosticsStateChanged);
        cx.notify();
    }

    /// Formats and copies a single diagnostic span lazily on click so
    /// `Render::render` never allocates per-row copy payloads.
    pub fn copy_diagnostics_span(
        &mut self,
        span_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(payload) =
            self.host
                .cached_diagnostics
                .as_ref()
                .and_then(|(_, spans)| {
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

    pub fn copy_diagnostics_text(
        &mut self,
        key: String,
        payload: String,
        cx: &mut Context<'_, Self>,
    ) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(payload));
        let epoch = self.diagnostics_drawer.begin_copy(key.clone());
        let generation = self.generation;
        self.diagnostics_drawer.copy_task =
            Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                    .await;
                let _ = weak.update(cx, |drawer, cx| {
                    if drawer.generation == generation
                        && drawer.diagnostics_drawer.clear_copy_if(&key, epoch)
                    {
                        cx.emit(DrawerEvent::DiagnosticsStateChanged);
                        cx.notify();
                    }
                });
            }));
        cx.emit(DrawerEvent::DiagnosticsStateChanged);
        cx.notify();
    }

    fn copy_diagnostics_filtered_jsonl_local(&self, cx: &Context<'_, Self>) {
        let jsonl = self.host.cached_diagnostics.as_ref().map_or_else(
            String::new,
            |(_, spans)| {
                crate::ports::format_diagnostics_jsonl(
                    spans,
                    self.host.trace_filter,
                )
            },
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(jsonl));
    }

    pub fn copy_diagnostics_filtered_jsonl(&self, cx: &mut Context<'_, Self>) {
        self.copy_diagnostics_filtered_jsonl_local(cx);
        cx.emit(DrawerEvent::Notice(Some("trace.copied")));
    }

    fn copy_diagnostics_summary_bundle_local(&self, cx: &Context<'_, Self>) {
        let sid = self
            .drawer_diagnostics_session_id()
            .or_else(|| self.agent.active_session_id())
            .unwrap_or_default();
        let ctx_line = self.active_context_clipboard_summary(&sid);
        let spans = self
            .host
            .cached_diagnostics
            .as_ref()
            .map_or(&[][..], |(_, rows)| rows.as_slice());
        let summary = crate::ports::format_diagnostic_summary(
            &sid,
            ctx_line.as_deref(),
            spans,
            self.host.trace_filter,
        );
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(summary));
    }

    pub fn copy_diagnostics_summary_bundle(&self, cx: &mut Context<'_, Self>) {
        self.copy_diagnostics_summary_bundle_local(cx);
        cx.emit(DrawerEvent::Notice(Some("trace.copied")));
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

    #[gpui::test]
    fn turn_anchor_scrolls_to_requested_header_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = crate::test_support::temp_test_path("turn-anchor");
        let (panel, vcx) = cx.add_window_view(|window, cx| {
            let ui = flowy_ui::UiContext::new(
                flowy_ui::ThemeOptions::default(),
                false,
                cx,
            );
            crate::panel::StudioPanel::new(
                crate::test_support::test_studio_config(root.clone()),
                ui,
                window,
                cx,
            )
        });
        let sid = panel.update(vcx, |panel, cx| {
            let sid = panel.agent.create_session().expect("create session");
            panel.open_session(&sid, cx);
            panel.handle_inspect(
                crate::ports::InspectRequest::Diagnostics {
                    session_id: Some(sid.clone()),
                    sub_view: DiagnosticsSubView::Calls,
                    filter: Some(crate::ports::TraceFilter::All),
                    focus: Some(InspectFocus::Turn(60)),
                },
                cx,
            );
            sid
        });
        crate::test_support::draw_settled(vcx);
        let drawer = panel.update(vcx, |panel, cx| {
            let rows = (0..80)
                .map(|ix| {
                    sample_span(
                        &format!("span-{ix}"),
                        ix,
                        InvocationKind::LlmCall,
                        InvocationStatus::Ok,
                        None,
                        None,
                    )
                })
                .collect();
            panel.diagnostics_cache.cached_diagnostics =
                Some((sid, std::sync::Arc::new(rows)));
            panel.sync_drawer_host_quiet(cx);
            panel.drawer.update(cx, |_, cx| cx.notify());
            panel.drawer.clone()
        });
        crate::test_support::draw_settled(vcx);
        let scroll = drawer.update(vcx, |drawer, cx| {
            let state = &drawer.diagnostics_drawer;
            assert!(state.expanded_turns.contains(&60));
            assert!(state.pending_turn.is_none());
            let scroll = state.calls_scroll.clone();
            assert!(scroll.offset().y < -scroll.bounds().size.height);
            drawer.apply_diagnostics_focus(Some(InspectFocus::Turn(1)));
            cx.notify();
            scroll
        });
        crate::test_support::draw_settled(vcx);
        assert!(scroll.offset().y > -scroll.bounds().size.height);
        scroll.set_offset(gpui::Point::default());
        drawer.update(vcx, |_, cx| cx.notify());
        crate::test_support::draw_settled(vcx);
        assert_eq!(scroll.offset().y, gpui::px(0.));
        drop(panel);
        let _ = std::fs::remove_dir_all(root);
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

        let mut state = DiagnosticsDrawerState {
            focused_span_id: Some("stale".to_owned()),
            ..DiagnosticsDrawerState::default()
        };
        state.apply_focus(None, Some(InspectFocus::Turn(1)));
        assert!(state.focused_span_id.is_none());
        assert!(state.expanded_turns.is_empty());

        state.apply_focus(Some(&spans), None);
        assert!(state.focused_span_id.is_none());
        assert!(state.expanded_turns.contains(&2));
        assert_eq!(state.expanded_turns.len(), 1);

        let mut collapsed_latest = DiagnosticsDrawerState::default();
        assert!(collapsed_latest.toggle_turn_state(2, true));
        collapsed_latest.apply_focus(Some(&spans), None);
        assert!(!collapsed_latest.expanded_turns.contains(&2));
        assert!(collapsed_latest.expanded_turns.contains(&usize::MAX));

        state.apply_focus(
            Some(&spans),
            Some(InspectFocus::SpanId("sp-t0".to_owned())),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-t0"));
        assert!(state.expanded_turns.contains(&0));
        assert!(state.expanded_spans.contains("sp-t0"));

        state.apply_focus(
            Some(&spans),
            Some(InspectFocus::ToolCallId("call-7".to_owned())),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-tool"));
        assert!(state.expanded_turns.contains(&1));
        assert!(state.expanded_spans.contains("sp-tool"));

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

        state.apply_focus(Some(&spans), Some(InspectFocus::TurnError));
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-err-kind"));
        assert!(state.expanded_spans.contains("sp-err-kind"));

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
        state.apply_focus(
            Some(&spans_with_failed_tools),
            Some(InspectFocus::ToolCallId("unknown-call".to_owned())),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-err-2"));
        assert!(state.expanded_turns.contains(&1));
        assert!(state.expanded_spans.contains("sp-err-2"));

        state.focused_span_id = None;
        state.apply_focus(
            Some(&spans_with_failed_tools),
            Some(InspectFocus::TurnError),
        );
        assert_eq!(state.focused_span_id.as_deref(), Some("sp-err-2"));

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

        assert!(state.toggle_turn_state(3, true));
        assert!(state.expanded_turns.contains(&usize::MAX));
        assert!(!state.expanded_turns.contains(&3));
        assert_eq!(state.closing_turn, Some(3));

        assert!(!state.clear_closing_turn_if(2));
        assert_eq!(state.closing_turn, Some(3));

        assert!(!state.toggle_turn_state(1, false));
        assert!(!state.expanded_turns.contains(&usize::MAX));
        assert!(state.expanded_turns.contains(&1));
        assert_eq!(state.closing_turn, Some(3));

        assert!(!state.toggle_turn_state(3, false));
        assert!(state.expanded_turns.contains(&3));
        assert!(state.closing_turn.is_none());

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
