//! Calm, borderless single-slot Diagnostics tab (`调用详情` / `上下文`) hosted
//! on [`WorkbenchDrawer`] and sharing the read-only timeline core reused by
//! window-root `BoardModal::AgentTrace`.
//!
//! Visual invariants:
//! - Strictly 1 top header bar (`SegmentedControl` + Copy menu + Modal popout).
//! - Quiet inline text filter (`全部 N` / `仅异常 M`) — no second boxed control.
//! - Borderless turn headers and span rows with hover-floating single-row copy.
//! - Zero "AI Fix" (`request_fix_in_chat`) and zero quote buttons anywhere here.
//! - Persisted `DrawerCollapsibleReveal` shells with `O(1)` lazy unmounted
//!   collapsed turns and spans (preserving smooth `0 -> 1` expand glide).

mod context_pane;
mod context_summary;

use std::sync::Arc;

use flowy_board::{
    CallsTimelineAction, CallsTimelineActionHandler, CallsTimelineProps,
    render_calls_timeline,
};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, Context, Window, div, prelude::*, px};

use crate::drawer::workbench::WorkbenchDrawer;
use crate::panel::ActivePopover;
use crate::ports::{DiagnosticsSubView, InvocationSpan};

impl WorkbenchDrawer {
    /// Single-slot Diagnostics tab view inside the right-hand drawer.
    pub fn diagnostics_tab_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let session_id = self
            .drawer_diagnostics_session_id()
            .or_else(|| self.diagnostics_drawer.session_id.clone())
            .or_else(|| self.agent.active_session_id())
            .unwrap_or_default();
        let sub_view = self.diagnostics_drawer.sub_view;
        let rtl = self.i18n.locale().is_rtl();

        let mut seg = theme::SegmentedControl::new(
            "drawer-diag-subview-seg",
            &self.theme,
        );
        for (opt_id, target, label_key) in [
            (
                "drawer-diag-sub-calls",
                DiagnosticsSubView::Calls,
                "diag.sub_calls",
            ),
            (
                "drawer-diag-sub-context",
                DiagnosticsSubView::Context,
                "diag.sub_context",
            ),
        ] {
            seg = seg.option(
                theme::SegmentedOption::new(opt_id, self.t(label_key))
                    .selected(sub_view == target)
                    .on_click(cx.listener(move |drawer, _, _, cx| {
                        drawer.set_diagnostics_sub_view(target, cx);
                    })),
            );
        }

        let copy_label = self.t("drawer.copy");
        let copy_btn = theme::Button::new("drawer-diag-copy-btn", copy_label)
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .icon(theme::icons::copy().size(px(12.)))
            .on_click(cx.listener(|_drawer, _, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::TogglePopover(
                    ActivePopover::DrawerDiagCopy,
                ));
                cx.notify();
            }));
        let copy_anchor = theme::anchor_trigger(
            div()
                .id("drawer-diag-copy-wrap")
                .flex_none()
                .child(copy_btn),
            "drawer-diag-copy-trigger",
            &self.ui,
        );

        let popout_label = self.t("diag.popout_modal");
        let popout_trigger = theme::IconButton::new(
            "drawer-diag-popout",
            popout_label.clone(),
            theme::icons::maximize().size(px(13.)),
        )
        .variant(theme::ControlVariant::Ghost)
        .size(theme::ControlSize::Small)
        .on_click(cx.listener(|drawer, _, _, cx| {
            drawer.popout_diagnostics_modal(cx);
        }))
        .tooltip("drawer-diag-popout-tip", popout_label, &self.ui, rtl);

        let top_bar = div()
            .id("drawer-diag-header")
            .debug_selector(|| "drawer-diag-header".to_owned())
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(self.theme.space(8.))
            .child(seg)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(2.))
                    .child(copy_anchor)
                    .child(popout_trigger),
            );

        let weak_drawer = cx.entity().downgrade();
        let body = match sub_view {
            DiagnosticsSubView::Calls => {
                let spans: &[InvocationSpan] = self
                    .host
                    .cached_diagnostics
                    .as_ref()
                    .filter(|(sid, _)| sid == &session_id)
                    .map_or(&[], |(_, rows)| rows.as_slice());
                let on_action: CallsTimelineActionHandler =
                    Arc::new(move |action, cx| {
                        let _ =
                            weak_drawer.update(cx, |drawer, cx| match action {
                                CallsTimelineAction::SetFilter(target) => {
                                    drawer.set_trace_filter(target, cx);
                                }
                                CallsTimelineAction::ToggleTurn {
                                    turn_ix,
                                    currently_expanded,
                                } => {
                                    drawer.toggle_diagnostics_turn(
                                        turn_ix,
                                        currently_expanded,
                                        cx,
                                    );
                                }
                                CallsTimelineAction::ToggleSpan(span_id) => {
                                    drawer.toggle_diagnostics_span(span_id, cx);
                                }
                                CallsTimelineAction::CopySpan(span_id) => {
                                    drawer.copy_diagnostics_span(span_id, cx);
                                }
                            });
                    });
                // Only consume the request once the requested header can be laid out.
                let turn_anchor = self
                    .diagnostics_drawer
                    .pending_turn
                    .filter(|turn| {
                        spans.iter().any(|s| {
                            s.turn_index == *turn
                                && s.matches_filter(self.host.trace_filter)
                        })
                    })
                    .map(|turn| {
                        self.diagnostics_drawer.pending_turn = None;
                        self.diagnostics_drawer.expanded_turns.insert(turn);
                        let anchor = gpui::ScrollAnchor::for_handle(
                            self.diagnostics_drawer.calls_scroll.clone(),
                        );
                        anchor.scroll_to(window, cx);
                        let drawer = cx.entity().downgrade();
                        window.on_next_frame(move |_, cx| {
                            let _ = drawer.update(cx, |_, cx| cx.notify());
                        });
                        (turn, anchor)
                    });
                let props = CallsTimelineProps {
                    turn_anchor,
                    theme: self.theme,
                    i18n: &self.i18n,
                    session_id: &session_id,
                    spans,
                    in_modal: false,
                    trace_filter: self.host.trace_filter,
                    expanded_turns: &self.diagnostics_drawer.expanded_turns,
                    closing_turn: self.diagnostics_drawer.closing_turn,
                    expanded_spans: &self.diagnostics_drawer.expanded_spans,
                    closing_span: self
                        .diagnostics_drawer
                        .closing_span
                        .as_deref(),
                    focused_span_id: self
                        .diagnostics_drawer
                        .focused_span_id
                        .as_deref(),
                    copied_span_id: self
                        .diagnostics_drawer
                        .copied_key
                        .as_ref()
                        .map(|(k, _)| k.as_str()),
                    on_action,
                };
                render_calls_timeline(&props, cx)
            }
            DiagnosticsSubView::Context => {
                self.render_diagnostics_context_pane(&session_id, cx)
            }
        };

        div()
            .id("drawer-diag-root")
            .debug_selector(|| "drawer-diag-root".to_owned())
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .child(top_bar)
            .child(body)
            .into_any_element()
    }

    /// Popover menu anchored to `"drawer-diag-copy-trigger"` offering
    /// filter-aware JSONL copy and redacted diagnostic summary copy.
    pub fn drawer_diag_copy_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let jsonl_label = self.t("diag.copy_filtered_jsonl");
        let summary_label = self.t("diag.copy_summary");

        let menu_row = |id: &'static str, label: String| {
            theme::interactive(id, label.clone(), &self.theme)
                .w_full()
                .px(self.theme.space(10.))
                .py(px(6.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.hover_bg()))
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .child(
                    theme::icons::copy()
                        .size(px(13.))
                        .flex_none()
                        .text_color(self.theme.muted()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .text_color(self.theme.ink())
                        .child(label),
                )
        };

        let jsonl_row = menu_row("drawer-diag-copy-jsonl", jsonl_label)
            .debug_selector(|| "drawer-diag-copy-jsonl".to_owned())
            .on_click(cx.listener(|drawer, _, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::CloseAllPopovers);
                drawer.copy_diagnostics_filtered_jsonl(cx);
            }));

        let summary_row = menu_row("drawer-diag-copy-summary", summary_label)
            .debug_selector(|| "drawer-diag-copy-summary".to_owned())
            .on_click(cx.listener(|drawer, _, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::CloseAllPopovers);
                drawer.copy_diagnostics_summary_bundle(cx);
            }));

        theme::menu(
            "drawer-diag-copy-content",
            self.t("drawer.copy"),
            &self.theme,
            &self.ui,
            cx,
        )
        .occlude()
        .w(px(220.))
        .p(self.theme.space(6.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(jsonl_row)
        .child(summary_row)
    }
}
