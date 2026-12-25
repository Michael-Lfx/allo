//! Window-root `ModalShell` modals owned by [`BoardView`]:
//! - [`BoardModal::AgentTrace`] (`ModalSize::Large`, sticky filter bar + `.contain_scroll()` list)
//! - [`BoardModal::ContextDetail`] (`ModalSize::Medium`, scrollable full 5-category context breakdown)

use std::sync::Arc;

use flowy_studio_ports::{
    AgentActionKind, AgentPersonaRole, ContextAccuracy, InvocationSpan,
    format_diagnostics_jsonl,
};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Entity, FontWeight, div, prelude::*, px,
};

use crate::calls_timeline::{
    CallsTimelineAction, CallsTimelineActionHandler, CallsTimelineProps,
    render_calls_timeline,
};
use crate::context_report::{
    ContextCategoryKind, cache_hit_pct, context_category_color,
    context_pressure_color, format_tokens_with_accuracy, format_window_k,
};
use crate::state::{BoardModal, ROUTER_AGENT_ID};
use crate::trace_panel::TraceFilter;
use crate::view::{BoardEvent, BoardView, persona_role_label_key};

impl BoardView {
    /// Renders the active window-root modal (`AgentTrace` or `ContextDetail`)
    /// via `flowy_ui::ModalShell`, or `None` when closed or disallowed.
    #[must_use]
    pub(crate) fn board_modal_layer(
        &self,
        board: &Entity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        match self.board_state.active_modal.as_ref()? {
            BoardModal::AgentTrace {
                agent_id,
                session_id,
                agent_title,
                role,
            } => Some(self.render_agent_trace_modal(
                agent_id,
                session_id,
                agent_title,
                *role,
                board,
                cx,
            )),
            BoardModal::ContextDetail {
                agent_id,
                session_id,
                focus_category,
            } => Some(self.render_context_detail_modal(
                agent_id,
                session_id,
                *focus_category,
                board,
                cx,
            )),
        }
    }

    fn render_context_detail_modal(
        &self,
        agent_id: &str,
        session_id: &str,
        focus_category: ContextCategoryKind,
        board: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let group = self
            .data
            .snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == session_id);
        let reports =
            group.map_or_default(|g| self.build_session_context_reports(g));
        let report = reports
            .iter()
            .find(|r| r.agent_id == agent_id)
            .or_else(|| reports.first());

        let (role, live_action) = group.map_or(
            (AgentPersonaRole::Lead, AgentActionKind::Idle),
            |g| {
                if agent_id == ROUTER_AGENT_ID {
                    (AgentPersonaRole::Lead, g.router_activity.action)
                } else {
                    g.child_workers
                        .iter()
                        .find(|w| w.session_id == agent_id)
                        .map_or(
                            (AgentPersonaRole::Helper, AgentActionKind::Idle),
                            |w| (w.live_activity.role, w.live_activity.action),
                        )
                }
            },
        );

        let agent_title = report.map_or_else(
            || self.t("board.lead_assistant_name"),
            |r| r.label.clone(),
        );
        let role_label = self.t(persona_role_label_key(role));
        let modal_title = self.t("board.ctx_report_title");

        let custom_header = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(self.render_persona_avatar(role, live_action, 28.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(self.theme.section_title_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(agent_title),
                    )
                    .child(
                        theme::StatusPill::new(role_label)
                            .bordered(self.theme.hairline())
                            .px(px(7.)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(modal_title.clone()),
                    ),
            );

        let mut body = div().w_full().flex().flex_col().gap(px(10.));
        if let Some(rep) = report {
            let free_tokens =
                rep.context_window_tokens.saturating_sub(rep.used_tokens);
            let window_k = format_window_k(rep.context_window_tokens);
            let accuracy_label = match rep.accuracy {
                ContextAccuracy::Estimated => self.t("diag.ctx_estimated"),
                ContextAccuracy::ProviderReported => {
                    self.t("diag.ctx_reported")
                }
            };
            let accuracy_color = match rep.accuracy {
                ContextAccuracy::Estimated => self.theme.status_attention(),
                ContextAccuracy::ProviderReported => {
                    self.theme.status_verified()
                }
            };
            let mut usage_summary = self.tf(
                "board.ctx_usage_summary",
                &[
                    (
                        "used",
                        &format_tokens_with_accuracy(
                            rep.used_tokens,
                            rep.accuracy,
                        ),
                    ),
                    (
                        "free",
                        &format_tokens_with_accuracy(free_tokens, rep.accuracy),
                    ),
                    ("window", &window_k),
                ],
            );
            if let Some(cached) = rep.cache_read_tokens.filter(|&n| n > 0) {
                let hit_pct = cache_hit_pct(rep.used_tokens, cached);
                let cache_text = self.tf(
                    "diag.ctx_cache_hit",
                    &[
                        ("pct", &hit_pct.to_string()),
                        (
                            "tokens",
                            &format_tokens_with_accuracy(
                                cached,
                                ContextAccuracy::ProviderReported,
                            ),
                        ),
                    ],
                );
                usage_summary = format!("{usage_summary} | {cache_text}");
            }
            let pressure_col =
                context_pressure_color(rep.usage_pct, self.theme);
            let total_used_f = (rep.used_tokens.max(1)) as f32;

            body = body.child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(self.theme.caption_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pressure_col)
                                    .child(theme::selectable::label(format!(
                                        "{}%",
                                        rep.usage_pct
                                    ))),
                            )
                            .child(
                                div()
                                    .text_size(self.theme.caption_size())
                                    .text_color(self.theme.muted())
                                    .child(theme::selectable::label(self.tf(
                                        "board.ctx_isolated_window",
                                        &[("window", &window_k)],
                                    ))),
                            )
                            .child(
                                div()
                                    .text_size(self.theme.caption_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(accuracy_color)
                                    .child(theme::selectable::label(
                                        accuracy_label,
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.ink())
                            .child(usage_summary),
                    ),
            );

            let inner_radius =
                (self.theme.radius_control() - px(1.)).max(px(0.));
            let ordered_cats = rep
                .categories
                .iter()
                .filter(|cat| cat.kind == focus_category)
                .chain(
                    rep.categories
                        .iter()
                        .filter(|cat| cat.kind != focus_category),
                );

            for cat in ordered_cats {
                let is_focused = cat.kind == focus_category;
                let cat_color = context_category_color(cat.kind, self.theme);
                let cat_name = self.t(cat.kind.label_key());
                let share =
                    ((cat.tokens as f32) / total_used_f).clamp(0.03, 1.0);

                let head = div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded_t(inner_radius)
                    .bg(if is_focused {
                        self.theme.soft()
                    } else {
                        self.theme.canvas()
                    })
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(8.))
                            .flex_none()
                            .rounded(px(2.))
                            .bg(cat_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(self.theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(cat_name),
                    )
                    .child(
                        div()
                            .w(px(56.))
                            .h(px(6.))
                            .flex_none()
                            .rounded(self.theme.radius_pill())
                            .bg(self.theme.line())
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(if cat.tokens == 0 {
                                        0.0
                                    } else {
                                        share
                                    }))
                                    .rounded(self.theme.radius_pill())
                                    .bg(cat_color),
                            ),
                    )
                    .child(
                        div()
                            .w(px(52.))
                            .flex_none()
                            .text_right()
                            .text_size(self.theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(format_tokens_with_accuracy(
                                cat.tokens,
                                ContextAccuracy::Estimated,
                            )),
                    );

                let mut items_box = div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded_b(inner_radius)
                    .bg(self.theme.card())
                    .flex()
                    .flex_col()
                    .gap(px(5.));
                if cat.items.is_empty() {
                    items_box = items_box.child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(theme::selectable::label(
                                self.t("board.ctx_category_empty"),
                            )),
                    );
                } else {
                    for (item_label, item_tok) in &cat.items {
                        items_box = items_box.child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .text_size(self.theme.caption_size())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(self.theme.muted())
                                        .child(item_label.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(self.theme.ink())
                                        .child(format_tokens_with_accuracy(
                                            *item_tok,
                                            ContextAccuracy::Estimated,
                                        )),
                                ),
                        );
                    }
                }

                body = body.child(
                    div()
                        .id(gpui::SharedString::from(format!(
                            "board-ctx-modal-{}",
                            cat.kind.key()
                        )))
                        .w_full()
                        .rounded(self.theme.radius_control())
                        .border_1()
                        .border_color(if is_focused {
                            self.theme.control_border_hover()
                        } else {
                            self.theme.hairline()
                        })
                        .bg(self.theme.card())
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(head)
                        .child(theme::h_divider())
                        .child(items_box),
                );
            }
        } else {
            body = body.child(
                div()
                    .w_full()
                    .p(self.theme.space(14.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(theme::selectable::label(
                        self.t("board.ctx_category_empty"),
                    )),
            );
        }

        let weak_close_x = board.downgrade();
        let weak_close_footer = board.downgrade();
        let close_footer_btn =
            theme::Button::new("board-modal-close-context", self.t("ui.close"))
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .on_click(move |_, _, cx| {
                    let _ = weak_close_footer.update(cx, |_, cx| {
                        cx.emit(BoardEvent::CloseModal);
                    });
                });

        theme::ModalShell::new("board-context-detail-modal", modal_title)
            .size(theme::ModalSize::Medium)
            .height(px(560.))
            .scrollable(true)
            .scroll_a11y_label(self.t("a11y.scroll_board_context_detail"))
            .debug_selector("board-context-detail-modal")
            .header(custom_header)
            .close_button(self.t("ui.close"), move |_, _, cx| {
                let _ = weak_close_x.update(cx, |_, cx| {
                    cx.emit(BoardEvent::CloseModal);
                });
            })
            .body(body)
            .footer(close_footer_btn)
            .render(&self.theme, &self.ui, cx)
    }

    fn render_agent_trace_modal(
        &self,
        agent_id: &str,
        session_id: &str,
        agent_title: &str,
        role: AgentPersonaRole,
        board: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let spans: &[InvocationSpan] = self
            .data
            .cached_diagnostics
            .as_ref()
            .filter(|(cached_sid, _)| cached_sid == session_id)
            .map_or(&[], |(_, rows)| rows.as_slice());
        let all_count = spans.len();
        let warn_count = spans.iter().filter(|s| s.is_warn_or_error()).count();

        let live_action = self
            .data
            .snapshot
            .sessions
            .iter()
            .find(|group| {
                group.session_id == session_id
                    || (agent_id != ROUTER_AGENT_ID
                        && group
                            .child_workers
                            .iter()
                            .any(|w| w.session_id == agent_id))
            })
            .or_else(|| self.active_board_session_group())
            .map_or(AgentActionKind::Idle, |group| {
                if agent_id == ROUTER_AGENT_ID {
                    group.router_activity.action
                } else {
                    group
                        .child_workers
                        .iter()
                        .find(|w| w.session_id == agent_id)
                        .map_or(AgentActionKind::Idle, |w| {
                            w.live_activity.action
                        })
                }
            });

        let title_display = if agent_title.trim().is_empty() {
            self.t("board.router_agent_label")
        } else {
            agent_title.to_owned()
        };
        let trace_title = self.t("board.modal_trace_title");
        let role_label = self.t(persona_role_label_key(role));

        let custom_header = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(self.render_persona_avatar(role, live_action, 28.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(self.theme.section_title_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(theme::selectable::label(title_display)),
                    )
                    .child(
                        theme::StatusPill::new(role_label)
                            .bordered(self.theme.hairline())
                            .px(px(7.)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(trace_title.clone()),
                    ),
            );

        let mut filter_tabs = theme::SegmentedControl::new(
            "board-modal-trace-filter-seg",
            &self.theme,
        );
        for (opt_id, filter, label) in [
            (
                "board-modal-trace-filter-all",
                TraceFilter::All,
                self.tf(
                    "board.trace_filter_all_count",
                    &[("count", &all_count.to_string())],
                ),
            ),
            (
                "board-modal-trace-filter-warn",
                TraceFilter::WarnAndError,
                self.tf(
                    "board.trace_filter_warn_count",
                    &[("count", &warn_count.to_string())],
                ),
            ),
        ] {
            let weak = board.downgrade();
            filter_tabs = filter_tabs.option(
                theme::SegmentedOption::new(opt_id, label)
                    .selected(self.data.trace_filter == filter)
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |board_view, cx| {
                            board_view.data.trace_filter = filter;
                            cx.emit(BoardEvent::SetTraceFilter(filter));
                            cx.notify();
                        });
                    }),
            );
        }

        let copy_sid = session_id.to_owned();
        let weak_copy = board.downgrade();
        let copy_btn = theme::Button::new(
            "board-modal-copy-jsonl",
            self.t("trace.copy_jsonl"),
        )
        .variant(theme::ControlVariant::Secondary)
        .size(theme::ControlSize::Small)
        .icon(theme::icons::copy().size(px(13.)))
        .on_click(move |_, _, cx| {
            let _ = weak_copy.update(cx, |board_view, cx| {
                let jsonl = board_view
                    .data
                    .cached_diagnostics
                    .as_ref()
                    .filter(|(cached_sid, _)| cached_sid == &copy_sid)
                    .map_or_else(String::new, |(_, rows)| {
                        format_diagnostics_jsonl(
                            rows,
                            board_view.data.trace_filter,
                        )
                    });
                cx.write_to_clipboard(ClipboardItem::new_string(jsonl));
                cx.emit(BoardEvent::EmitNotice(Some("trace.copied")));
            });
        });

        let filter_bar = div()
            .w_full()
            .flex_none()
            .px(px(24.))
            .pt(px(0.))
            .pb(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(filter_tabs)
            .child(copy_btn);

        let weak_timeline = board.downgrade();
        let on_action: CallsTimelineActionHandler =
            Arc::new(move |action, cx| {
                let _ =
                    weak_timeline.update(cx, |board_view, cx| match action {
                        CallsTimelineAction::SetFilter(filter) => {
                            board_view.data.trace_filter = filter;
                            cx.emit(BoardEvent::SetTraceFilter(filter));
                            cx.notify();
                        }
                        CallsTimelineAction::ToggleTurn {
                            turn_ix,
                            currently_expanded,
                        } => {
                            cx.emit(BoardEvent::ToggleDiagnosticsTurn {
                                turn_ix,
                                currently_expanded,
                            });
                        }
                        CallsTimelineAction::ToggleSpan(span_id) => {
                            cx.emit(BoardEvent::ToggleDiagnosticsSpan(span_id));
                        }
                        CallsTimelineAction::CopySpan(span_id) => {
                            cx.emit(BoardEvent::CopyDiagnosticsSpan(span_id));
                        }
                    });
            });

        let timeline_body = render_calls_timeline(
            &CallsTimelineProps {
                theme: self.theme,
                i18n: &self.i18n,
                session_id,
                spans,
                in_modal: true,
                turn_anchor: None,
                trace_filter: self.data.trace_filter,
                expanded_turns: &self.data.diag_expanded_turns,
                closing_turn: self.data.diag_closing_turn,
                expanded_spans: &self.data.diag_expanded_spans,
                closing_span: self.data.diag_closing_span.as_deref(),
                focused_span_id: self.data.diag_focused_span_id.as_deref(),
                copied_span_id: self.data.diag_copied_span_id.as_deref(),
                on_action,
            },
            cx,
        );

        let scroll_list =
            theme::scroll_area("board-agent-trace-scroll", &self.theme)
                .track_scroll(&self.board_state.trace_modal_scroll_handle)
                .scrollbar_inset(self.theme.modal_radius())
                .contain_scroll()
                .a11y_label(self.t("a11y.scroll_board_trace_modal"))
                .flex_1()
                .min_h_0()
                .w_full()
                .viewport_style(|view| {
                    view.px(px(24.)).pt(px(12.)).pb(px(4.)).flex().flex_col()
                })
                .child(timeline_body);

        let body = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(filter_bar)
            .child(theme::h_divider())
            .child(scroll_list);

        let weak_close = board.downgrade();
        theme::ModalShell::new("board-agent-trace-modal", trace_title)
            .size(theme::ModalSize::Large)
            .height(px(620.))
            .scrollable(false)
            .body_padding(px(0.))
            .debug_selector("board-agent-trace-modal")
            .header(custom_header)
            .close_button(self.t("ui.close"), move |_, _, cx| {
                let _ = weak_close.update(cx, |_, cx| {
                    cx.emit(BoardEvent::CloseModal);
                });
            })
            .body(body)
            .render(&self.theme, &self.ui, cx)
    }
}
