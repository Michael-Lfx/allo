//! Band 3 (left) of Single-Session Board: All-Agent Context Water-Level
//! comparison card with synchronized agent selection.

use flowy_studio_ports::{ChildWorkDelegation, SessionBoardGroup};
use flowy_ui as theme;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::AgentVisualState;
use crate::context_report::{
    AgentContextReport, context_pressure_color, format_tokens_with_accuracy,
};
use crate::view::BoardView;

impl BoardView {
    // -----------------------------------------------------------------------
    // Band 3 Left (1:1 Top-Edge Flush): All-Agent Context Water-Level Compare
    // -----------------------------------------------------------------------

    pub(super) fn render_agent_context_compare_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let router_state = AgentVisualState::from_session(group);
        let mut rows = div().w_full().flex().flex_col().gap(px(6.));

        for (idx, rep) in reports.iter().enumerate() {
            let is_active = rep.agent_id == selected_id;
            let dot_col = if rep.is_router {
                router_state.dot_color(self.theme)
            } else {
                works
                    .iter()
                    .find(|w| w.session_id == rep.agent_id)
                    .map_or_else(
                        || self.theme.muted(),
                        |w| {
                            AgentVisualState::from_worker(w)
                                .dot_color(self.theme)
                        },
                    )
            };
            let bar_col = context_pressure_color(rep.usage_pct, self.theme);
            let aid = rep.agent_id.clone();
            let usage_label = format!(
                "{} ({}%)",
                format_tokens_with_accuracy(rep.used_tokens, rep.accuracy),
                rep.usage_pct
            );
            let usage_color = if rep.usage_pct >= 80 {
                self.theme.danger()
            } else if rep.usage_pct >= 60 {
                self.theme.status_attention()
            } else {
                self.theme.muted()
            };

            let row_hover_bg = self.theme.hover_bg();
            let row_hover_bd = self.theme.control_border_hover();
            rows = rows.child(
                theme::interactive(
                    ("board-ctx-compare-row", idx as u64),
                    rep.label.clone(),
                    &self.theme,
                )
                .w_full()
                .px(px(8.))
                .py(px(7.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if is_active {
                    self.theme.selected_ink()
                } else {
                    self.theme.hairline().opacity(0.)
                })
                .bg(if is_active {
                    self.theme.selected_bg()
                } else {
                    self.theme.card().opacity(0.)
                })
                .when(!is_active, move |row| {
                    row.hover(move |s| {
                        s.bg(row_hover_bg).border_color(row_hover_bd)
                    })
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(124.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .size(px(6.))
                                .flex_none()
                                .rounded(self.theme.radius_pill())
                                .bg(dot_col),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(self.theme.caption_size())
                                .font_weight(if is_active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(self.theme.ink())
                                .child(rep.short_label.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(7.))
                        .rounded(self.theme.radius_pill())
                        .bg(self.theme.line())
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(
                                    (f32::from(rep.usage_pct)) / 100.0,
                                ))
                                .rounded(self.theme.radius_pill())
                                .bg(bar_col),
                        ),
                )
                .child(
                    div()
                        .w(px(90.))
                        .flex_none()
                        .text_right()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(self.theme.caption_size())
                        .text_color(usage_color)
                        .child(usage_label),
                )
                .on_click(cx.listener(
                    move |board, _, _, cx| {
                        board.board_state.select_agent(aid.clone());
                        cx.notify();
                    },
                )),
            );
        }

        theme::PanelCard::new(self.t("board.ctx_compare_title"))
            .trailing(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(selectable::label(self.t("board.ctx_compare_hint"))),
            )
            .h_full()
            .justify_start()
            .child(rows)
            .into_any_element()
    }
}
