//! Diagnostics calls timeline pane, per-turn grouping, and span rows.

use std::collections::BTreeMap;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, App, Entity, FontWeight, SharedString, div, prelude::*, px,
};

use crate::drawer::shell::{DrawerCollapsibleReveal, effective_motion_policy};
use crate::panel::StudioPanel;
use crate::ports::{
    InvocationKind, InvocationSpan, InvocationStatus, TraceFilter,
};

const MAX_MODAL_TIMELINE_SPANS: usize = 200;

impl StudioPanel {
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
                        .px(px(4.))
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
            let expanded =
                self.diagnostics_drawer.expanded_turns.contains(&turn_ix)
                    || (self.diagnostics_drawer.expanded_turns.is_empty()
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
        let expanded =
            self.diagnostics_drawer.expanded_spans.contains(&span_id);
        let focused = self.diagnostics_drawer.focused_span_id.as_deref()
            == Some(&span_id);
        let copied = self
            .diagnostics_drawer
            .copied_key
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
                .on_click(move |_, _, cx| {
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
}
