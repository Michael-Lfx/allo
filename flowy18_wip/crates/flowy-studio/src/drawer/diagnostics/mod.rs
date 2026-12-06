//! Calm, borderless single-slot Diagnostics tab (`调用详情` / `上下文`) and
//! shared read-only timeline core reused by window-root `BoardModal::AgentTrace`.
//!
//! Visual invariants:
//! - Strictly 1 top header bar (`SegmentedControl` + Copy menu + Modal popout).
//! - Quiet inline text filter (`全部 N` / `仅异常 M`) — no second boxed control.
//! - Borderless turn headers and span rows with hover-floating single-row copy.
//! - Zero "AI Fix" (`request_fix_in_chat`) and zero quote buttons anywhere here.
//! - Persisted `DrawerCollapsibleReveal` shells with `O(1)` lazy unmounted
//!   collapsed turns and spans (preserving smooth `0 -> 1` expand glide).

mod calls_pane;
mod context_pane;
mod context_summary;
mod telemetry_detail;

use flowy_ui as theme;
use gpui::{AnyElement, Context, Window, div, prelude::*, px};

use crate::panel::{ActivePopover, StudioPanel};
use crate::ports::{DiagnosticsSubView, InvocationSpan};

impl StudioPanel {
    /// Whether turn `turn_ix` inside the Diagnostics timeline should build its
    /// span rows (true only while expanded or actively playing collapse glide).
    #[must_use]
    pub(in crate::drawer) fn should_mount_diag_turn_body(
        &self,
        turn_ix: usize,
        expanded: bool,
        policy: theme::MotionPolicy,
    ) -> bool {
        expanded
            || (crate::motion::travel_scale(policy) > 0.0
                && self.diagnostics_drawer.closing_turn == Some(turn_ix))
    }

    /// Whether span `span_id` inside the Diagnostics timeline should build its
    /// detail payload box (true only while expanded or actively closing).
    #[must_use]
    pub(in crate::drawer) fn should_mount_diag_span_detail(
        &self,
        span_id: &str,
        expanded: bool,
        policy: theme::MotionPolicy,
    ) -> bool {
        expanded
            || (crate::motion::travel_scale(policy) > 0.0
                && self.diagnostics_drawer.closing_span.as_deref()
                    == Some(span_id))
    }

    /// Single-slot Diagnostics tab view inside the right-hand drawer.
    pub(in crate::drawer) fn diagnostics_tab_view(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let session_id = self
            .active_diagnostics_session_id()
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
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.set_diagnostics_sub_view(target, cx);
                    })),
            );
        }

        let copy_label = self.t("drawer.copy");
        let copy_btn = theme::Button::new("drawer-diag-copy-btn", copy_label)
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .icon(theme::icons::copy().size(px(12.)))
            .render(
                &self.theme,
                cx.listener(|panel, _, _, cx| {
                    panel.toggle_popover(ActivePopover::DrawerDiagCopy);
                    cx.notify();
                }),
            );
        let copy_anchor = theme::anchor_trigger(
            div()
                .id("drawer-diag-copy-wrap")
                .flex_none()
                .child(copy_btn),
            "drawer-diag-copy-trigger",
            &self.ui,
        );

        let popout_label = self.t("diag.popout_modal");
        let popout_btn = theme::IconButton::new(
            "drawer-diag-popout",
            popout_label.clone(),
            theme::icons::maximize().size(px(13.)),
        )
        .variant(theme::ControlVariant::Ghost)
        .size(theme::ControlSize::Small)
        .render_interactive(
            &self.theme,
            cx.listener(|panel, _, _, cx| {
                panel.popout_diagnostics_modal(cx);
            }),
        );
        let popout_trigger = theme::tooltip_trigger(
            "drawer-diag-popout-tip",
            popout_btn,
            popout_label,
            &self.ui,
            window,
            cx,
            rtl,
        );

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

        let studio = cx.entity();
        let body = match sub_view {
            DiagnosticsSubView::Calls => {
                let spans: &[InvocationSpan] = self
                    .cached_diagnostics
                    .as_ref()
                    .filter(|(sid, _)| sid == &session_id)
                    .map_or(&[], |(_, rows)| rows.as_slice());
                self.render_diagnostics_calls_pane(
                    &session_id,
                    spans,
                    false,
                    &studio,
                    cx,
                )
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
    pub(crate) fn drawer_diag_copy_menu(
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
                .hover(|style| style.bg(self.theme.soft()))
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
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.close_all_popovers();
                panel.copy_diagnostics_filtered_jsonl(cx);
            }));

        let summary_row = menu_row("drawer-diag-copy-summary", summary_label)
            .debug_selector(|| "drawer-diag-copy-summary".to_owned())
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.close_all_popovers();
                panel.copy_diagnostics_summary_bundle(cx);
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
