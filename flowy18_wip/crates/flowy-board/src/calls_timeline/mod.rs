//! Shared read-only calls diagnostics timeline core used by both the Drawer
//! Diagnostics tab (`in_modal = false`) and window-root
//! `BoardModal::AgentTrace` (`in_modal = true`), without referencing
//! `StudioPanel`.

mod detail;

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use flowy_i18n::I18n;
use flowy_studio_ports::{
    InvocationKind, InvocationSpan, InvocationStatus, TraceFilter,
};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, div, prelude::*, px};

use crate::view::{KeyedCollapsibleReveal, effective_motion_policy};

const MAX_MODAL_TIMELINE_SPANS: usize = 200;

/// User interaction emitted by the shared calls diagnostics timeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallsTimelineAction {
    SetFilter(TraceFilter),
    ToggleTurn {
        turn_ix: usize,
        currently_expanded: bool,
    },
    ToggleSpan(String),
    CopySpan(String),
}

/// Callback invoked when the user interacts with [`render_calls_timeline`].
pub type CallsTimelineActionHandler =
    Arc<dyn Fn(CallsTimelineAction, &mut App)>;

/// Explicit read-only props bundle for [`render_calls_timeline`].
pub struct CallsTimelineProps<'a> {
    pub theme: theme::ResolvedTheme,
    pub i18n: &'a I18n,
    pub session_id: &'a str,
    pub spans: &'a [InvocationSpan],
    pub in_modal: bool,
    pub trace_filter: TraceFilter,
    pub expanded_turns: &'a HashSet<usize>,
    pub closing_turn: Option<usize>,
    pub expanded_spans: &'a HashSet<String>,
    pub closing_span: Option<&'a str>,
    pub turn_anchor: Option<(usize, gpui::ScrollAnchor)>,
    pub focused_span_id: Option<&'a str>,
    pub copied_span_id: Option<&'a str>,
    pub on_action: CallsTimelineActionHandler,
}

impl std::fmt::Debug for CallsTimelineProps<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallsTimelineProps")
            .field("session_id", &self.session_id)
            .field("spans", &self.spans.len())
            .field("in_modal", &self.in_modal)
            .field("trace_filter", &self.trace_filter)
            .field("expanded_turns", &self.expanded_turns)
            .field("closing_turn", &self.closing_turn)
            .field("expanded_spans", &self.expanded_spans)
            .field("closing_span", &self.closing_span)
            .field("focused_span_id", &self.focused_span_id)
            .field("copied_span_id", &self.copied_span_id)
            .finish_non_exhaustive()
    }
}

/// Renders the shared read-only calls timeline for Drawer and Modal hosts.
#[must_use]
pub fn render_calls_timeline(
    props: &CallsTimelineProps<'_>,
    cx: &App,
) -> AnyElement {
    let palette = props.theme;
    let all_count = props.spans.len();
    let warn_count =
        props.spans.iter().filter(|s| s.is_warn_or_error()).count();
    let total_filtered = match props.trace_filter {
        TraceFilter::All => all_count,
        TraceFilter::WarnAndError => warn_count,
    };

    let mut root = div().w_full().flex().flex_col().gap(palette.space(8.));

    // Drawer mode uses quiet inline text filter tabs (no second boxed SegmentedControl).
    if !props.in_modal {
        let all_label = props
            .i18n
            .tf("diag.filter_all", &[("count", &all_count.to_string())]);
        let warn_label = props
            .i18n
            .tf("diag.filter_warn", &[("count", &warn_count.to_string())]);
        let make_filter_tab = |id: &'static str,
                               label: String,
                               target: TraceFilter,
                               danger: bool| {
            let active = props.trace_filter == target;
            let on_action = Arc::clone(&props.on_action);
            let fg = if active && danger {
                palette.danger()
            } else if active {
                palette.selected_ink()
            } else {
                palette.muted()
            };
            let underline = if active && danger {
                palette.danger()
            } else if active {
                palette.selected_ink()
            } else {
                palette.ink().opacity(0.0)
            };
            theme::interactive(id, label.clone(), &palette)
                .debug_selector(move || id.to_owned())
                .px(px(4.))
                .pb(px(3.))
                .border_b_2()
                .border_color(underline)
                .cursor_pointer()
                .hover(move |s| s.text_color(palette.ink()))
                .text_size(palette.caption_size())
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(fg)
                .child(label)
                .on_click(move |_, _, cx| {
                    on_action(CallsTimelineAction::SetFilter(target), cx);
                })
        };

        root = root.child(
            div()
                .w_full()
                .px(px(2.))
                .flex()
                .items_center()
                .gap(palette.space(12.))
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

    if total_filtered == 0 {
        let empty_key = match props.trace_filter {
            TraceFilter::WarnAndError => "diag.empty_warn",
            TraceFilter::All => "trace.empty",
        };
        let in_modal = props.in_modal;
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
                .px(palette.space(12.))
                .py(palette.space(20.))
                .text_size(palette.caption_size())
                .text_color(palette.muted())
                .text_center()
                .whitespace_normal()
                .child(theme::selectable::label(props.i18n.t(empty_key))),
        );
        return root.into_any_element();
    }

    // Group filtered spans by turn_index in chronological order, keeping
    // the latest tail capped cleanly in modal view.
    let slice_start = if props.in_modal {
        total_filtered.saturating_sub(MAX_MODAL_TIMELINE_SPANS)
    } else {
        0
    };
    let mut by_turn: BTreeMap<usize, (&str, Vec<&InvocationSpan>)> =
        BTreeMap::new();
    for span in props
        .spans
        .iter()
        .filter(|span| span.matches_filter(props.trace_filter))
        .skip(slice_start)
    {
        let entry = by_turn
            .entry(span.turn_index)
            .or_insert_with(|| (span.turn_title.as_str(), Vec::new()));
        if entry.0.is_empty() && !span.turn_title.is_empty() {
            entry.0 = &span.turn_title;
        }
        entry.1.push(span);
    }

    let latest_turn = by_turn.keys().next_back().copied().unwrap_or(0);
    let policy = effective_motion_policy(palette.motion_policy(), cx);

    for (turn_ix, (turn_title, turn_spans)) in by_turn {
        let expanded = props.expanded_turns.contains(&turn_ix)
            || (props.expanded_turns.is_empty() && turn_ix == latest_turn);
        root = root.child(render_turn_section(
            props,
            turn_ix,
            turn_title,
            &turn_spans,
            expanded,
            policy,
        ));
    }

    if props.in_modal && total_filtered > MAX_MODAL_TIMELINE_SPANS {
        root = root.child(
            div()
                .w_full()
                .pt(px(4.))
                .text_size(palette.caption_size())
                .text_color(palette.muted())
                .child(theme::selectable::label(props.i18n.tf(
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

fn should_mount_turn_body(
    closing_turn: Option<usize>,
    turn_ix: usize,
    expanded: bool,
    policy: theme::MotionPolicy,
) -> bool {
    expanded
        || (theme::motion::travel_scale(policy) > 0.0
            && closing_turn == Some(turn_ix))
}

fn should_mount_span_detail(
    closing_span: Option<&str>,
    span_id: &str,
    expanded: bool,
    policy: theme::MotionPolicy,
) -> bool {
    expanded
        || (theme::motion::travel_scale(policy) > 0.0
            && closing_span == Some(span_id))
}

fn render_turn_section(
    props: &CallsTimelineProps<'_>,
    turn_ix: usize,
    turn_title: &str,
    turn_spans: &[&InvocationSpan],
    expanded: bool,
    policy: theme::MotionPolicy,
) -> AnyElement {
    let palette = props.theme;
    let turn_badge = props.i18n.tf(
        "drawer.step_turn_badge",
        &[("n", &(turn_ix + 1).to_string())],
    );
    let count_label = props.i18n.tf(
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
    let scope_prefix = if props.in_modal {
        "modal-diag"
    } else {
        "drawer-diag"
    };
    let on_action = Arc::clone(&props.on_action);

    let header = theme::interactive(
        SharedString::from(format!("{scope_prefix}-turn-{turn_ix}")),
        SharedString::from(format!("{heading} | {count_label}")),
        &palette,
    )
    .anchor_scroll(
        props
            .turn_anchor
            .as_ref()
            .filter(|(turn, _)| *turn == turn_ix)
            .map(|(_, anchor)| anchor.clone()),
    )
    .w_full()
    .px(px(6.))
    .py(px(5.))
    .rounded(palette.radius_control())
    .cursor_pointer()
    .hover(move |s| s.bg(palette.hover_bg()))
    .flex()
    .items_center()
    .gap(px(6.))
    .child(div().flex_none().text_color(palette.muted()).child(
        theme::motion::rotating_chevron(
            SharedString::from(format!("{scope_prefix}-turn-chev-{turn_ix}")),
            expanded,
            px(12.),
            policy,
        ),
    ))
    .when(has_error || has_warn, |row| {
        row.child(div().size(px(6.)).flex_none().rounded_full().bg(
            if has_error {
                palette.danger()
            } else {
                palette.status_attention()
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
            .text_size(palette.caption_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.muted())
            .child(heading),
    )
    .child(
        div()
            .flex_none()
            .text_size(palette.caption_size())
            .text_color(palette.muted())
            .child(count_label),
    )
    .on_click(move |_, _, cx| {
        on_action(
            CallsTimelineAction::ToggleTurn {
                turn_ix,
                currently_expanded: expanded,
            },
            cx,
        );
    });

    let reveal_content = if should_mount_turn_body(
        props.closing_turn,
        turn_ix,
        expanded,
        policy,
    ) {
        let mut stack = div()
            .w_full()
            .ml(px(9.))
            .pl(px(8.))
            .py(px(2.))
            .border_l_1()
            .border_color(palette.hairline())
            .flex()
            .flex_col()
            .gap(px(2.));
        for span in turn_spans {
            stack =
                stack.child(render_span_row(props, span, scope_prefix, policy));
        }
        stack.into_any_element()
    } else {
        div().into_any_element()
    };

    let estimated_h = ((turn_spans.len().max(1) as f32) * 38.0).min(260.0);
    let key_base =
        format!("{scope_prefix}-turn-{}-{turn_ix}", props.session_id);
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(header)
        .child(KeyedCollapsibleReveal {
            state_key: SharedString::from(format!("{key_base}-h")).into(),
            reveal_id: SharedString::from(format!("{key_base}-body")).into(),
            expanded,
            estimated_height: estimated_h,
            policy,
            content: reveal_content,
        })
        .into_any_element()
}

fn render_span_row(
    props: &CallsTimelineProps<'_>,
    span: &InvocationSpan,
    scope_prefix: &'static str,
    policy: theme::MotionPolicy,
) -> AnyElement {
    let palette = props.theme;
    let span_id = span.span_id.clone();
    let expanded = props.expanded_spans.contains(&span_id);
    let focused = props.focused_span_id == Some(span_id.as_str());
    let copied = props.copied_span_id == Some(span_id.as_str());
    let has_detail = span.error_message.is_some()
        || span.input_payload.is_some()
        || span.output_payload.is_some()
        || span.telemetry.is_some();
    let display_name =
        if span.kind == InvocationKind::LlmCall && span.name == "llm_call" {
            props.i18n.t("diag.llm_call")
        } else {
            span.name.clone()
        };

    let (dot_color, name_color) = match span.status {
        InvocationStatus::Running => (palette.status_active(), palette.ink()),
        InvocationStatus::Ok => (palette.status_verified(), palette.ink()),
        InvocationStatus::Warn => {
            (palette.status_attention(), palette.status_attention())
        }
        InvocationStatus::Error => (palette.danger(), palette.danger()),
    };

    let hover_group =
        SharedString::from(format!("{scope_prefix}-span-grp-{span_id}"));
    let toggle_id = span_id.clone();
    let on_toggle = Arc::clone(&props.on_action);

    let copy_span_id = span_id.clone();
    let on_copy = Arc::clone(&props.on_action);
    let copy_label = if copied {
        props.i18n.t("chat.copied")
    } else {
        props.i18n.t("drawer.copy")
    };

    let hover_copy = div()
        .absolute()
        .right(px(6.))
        .top(px(4.))
        .rounded(palette.radius_control())
        .bg(palette.card())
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
                on_copy(
                    CallsTimelineAction::CopySpan(copy_span_id.clone()),
                    cx,
                );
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
        &palette,
    )
    .w_full()
    .px(px(8.))
    .py(px(6.))
    .rounded(palette.radius_control())
    .when(has_detail, |el| {
        el.cursor_pointer().hover(move |s| s.bg(palette.hover_bg()))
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
                            .text_size(palette.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(name_color)
                            .child(display_name),
                    )
                    .when_some(right_meta, |r, meta| {
                        r.child(
                            div()
                                .flex_none()
                                .text_size(palette.caption_size())
                                .text_color(palette.muted())
                                .child(meta),
                        )
                    }),
            )
            .when(!span.summary.is_empty(), |col| {
                col.child(
                    div()
                        .w_full()
                        .text_size(palette.caption_size())
                        .text_color(palette.muted())
                        .when(!expanded, |el| {
                            el.overflow_hidden().whitespace_nowrap().truncate()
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
                .text_color(palette.muted())
                .child(theme::motion::rotating_chevron(
                    SharedString::from(format!(
                        "{scope_prefix}-span-chev-{span_id}"
                    )),
                    expanded,
                    px(11.),
                    policy,
                )),
        )
        .on_click(move |_, _, cx| {
            on_toggle(CallsTimelineAction::ToggleSpan(toggle_id.clone()), cx);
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
        .rounded(palette.radius_control())
        .when(focused, |el| el.bg(palette.selected_bg()))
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
        let reveal_content = if should_mount_span_detail(
            props.closing_span,
            &span_id,
            expanded,
            policy,
        ) {
            detail::render_span_detail_box(
                palette,
                props.i18n,
                span,
                scope_prefix,
                copied,
                &props.on_action,
            )
        } else {
            div().into_any_element()
        };
        container = container.child(KeyedCollapsibleReveal {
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
