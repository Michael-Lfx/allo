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

use std::collections::BTreeMap;

use flowy_ui as theme;
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, SharedString, Window, div,
    prelude::*, px,
};

use crate::board::context_report::{
    AgentContextReport, ContextCategoryKind, cache_hit_pct,
    context_pressure_color, format_tokens_with_accuracy, format_window_k,
};
use crate::board::state::ROUTER_AGENT_ID;
use crate::drawer::shell::{DrawerCollapsibleReveal, effective_motion_policy};
use crate::panel::{ActivePopover, StudioPanel};
use crate::ports::{
    ContextAccuracy, DiagnosticsSubView, InvocationKind, InvocationSpan,
    InvocationStatus, InvocationTelemetry, TraceFilter,
};

const MAX_MODAL_TIMELINE_SPANS: usize = 200;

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
                && self.diagnostics_closing_turn == Some(turn_ix))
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
                && self.diagnostics_closing_span.as_deref() == Some(span_id))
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
        let sub_view = self.diagnostics_sub_view;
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

    /// Shared read-only calls timeline core rendered inside both the drawer
    /// Diagnostics tab (`in_modal = false`) and window-root
    /// `BoardModal::AgentTrace` (`in_modal = true`).
    pub(crate) fn render_diagnostics_calls_pane(
        &self,
        session_id: &str,
        spans: &[InvocationSpan],
        in_modal: bool,
        studio: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let all_count = spans.len();
        let warn_count = spans.iter().filter(|s| s.is_warn_or_error()).count();
        let filtered: Vec<&InvocationSpan> = spans
            .iter()
            .filter(|span| span.matches_filter(self.trace_filter))
            .collect();

        let mut root =
            div().w_full().flex().flex_col().gap(self.theme.space(8.));

        // Drawer mode uses quiet inline text filter tabs (no second boxed SegmentedControl).
        if !in_modal {
            let all_label = self
                .tf("diag.filter_all", &[("count", &all_count.to_string())]);
            let warn_label = self
                .tf("diag.filter_warn", &[("count", &warn_count.to_string())]);
            let make_filter_tab =
                |id: &'static str,
                 label: String,
                 target: TraceFilter,
                 danger: bool| {
                    let active = self.trace_filter == target;
                    let weak = studio.downgrade();
                    let fg = if active && danger {
                        self.theme.danger()
                    } else if active {
                        self.theme.ink()
                    } else {
                        self.theme.muted()
                    };
                    let underline = if active && danger {
                        self.theme.danger()
                    } else if active {
                        self.theme.ink()
                    } else {
                        self.theme.ink().opacity(0.0)
                    };
                    theme::interactive(id, label.clone(), &self.theme)
                        .debug_selector(move || id.to_owned())
                        .px(px(2.))
                        .pb(px(3.))
                        .border_b_2()
                        .border_color(underline)
                        .cursor_pointer()
                        .hover(|s| s.text_color(self.theme.ink()))
                        .text_xs()
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(fg)
                        .child(label)
                        .on_click(move |_, _, cx| {
                            let _ = weak.update(cx, |panel, cx| {
                                panel.trace_filter = target;
                                cx.notify();
                            });
                        })
                };

            root = root.child(
                div()
                    .w_full()
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .gap(self.theme.space(12.))
                    .child(make_filter_tab(
                        "drawer-diag-filter-all",
                        all_label,
                        TraceFilter::All,
                        false,
                    ))
                    .child(make_filter_tab(
                        "drawer-diag-filter-warn",
                        warn_label,
                        TraceFilter::WarnAndError,
                        warn_count > 0,
                    )),
            );
        }

        if filtered.is_empty() {
            let empty_key = match self.trace_filter {
                TraceFilter::WarnAndError => "diag.empty_warn",
                TraceFilter::All => "trace.empty",
            };
            root = root.child(
                div()
                    .debug_selector(move || {
                        if in_modal {
                            "board-agent-trace-empty".to_owned()
                        } else {
                            "drawer-diag-empty".to_owned()
                        }
                    })
                    .w_full()
                    .px(self.theme.space(12.))
                    .py(self.theme.space(20.))
                    .text_xs()
                    .text_color(self.theme.muted())
                    .text_center()
                    .whitespace_normal()
                    .child(crate::selectable::label(self.t(empty_key))),
            );
            return root.into_any_element();
        }

        // Group filtered spans by turn_index in chronological order, keeping
        // the latest tail capped cleanly in modal view.
        let total_filtered = filtered.len();
        let slice_start = if in_modal {
            total_filtered.saturating_sub(MAX_MODAL_TIMELINE_SPANS)
        } else {
            0
        };
        let mut by_turn: BTreeMap<usize, (String, Vec<&InvocationSpan>)> =
            BTreeMap::new();
        for span in &filtered[slice_start..] {
            let entry = by_turn
                .entry(span.turn_index)
                .or_insert_with(|| (span.turn_title.clone(), Vec::new()));
            if entry.0.is_empty() && !span.turn_title.is_empty() {
                entry.0.clone_from(&span.turn_title);
            }
            entry.1.push(*span);
        }

        let latest_turn = by_turn.keys().next_back().copied().unwrap_or(0);
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);

        for (turn_ix, (turn_title, turn_spans)) in by_turn {
            let expanded = self.diagnostics_expanded_turns.contains(&turn_ix)
                || (self.diagnostics_expanded_turns.is_empty()
                    && turn_ix == latest_turn);
            root = root.child(self.render_diag_turn_section(
                session_id,
                turn_ix,
                &turn_title,
                &turn_spans,
                expanded,
                in_modal,
                policy,
                studio,
            ));
        }

        if in_modal && total_filtered > MAX_MODAL_TIMELINE_SPANS {
            root = root.child(
                div()
                    .w_full()
                    .pt(px(4.))
                    .text_size(px(11.))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(self.tf(
                        "board.trace_capped_hint",
                        &[
                            ("shown", &MAX_MODAL_TIMELINE_SPANS.to_string()),
                            ("total", &total_filtered.to_string()),
                        ],
                    ))),
            );
        }

        root.into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared turn group renderer for drawer and modal timelines"
    )]
    fn render_diag_turn_section(
        &self,
        session_id: &str,
        turn_ix: usize,
        turn_title: &str,
        turn_spans: &[&InvocationSpan],
        expanded: bool,
        in_modal: bool,
        policy: theme::MotionPolicy,
        studio: &Entity<Self>,
    ) -> AnyElement {
        let turn_badge = self.tf(
            "drawer.step_turn_badge",
            &[("n", &(turn_ix + 1).to_string())],
        );
        let count_label = self.tf(
            "drawer.step_count",
            &[("count", &turn_spans.len().to_string())],
        );
        let has_error = turn_spans
            .iter()
            .any(|s| matches!(s.status, InvocationStatus::Error));
        let has_warn = !has_error
            && turn_spans
                .iter()
                .any(|s| matches!(s.status, InvocationStatus::Warn));
        let heading = if turn_title.trim().is_empty() {
            turn_badge
        } else {
            format!("{turn_badge} | {turn_title}")
        };
        let scope_prefix = if in_modal {
            "modal-diag"
        } else {
            "drawer-diag"
        };
        let weak = studio.downgrade();

        let header = theme::interactive(
            SharedString::from(format!("{scope_prefix}-turn-{turn_ix}")),
            SharedString::from(format!("{heading} | {count_label}")),
            &self.theme,
        )
        .w_full()
        .px(px(6.))
        .py(px(5.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|s| s.bg(self.theme.soft().opacity(0.55)))
        .flex()
        .items_center()
        .gap(px(6.))
        .child(div().flex_none().text_color(self.theme.muted()).child(
            crate::motion::rotating_chevron(
                SharedString::from(format!(
                    "{scope_prefix}-turn-chev-{turn_ix}"
                )),
                expanded,
                px(12.),
                policy,
            ),
        ))
        .when(has_error || has_warn, |row| {
            row.child(div().size(px(6.)).flex_none().rounded_full().bg(
                if has_error {
                    self.theme.danger()
                } else {
                    self.theme.status_attention()
                },
            ))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(self.theme.muted())
                .child(heading),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(self.theme.muted())
                .child(count_label),
        )
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |panel, cx| {
                panel.toggle_diagnostics_turn(turn_ix, expanded, cx);
            });
        });

        let reveal_content =
            if self.should_mount_diag_turn_body(turn_ix, expanded, policy) {
                let mut stack = div()
                    .w_full()
                    .ml(px(9.))
                    .pl(px(8.))
                    .py(px(2.))
                    .border_l_1()
                    .border_color(self.theme.hairline())
                    .flex()
                    .flex_col()
                    .gap(px(2.));
                for span in turn_spans {
                    stack = stack.child(self.render_diag_span_row(
                        span,
                        scope_prefix,
                        policy,
                        studio,
                    ));
                }
                stack.into_any_element()
            } else {
                div().into_any_element()
            };

        let estimated_h = ((turn_spans.len().max(1) as f32) * 38.0).min(260.0);
        let key_base = format!("{scope_prefix}-turn-{session_id}-{turn_ix}");
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(header)
            .child(DrawerCollapsibleReveal {
                state_key: SharedString::from(format!("{key_base}-h")).into(),
                reveal_id: SharedString::from(format!("{key_base}-body"))
                    .into(),
                expanded,
                estimated_height: estimated_h,
                policy,
                content: reveal_content,
            })
            .into_any_element()
    }

    fn render_diag_span_row(
        &self,
        span: &InvocationSpan,
        scope_prefix: &'static str,
        policy: theme::MotionPolicy,
        studio: &Entity<Self>,
    ) -> AnyElement {
        let span_id = span.span_id.clone();
        let expanded = self.diagnostics_expanded_spans.contains(&span_id);
        let focused =
            self.diagnostics_focused_span_id.as_deref() == Some(&span_id);
        let copied = self
            .diagnostics_copied_key
            .as_ref()
            .is_some_and(|(id, _)| id == &span_id);
        let has_detail = span.error_message.is_some()
            || span.input_payload.is_some()
            || span.output_payload.is_some()
            || span.telemetry.is_some();
        let display_name = if span.kind == InvocationKind::LlmCall
            && span.name == "llm_call"
        {
            self.t("diag.llm_call")
        } else {
            span.name.clone()
        };

        let (dot_color, name_color) = match span.status {
            InvocationStatus::Running => {
                (self.theme.status_active(), self.theme.ink())
            }
            InvocationStatus::Ok => {
                (self.theme.status_verified(), self.theme.ink())
            }
            InvocationStatus::Warn => {
                (self.theme.status_attention(), self.theme.status_attention())
            }
            InvocationStatus::Error => {
                (self.theme.danger(), self.theme.danger())
            }
        };

        let hover_group =
            SharedString::from(format!("{scope_prefix}-span-grp-{span_id}"));
        let toggle_id = span_id.clone();
        let weak_toggle = studio.downgrade();

        let copy_span_id = span_id.clone();
        let weak_copy = studio.downgrade();
        let copy_label = if copied {
            self.t("chat.copied")
        } else {
            self.t("drawer.copy")
        };

        let hover_copy = div()
            .absolute()
            .right(px(6.))
            .top(px(4.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.card())
            .opacity(if copied { 1.0 } else { 0.0 })
            .when(!copied, |el| {
                el.group_hover(hover_group.clone(), |style| style.opacity(1.0))
            })
            .child(
                theme::Button::new(
                    SharedString::from(format!(
                        "{scope_prefix}-span-copy-{span_id}"
                    )),
                    copy_label,
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .icon(if copied {
                    theme::icons::check().size(px(11.))
                } else {
                    theme::icons::copy().size(px(11.))
                })
                .render(&self.theme, move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = weak_copy.update(cx, |panel, cx| {
                        panel.copy_diagnostics_span(copy_span_id.clone(), cx);
                    });
                }),
            );

        let right_meta = span
            .telemetry
            .as_ref()
            .and_then(|t| t.duration_ms)
            .map(|ms| format!("{ms}ms"));

        let row_button = theme::interactive(
            SharedString::from(format!("{scope_prefix}-span-row-{span_id}")),
            SharedString::from(format!("{display_name} | {}", span.summary)),
            &self.theme,
        )
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .when(has_detail, |el| {
            el.cursor_pointer()
                .hover(|s| s.bg(self.theme.soft().opacity(0.55)))
        })
        .flex()
        .items_start()
        .gap(px(8.))
        .child(
            div()
                .mt(px(5.))
                .size(px(6.))
                .flex_none()
                .rounded_full()
                .bg(dot_color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(name_color)
                                .child(display_name),
                        )
                        .when_some(right_meta, |r, meta| {
                            r.child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(self.theme.muted())
                                    .child(meta),
                            )
                        }),
                )
                .when(!span.summary.is_empty(), |col| {
                    col.child(
                        div()
                            .w_full()
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .when(!expanded, |el| {
                                el.overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                            })
                            .when(expanded, Styled::whitespace_normal)
                            .child(span.summary.clone()),
                    )
                }),
        )
        .when(has_detail, |row| {
            row.child(
                div()
                    .flex_none()
                    .mt(px(2.))
                    .text_color(self.theme.muted())
                    .child(crate::motion::rotating_chevron(
                        SharedString::from(format!(
                            "{scope_prefix}-span-chev-{span_id}"
                        )),
                        expanded,
                        px(11.),
                        policy,
                    )),
            )
            .on_click(move |_, _, cx| {
                let _ = weak_toggle.update(cx, |panel, cx| {
                    panel.toggle_diagnostics_span(toggle_id.clone(), cx);
                });
            })
        });

        let mut container = div()
            .id(SharedString::from(format!(
                "{scope_prefix}-span-item-{span_id}"
            )))
            .debug_selector({
                let sel = format!("{scope_prefix}-span-{span_id}");
                move || sel
            })
            .w_full()
            .rounded(self.theme.radius_control())
            .when(focused, |el| el.bg(self.theme.status_active_bg()))
            .when(span.parent_span_id.is_some(), |el| el.pl(px(12.)))
            .flex()
            .flex_col()
            .child(
                div()
                    .relative()
                    .w_full()
                    .group(hover_group)
                    .child(row_button)
                    .child(hover_copy),
            );

        if has_detail {
            let reveal_content = if self
                .should_mount_diag_span_detail(&span_id, expanded, policy)
            {
                self.render_diag_span_detail_box(
                    span,
                    scope_prefix,
                    copied,
                    studio,
                )
            } else {
                div().into_any_element()
            };
            container = container.child(DrawerCollapsibleReveal {
                state_key: SharedString::from(format!(
                    "{scope_prefix}-span-h-{span_id}"
                ))
                .into(),
                reveal_id: SharedString::from(format!(
                    "{scope_prefix}-span-detail-{span_id}"
                ))
                .into(),
                expanded,
                estimated_height: 112.0,
                policy,
                content: reveal_content,
            });
        }

        container.into_any_element()
    }

    fn render_diag_telemetry_block(
        &self,
        tel: &InvocationTelemetry,
        span_id: &str,
        scope_prefix: &'static str,
    ) -> Option<AnyElement> {
        let mut rows: Vec<(&'static str, String, String, bool)> = Vec::new();

        let model_provider = match (
            tel.model_id.as_deref().filter(|s| !s.trim().is_empty()),
            tel.provider.as_deref().filter(|s| !s.trim().is_empty()),
        ) {
            (Some(model), Some(provider)) => {
                Some(format!("{model} ({provider})"))
            }
            (Some(model), None) => Some(model.to_owned()),
            (None, Some(provider)) => Some(provider.to_owned()),
            (None, None) => None,
        };
        if let Some(value) = model_provider {
            rows.push(("model", self.t("diag.tel_model"), value, false));
        }

        let latency = match (tel.duration_ms, tel.ttft_ms) {
            (Some(dur), Some(ttft)) => Some(format!("{dur}ms (TTFT {ttft}ms)")),
            (Some(dur), None) => Some(format!("{dur}ms")),
            (None, Some(ttft)) => Some(format!("TTFT {ttft}ms")),
            (None, None) => None,
        };
        if let Some(value) = latency {
            rows.push(("latency", self.t("diag.tel_latency"), value, false));
        }

        if tel.input_tokens.is_some() || tel.output_tokens.is_some() {
            let inp = format_tokens_with_accuracy(
                tel.input_tokens.unwrap_or(0),
                ContextAccuracy::ProviderReported,
            );
            let out = format_tokens_with_accuracy(
                tel.output_tokens.unwrap_or(0),
                ContextAccuracy::ProviderReported,
            );
            let mut token_str = format!("{inp} in / {out} out");
            if let Some(cached) = tel.cache_read_tokens.filter(|&n| n > 0) {
                let pct = cache_hit_pct(tel.input_tokens.unwrap_or(0), cached);
                let hit_str = self.tf(
                    "diag.ctx_cache_hit",
                    &[
                        ("pct", &pct.to_string()),
                        (
                            "tokens",
                            &format_tokens_with_accuracy(
                                cached,
                                ContextAccuracy::ProviderReported,
                            ),
                        ),
                    ],
                );
                token_str = format!("{token_str} | {hit_str}");
            }
            if let Some(written) = tel.cache_write_tokens.filter(|&n| n > 0) {
                token_str = format!(
                    "{token_str} (+{} cache write)",
                    format_tokens_with_accuracy(
                        written,
                        ContextAccuracy::ProviderReported
                    )
                );
            }
            rows.push(("tokens", self.t("diag.tel_tokens"), token_str, false));
        }

        if let Some(reason) =
            tel.stop_reason.as_deref().filter(|s| !s.trim().is_empty())
        {
            rows.push((
                "stop",
                self.t("diag.tel_stop_reason"),
                reason.to_owned(),
                false,
            ));
        }

        let status_parts: Vec<String> = [
            tel.http_status.map(|code| format!("HTTP {code}")),
            tel.error_code
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !status_parts.is_empty() {
            let is_err_status = tel.http_status.is_some_and(|c| c >= 400)
                || tel.error_code.is_some();
            rows.push((
                "status",
                self.t("diag.tel_status"),
                status_parts.join(" | "),
                is_err_status,
            ));
        }

        if let Some(req_id) =
            tel.request_id.as_deref().filter(|s| !s.trim().is_empty())
        {
            rows.push((
                "req",
                self.t("diag.tel_request_id"),
                req_id.to_owned(),
                false,
            ));
        }

        if rows.is_empty() {
            return None;
        }

        let mut block = div()
            .debug_selector({
                let sel = format!("{scope_prefix}-tel-box-{span_id}");
                move || sel
            })
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(4.));

        for (field_key, label, value, highlight_err) in rows {
            let value_color = if highlight_err {
                self.theme.danger()
            } else {
                self.theme.ink()
            };
            block = block.child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(8.))
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_none()
                            .text_color(self.theme.muted())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-tel-lbl-{field_key}-{span_id}"
                                )),
                                label,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_right()
                            .whitespace_normal()
                            .text_color(value_color)
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-tel-val-{field_key}-{span_id}"
                                )),
                                value,
                            )),
                    ),
            );
        }

        Some(block.into_any_element())
    }

    fn render_diag_span_detail_box(
        &self,
        span: &InvocationSpan,
        scope_prefix: &'static str,
        copied: bool,
        studio: &Entity<Self>,
    ) -> AnyElement {
        let is_error = matches!(span.status, InvocationStatus::Error);
        let rail_color = if is_error {
            self.theme.danger().opacity(0.5)
        } else {
            self.theme.control_border()
        };

        let mut detail = div()
            .ml(px(20.))
            .mr(px(8.))
            .mb(px(8.))
            .mt(px(2.))
            .pl(px(10.))
            .border_l_1()
            .border_color(rail_color)
            .flex()
            .flex_col()
            .gap(px(8.));

        if let Some(err) = span.error_message.as_deref()
            && !err.trim().is_empty()
        {
            detail = detail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.danger())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-err-lbl-{}",
                                    span.span_id
                                )),
                                self.t("diag.detail_error"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.danger_bg())
                            .text_size(px(11.))
                            .text_color(self.theme.danger())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-err-txt-{}",
                                    span.span_id
                                )),
                                err.to_owned(),
                            )),
                    ),
            );
        }

        if let Some(tel) = span.telemetry.as_ref()
            && let Some(tel_block) = self.render_diag_telemetry_block(
                tel,
                &span.span_id,
                scope_prefix,
            )
        {
            detail = detail.child(tel_block);
        }

        if let Some(input) = span.input_payload.as_deref()
            && !input.trim().is_empty()
        {
            detail = detail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-in-lbl-{}",
                                    span.span_id
                                )),
                                self.t("diag.detail_input"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.canvas())
                            .text_size(px(11.))
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-in-txt-{}",
                                    span.span_id
                                )),
                                input.to_owned(),
                            )),
                    ),
            );
        }

        if let Some(output) = span.output_payload.as_deref()
            && !output.trim().is_empty()
            && span.error_message.as_deref() != Some(output)
        {
            detail = detail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-out-lbl-{}",
                                    span.span_id
                                )),
                                self.t("diag.detail_output"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.canvas())
                            .text_size(px(11.))
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-out-txt-{}",
                                    span.span_id
                                )),
                                output.to_owned(),
                            )),
                    ),
            );
        }

        let copy_id = span.span_id.clone();
        let weak_copy = studio.downgrade();
        detail = detail.child(
            div().flex().items_center().gap(px(6.)).child(
                theme::Button::new(
                    SharedString::from(format!(
                        "{scope_prefix}-detail-copy-{}",
                        span.span_id
                    )),
                    if copied {
                        self.t("chat.copied")
                    } else {
                        self.t("diag.copy_row")
                    },
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .icon(if copied {
                    theme::icons::check().size(px(12.))
                } else {
                    theme::icons::copy().size(px(12.))
                })
                .render(&self.theme, move |_, _, cx| {
                    let _ = weak_copy.update(cx, |panel, cx| {
                        panel.copy_diagnostics_span(copy_id.clone(), cx);
                    });
                }),
            ),
        );

        detail.into_any_element()
    }

    /// Context breakdown sub-view sharing `board/context_report.rs` categories,
    /// agent switcher tabs, honest `估算` accuracy tag, and borderless groups.
    fn render_diagnostics_context_pane(
        &self,
        session_id: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let reports: &[AgentContextReport] = self
            .cached_active_context_reports
            .as_ref()
            .filter(|(sid, _)| sid == session_id || session_id.is_empty())
            .map_or(&[], |(_, list)| list.as_slice());

        let Some(report) = reports
            .iter()
            .find(|r| r.agent_id == self.diagnostics_context_agent)
            .or_else(|| reports.first())
        else {
            return div()
                .debug_selector(|| "drawer-diag-ctx-empty".to_owned())
                .w_full()
                .px(self.theme.space(12.))
                .py(self.theme.space(20.))
                .text_xs()
                .text_color(self.theme.muted())
                .text_center()
                .child(crate::selectable::label(self.t("diag.hub_ctx_empty")))
                .into_any_element();
        };

        let accuracy = report.accuracy;
        let accuracy_label = match accuracy {
            ContextAccuracy::Estimated => self.t("diag.ctx_estimated"),
            ContextAccuracy::ProviderReported => self.t("diag.ctx_reported"),
        };
        let accuracy_color = match accuracy {
            ContextAccuracy::Estimated => self.theme.status_attention(),
            ContextAccuracy::ProviderReported => self.theme.status_verified(),
        };

        let mut root = div()
            .debug_selector(|| "drawer-diag-ctx-body".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(12.));

        // Inline agent switcher + honest accuracy label.
        let mut agent_tabs = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(self.theme.space(10.));
        for candidate in reports {
            let active = candidate.agent_id == report.agent_id;
            let target_id = candidate.agent_id.clone();
            let label =
                format!("{} ({}%)", candidate.short_label, candidate.usage_pct);
            agent_tabs = agent_tabs.child(
                theme::interactive(
                    SharedString::from(format!(
                        "drawer-diag-ctx-agent-{}",
                        candidate.agent_id
                    )),
                    SharedString::from(label.clone()),
                    &self.theme,
                )
                .pb(px(3.))
                .border_b_2()
                .border_color(if active {
                    self.theme.ink()
                } else {
                    self.theme.ink().opacity(0.0)
                })
                .cursor_pointer()
                .text_xs()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    self.theme.ink()
                } else {
                    self.theme.muted()
                })
                .child(label)
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        panel.diagnostics_context_agent.clone_from(&target_id);
                        cx.notify();
                    },
                )),
            );
        }

        root = root.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(agent_tabs)
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(accuracy_color)
                        .child(accuracy_label),
                ),
        );

        // Hero usage summary + 5-segment stacked bar.
        let pressure_color =
            context_pressure_color(report.usage_pct, self.theme);
        let window_k = format_window_k(report.context_window_tokens);
        let used_compact =
            format_tokens_with_accuracy(report.used_tokens, report.accuracy);
        let free_tokens = report
            .context_window_tokens
            .saturating_sub(report.used_tokens);
        let usage_summary = self.tf(
            "board.ctx_usage_summary",
            &[
                ("used", &used_compact),
                (
                    "free",
                    &format_tokens_with_accuracy(free_tokens, report.accuracy),
                ),
                ("window", &window_k),
            ],
        );
        let cache_hit_line = report
            .cache_read_tokens
            .filter(|&cached| cached > 0)
            .map(|cached| {
                let pct = cache_hit_pct(report.used_tokens, cached);
                self.tf(
                    "diag.ctx_cache_hit",
                    &[
                        ("pct", &pct.to_string()),
                        (
                            "tokens",
                            &format_tokens_with_accuracy(
                                cached,
                                ContextAccuracy::ProviderReported,
                            ),
                        ),
                    ],
                )
            });

        let bar_total = report.context_window_tokens.max(1) as f32;
        let visible_cats: Vec<_> = report
            .categories
            .iter()
            .filter(|cat| cat.tokens > 0)
            .collect();
        let last_ix = visible_cats.len().saturating_sub(1);
        let pill_radius = self.theme.radius_pill();
        let mut stacked_bar = div()
            .w_full()
            .h(px(6.))
            .rounded(pill_radius)
            .bg(self.theme.soft())
            .overflow_hidden()
            .flex()
            .gap(px(1.));
        for (ix, cat) in visible_cats.iter().enumerate() {
            let frac = ((cat.tokens as f32) / bar_total).clamp(0.01, 1.0);
            stacked_bar = stacked_bar.child(
                div()
                    .h_full()
                    .w(gpui::relative(frac))
                    .bg(cat.kind.color(self.theme))
                    .when(ix == 0, |seg| seg.rounded_l(pill_radius))
                    .when(ix == last_ix, |seg| seg.rounded_r(pill_radius)),
            );
        }

        root = root.child(
            div()
                .w_full()
                .px(px(4.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_baseline()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pressure_color)
                                .child(crate::selectable::label(format!(
                                    "{}%",
                                    report.usage_pct
                                ))),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(self.theme.muted())
                                .child(crate::selectable::label(usage_summary)),
                        ),
                )
                .child(stacked_bar)
                .when_some(cache_hit_line, |col, hit_text| {
                    col.child(
                        div()
                            .debug_selector(|| {
                                "drawer-diag-ctx-cache-hit".to_owned()
                            })
                            .w_full()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(hit_text)),
                    )
                }),
        );

        // Borderless collapsible 5-category list.
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let mut cat_list = div().w_full().flex().flex_col().gap(px(2.));
        for cat in &report.categories {
            let cat_key = cat.kind.key().to_owned();
            let expanded =
                self.diagnostics_expanded_ctx_cats.contains(&cat_key);
            let cat_label = self.t(cat.kind.label_key());
            let cat_color = cat.kind.color(self.theme);
            let toggle_key = cat_key.clone();

            let head = theme::interactive(
                SharedString::from(format!("drawer-diag-ctx-cat-{cat_key}")),
                SharedString::from(format!(
                    "{cat_label} {}",
                    format_tokens_with_accuracy(
                        cat.tokens,
                        ContextAccuracy::Estimated
                    )
                )),
                &self.theme,
            )
            .w_full()
            .px(px(6.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|s| s.bg(self.theme.soft().opacity(0.55)))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_none().text_color(self.theme.muted()).child(
                crate::motion::rotating_chevron(
                    SharedString::from(format!(
                        "drawer-diag-ctx-chev-{cat_key}"
                    )),
                    expanded,
                    px(11.),
                    policy,
                ),
            ))
            .child(div().size(px(7.)).flex_none().rounded(px(2.)).bg(cat_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(cat_label),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(format_tokens_with_accuracy(
                        cat.tokens,
                        ContextAccuracy::Estimated,
                    )),
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                if !panel.diagnostics_expanded_ctx_cats.remove(&toggle_key) {
                    panel
                        .diagnostics_expanded_ctx_cats
                        .insert(toggle_key.clone());
                }
                cx.notify();
            }));

            let mut items_col = div()
                .w_full()
                .pl(px(24.))
                .pr(px(8.))
                .pb(px(6.))
                .pt(px(2.))
                .flex()
                .flex_col()
                .gap(px(4.));
            if cat.items.is_empty() {
                items_col = items_col.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::text(
                            SharedString::from(format!(
                                "diag-ctx-empty-{}-{cat_key}",
                                report.agent_id
                            )),
                            self.t("board.ctx_category_empty"),
                        )),
                );
            } else {
                for (item_ix, (item_name, item_tokens)) in
                    cat.items.iter().enumerate()
                {
                    items_col = items_col.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .text_size(px(11.5))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::text(
                                        SharedString::from(format!(
                                            "diag-ctx-item-{}-{cat_key}-{item_ix}",
                                            report.agent_id
                                        )),
                                        item_name.clone(),
                                    )),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::text(
                                        SharedString::from(format!(
                                            "diag-ctx-tok-{}-{cat_key}-{item_ix}",
                                            report.agent_id
                                        )),
                                        format_tokens_with_accuracy(
                                            *item_tokens,
                                            ContextAccuracy::Estimated,
                                        ),
                                    )),
                            ),
                    );
                }
            }

            let estimated_h = (cat.items.len().max(1) as f32)
                .mul_add(22.0, 12.0)
                .min(180.0);
            cat_list = cat_list.child(
                div().w_full().flex().flex_col().child(head).child(
                    DrawerCollapsibleReveal {
                        state_key: SharedString::from(format!(
                            "drawer-diag-ctx-h-{}-{cat_key}",
                            report.agent_id
                        ))
                        .into(),
                        reveal_id: SharedString::from(format!(
                            "drawer-diag-ctx-body-{}-{cat_key}",
                            report.agent_id
                        ))
                        .into(),
                        expanded,
                        estimated_height: estimated_h,
                        policy,
                        content: if expanded {
                            items_col.into_any_element()
                        } else {
                            div().into_any_element()
                        },
                    },
                ),
            );
        }

        root.child(cat_list).into_any_element()
    }

    /// Quiet 1-line borderless Context summary row mounted on the Hub tab
    /// (reads strictly from dirty-cached `cached_active_context_reports`).
    pub(in crate::drawer) fn hub_context_summary_row(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active_sid = self.agent.active_session_id();
        let router_report = self
            .cached_active_context_reports
            .as_ref()
            .filter(|(sid, _)| active_sid.as_deref() == Some(sid.as_str()))
            .and_then(|(_, reports)| {
                reports
                    .iter()
                    .find(|r| r.agent_id == ROUTER_AGENT_ID)
                    .or_else(|| reports.first())
            });

        let ctx_label = self.t("diag.hub_ctx_label");
        let Some(report) = router_report else {
            return theme::interactive(
                "drawer-hub-context-row",
                SharedString::from(format!(
                    "{ctx_label} {}",
                    self.t("diag.hub_ctx_empty")
                )),
                &self.theme,
            )
            .debug_selector(|| "drawer-hub-context-row".to_owned())
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|s| s.bg(self.theme.soft()))
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .child(ctx_label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(self.t("diag.hub_ctx_empty")),
            )
            .child(
                theme::icons::chevron_right()
                    .size(px(12.))
                    .flex_none()
                    .text_color(self.theme.muted()),
            )
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.handle_inspect(
                    crate::ports::InspectRequest::Diagnostics {
                        session_id: None,
                        sub_view: DiagnosticsSubView::Context,
                        filter: None,
                        focus: None,
                    },
                    cx,
                );
            }))
            .into_any_element();
        };

        let pressure_color =
            context_pressure_color(report.usage_pct, self.theme);
        let pct_label = format!("{}%", report.usage_pct);
        let accuracy_label = match report.accuracy {
            ContextAccuracy::Estimated => self.t("diag.ctx_estimated"),
            ContextAccuracy::ProviderReported => self.t("diag.ctx_reported"),
        };
        let meta_label = format!(
            "{} / {} ({accuracy_label})",
            format_tokens_with_accuracy(report.used_tokens, report.accuracy),
            format_window_k(report.context_window_tokens),
        );

        let bar_total = report.context_window_tokens.max(1) as f32;
        let visible_cats: Vec<_> = report
            .categories
            .iter()
            .filter(|cat| cat.tokens > 0)
            .collect();
        let last_ix = visible_cats.len().saturating_sub(1);
        let pill_radius = self.theme.radius_pill();
        let mut mini_bar = div()
            .w(px(44.))
            .h(px(4.))
            .flex_none()
            .rounded(pill_radius)
            .bg(self.theme.soft())
            .overflow_hidden()
            .flex();
        for (ix, cat) in visible_cats.iter().enumerate() {
            let frac = ((cat.tokens as f32) / bar_total).clamp(0.02, 1.0);
            mini_bar = mini_bar.child(
                div()
                    .h_full()
                    .w(gpui::relative(frac))
                    .bg(cat.kind.color(self.theme))
                    .when(ix == 0, |seg| seg.rounded_l(pill_radius))
                    .when(ix == last_ix, |seg| seg.rounded_r(pill_radius)),
            );
        }

        theme::interactive(
            "drawer-hub-context-row",
            SharedString::from(format!("{ctx_label} {pct_label} {meta_label}")),
            &self.theme,
        )
        .debug_selector(|| "drawer-hub-context-row".to_owned())
        .w_full()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|s| s.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(self.theme.muted())
                .child(ctx_label),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pressure_color)
                .child(pct_label),
        )
        .child(mini_bar)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(px(11.))
                .text_color(self.theme.muted())
                .child(meta_label),
        )
        .child(
            theme::icons::chevron_right()
                .size(px(12.))
                .flex_none()
                .text_color(self.theme.muted()),
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.handle_inspect(
                crate::ports::InspectRequest::Diagnostics {
                    session_id: None,
                    sub_view: DiagnosticsSubView::Context,
                    filter: None,
                    focus: None,
                },
                cx,
            );
        }))
        .into_any_element()
    }

    /// Formats a compact 1-line context summary for diagnostic clipboard export.
    #[must_use]
    pub(crate) fn active_context_clipboard_summary(
        &self,
        session_id: &str,
    ) -> Option<String> {
        let report = self
            .cached_active_context_reports
            .as_ref()
            .filter(|(sid, _)| sid == session_id)
            .and_then(|(_, list)| {
                list.iter()
                    .find(|r| r.agent_id == self.diagnostics_context_agent)
                    .or_else(|| list.first())
            })?;
        let accuracy_tag = match report.accuracy {
            ContextAccuracy::Estimated => "est.",
            ContextAccuracy::ProviderReported => "measured",
        };
        let mut summary = format!(
            "{} {}% ({} / {} {accuracy_tag})",
            report.label,
            report.usage_pct,
            format_tokens_with_accuracy(report.used_tokens, report.accuracy),
            format_window_k(report.context_window_tokens),
        );
        if let Some(cached) = report.cache_read_tokens.filter(|&n| n > 0) {
            summary = format!(
                "{summary} [cached {}]",
                format_tokens_with_accuracy(
                    cached,
                    ContextAccuracy::ProviderReported
                )
            );
        }
        Some(summary)
    }

    /// Default category used when popping `BoardModal::ContextDetail` from
    /// Diagnostics Context sub-view.
    #[must_use]
    pub(crate) fn primary_context_focus_category(&self) -> ContextCategoryKind {
        for kind in [
            ContextCategoryKind::ConversationHistory,
            ContextCategoryKind::WorkSnapshots,
            ContextCategoryKind::SkillsMcp,
            ContextCategoryKind::ToolDefinitions,
            ContextCategoryKind::SystemPrompt,
        ] {
            if self.diagnostics_expanded_ctx_cats.contains(kind.key()) {
                return kind;
            }
        }
        ContextCategoryKind::ConversationHistory
    }
}
