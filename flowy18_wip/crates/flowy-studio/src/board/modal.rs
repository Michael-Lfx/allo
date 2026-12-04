//! Window-root `ModalShell` modals owned by the Progress Board:
//! - [`BoardModal::AgentTrace`] (`ModalSize::Large`, sticky filter bar + `.contain_scroll()` list)
//! - [`BoardModal::ContextDetail`] (`ModalSize::Medium`, scrollable full 5-category context breakdown)

use flowy_ui as theme;
use gpui::{
    AnyElement, App, ClipboardItem, Entity, FontWeight, IntoElement, div,
    prelude::*, px,
};

use crate::board::context_report::{
    ContextCategoryKind, context_pressure_color, format_tokens_compact,
    format_window_k,
};
use crate::board::persona_role_label_key;
use crate::board::state::{BoardModal, ROUTER_AGENT_ID};
use crate::board::trace_panel::TraceFilter;
use crate::panel::{StudioPanel, StudioSurface};
use crate::ports::{
    AgentActionKind, AgentPersonaRole, RedactedTraceEntry, TraceLevel,
    format_traces_jsonl,
};

const TRACE_MODAL_MAX_ITEMS: usize = 200;

impl StudioPanel {
    /// Renders the active Progress Board modal (`AgentTrace` or `ContextDetail`)
    /// at the window root via `flowy_ui::ModalShell`, or `None` when closed.
    #[must_use]
    pub fn board_modal_layer(
        &self,
        studio: &Entity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        if self.surface != StudioSurface::Board {
            return None;
        }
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
                studio,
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
                studio,
                cx,
            )),
        }
    }

    fn render_context_detail_modal(
        &self,
        agent_id: &str,
        session_id: &str,
        focus_category: ContextCategoryKind,
        studio: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let group = self
            .board_snapshot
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
                            .text_size(px(15.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(agent_title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(self.theme.radius_pill())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .bg(self.theme.soft())
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.muted())
                            .child(role_label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.5))
                            .text_color(self.theme.muted())
                            .child(modal_title.clone()),
                    ),
            );

        let mut body = div().w_full().flex().flex_col().gap(px(10.));
        if let Some(rep) = report {
            let free_tokens =
                rep.context_window_tokens.saturating_sub(rep.used_tokens);
            let window_k = format_window_k(rep.context_window_tokens);
            let usage_summary = self.tf(
                "board.ctx_usage_summary",
                &[
                    ("used", &format_tokens_compact(rep.used_tokens)),
                    ("free", &format_tokens_compact(free_tokens)),
                    ("window", &window_k),
                ],
            );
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
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pressure_col)
                                    .child(crate::selectable::label(format!(
                                        "{}%",
                                        rep.usage_pct
                                    ))),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(self.tf(
                                        "board.ctx_isolated_window",
                                        &[("window", &window_k)],
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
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
                let cat_color = cat.kind.color(self.theme);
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
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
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
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(format_tokens_compact(cat.tokens)),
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
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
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
                                .text_size(px(11.5))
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
                                        .child(format_tokens_compact(
                                            *item_tok,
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
                        .child(theme::h_divider(&self.theme))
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
                    .text_size(px(12.))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("board.ctx_category_empty"),
                    )),
            );
        }

        let weak_close_x = studio.downgrade();
        let weak_close_footer = studio.downgrade();
        let close_footer_btn =
            theme::Button::new("board-modal-close-context", self.t("ui.close"))
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .render(&self.theme, move |_, _, cx| {
                    let _ = weak_close_footer.update(cx, |panel, cx| {
                        panel.close_board_modal(cx);
                    });
                });

        theme::ModalShell::new("board-context-detail-modal", modal_title)
            .size(theme::ModalSize::Medium)
            .body_max_height(px(540.))
            .scrollable(true)
            .scroll_a11y_label(self.t("a11y.scroll_board_context_detail"))
            .debug_selector("board-context-detail-modal")
            .header(custom_header)
            .close_button(self.t("ui.close"), move |_, _, cx| {
                let _ = weak_close_x.update(cx, |panel, cx| {
                    panel.close_board_modal(cx);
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
        studio: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let entries: &[RedactedTraceEntry] = self
            .cached_trace
            .as_ref()
            .filter(|(cached_sid, _)| cached_sid == session_id)
            .map_or(&[], |(_, rows)| rows.as_slice());
        let all_count = entries.len();
        let warn_count = entries
            .iter()
            .filter(|entry| {
                matches!(entry.level, TraceLevel::Warn | TraceLevel::Error)
            })
            .count();
        let filtered: Vec<&RedactedTraceEntry> = entries
            .iter()
            .filter(|entry| match self.trace_filter {
                TraceFilter::All => true,
                TraceFilter::WarnAndError => {
                    matches!(entry.level, TraceLevel::Warn | TraceLevel::Error)
                }
            })
            .collect();

        let live_action = self.active_board_session_group().map_or(
            AgentActionKind::Idle,
            |group| {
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
            },
        );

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
                            .text_size(px(15.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(title_display)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(self.theme.radius_pill())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .bg(self.theme.soft())
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.muted())
                            .child(role_label),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.5))
                            .text_color(self.theme.muted())
                            .child(trace_title.clone()),
                    ),
            );

        let all_pill = self.render_modal_trace_filter_pill(
            TraceFilter::All,
            self.tf(
                "board.trace_filter_all_count",
                &[("count", &all_count.to_string())],
            ),
            studio,
        );
        let warn_pill = self.render_modal_trace_filter_pill(
            TraceFilter::WarnAndError,
            self.tf(
                "board.trace_filter_warn_count",
                &[("count", &warn_count.to_string())],
            ),
            studio,
        );

        let copy_sid = session_id.to_owned();
        let weak_copy = studio.downgrade();
        let copy_btn = theme::Button::new(
            "board-modal-copy-jsonl",
            self.t("trace.copy_jsonl"),
        )
        .variant(theme::ControlVariant::Secondary)
        .size(theme::ControlSize::Small)
        .icon(theme::icons::copy().size(px(13.)))
        .render(&self.theme, move |_, _, cx| {
            let _ = weak_copy.update(cx, |panel, cx| {
                let jsonl = panel
                    .cached_trace
                    .as_ref()
                    .filter(|(cached_sid, _)| cached_sid == &copy_sid)
                    .map_or_else(String::new, |(_, rows)| {
                        format_traces_jsonl(rows)
                    });
                cx.write_to_clipboard(ClipboardItem::new_string(jsonl));
                panel.emit_notice(Some("trace.copied"), cx);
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(all_pill)
                    .child(warn_pill),
            )
            .child(copy_btn);

        let mut list = div().w_full().flex().flex_col().gap(px(6.));
        if filtered.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .p(self.theme.space(16.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .text_size(px(12.5))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(self.t("trace.empty"))),
            );
        } else {
            for (idx, entry) in filtered
                .iter()
                .rev()
                .take(TRACE_MODAL_MAX_ITEMS)
                .enumerate()
            {
                list = list.child(self.render_trace_entry_row(idx, entry));
            }
            if filtered.len() > TRACE_MODAL_MAX_ITEMS {
                list = list.child(
                    div()
                        .w_full()
                        .pt(px(4.))
                        .text_size(px(11.))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(self.tf(
                            "board.trace_capped_hint",
                            &[
                                ("shown", &TRACE_MODAL_MAX_ITEMS.to_string()),
                                ("total", &filtered.len().to_string()),
                            ],
                        ))),
                );
            }
        }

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
                .child(list);

        let body = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(filter_bar)
            .child(theme::h_divider(&self.theme))
            .child(scroll_list);

        let weak_close = studio.downgrade();
        theme::ModalShell::new("board-agent-trace-modal", trace_title)
            .size(theme::ModalSize::Large)
            .height(px(620.))
            .scrollable(false)
            .body_padding(px(0.))
            .debug_selector("board-agent-trace-modal")
            .header(custom_header)
            .close_button(self.t("ui.close"), move |_, _, cx| {
                let _ = weak_close.update(cx, |panel, cx| {
                    panel.close_board_modal(cx);
                });
            })
            .body(body)
            .render(&self.theme, &self.ui, cx)
    }

    fn render_modal_trace_filter_pill(
        &self,
        filter: TraceFilter,
        label: String,
        studio: &Entity<Self>,
    ) -> AnyElement {
        let selected = self.trace_filter == filter;
        let weak = studio.downgrade();
        let hover_bg = self.theme.soft();
        let hover_border = self.theme.control_border_hover();
        let base = theme::interactive(
            match filter {
                TraceFilter::All => "board-modal-trace-filter-all",
                TraceFilter::WarnAndError => "board-modal-trace-filter-warn",
            },
            label.clone(),
            &self.theme,
        )
        .px(px(10.))
        .py(px(4.))
        .rounded(self.theme.radius_pill())
        .border_1()
        .border_color(if selected {
            self.theme.ink()
        } else {
            self.theme.control_border()
        })
        .bg(if selected {
            self.theme.ink()
        } else {
            self.theme.card()
        })
        .text_size(px(11.5))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if selected {
            self.theme.on_ink()
        } else {
            self.theme.ink()
        })
        .when(!selected, move |pill| {
            pill.hover(move |s| s.bg(hover_bg).border_color(hover_border))
        })
        .child(label)
        .on_click(move |_, _, cx| {
            let _ = weak.update(cx, |panel, cx| {
                panel.trace_filter = filter;
                cx.notify();
            });
        });
        base.into_any_element()
    }
}
