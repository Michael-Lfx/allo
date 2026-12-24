//! Band 1 Gantt Timeline stage: relative span computation and per-agent
//! interactive Gantt swimlane rows.

use flowy_studio_ports::{
    ChildWorkDelegation, SessionBoardGroup, normalize_epoch_ms,
};
use flowy_ui as theme;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::AgentVisualState;
use crate::context_report::{AgentContextReport, context_pressure_color};
use crate::state::ROUTER_AGENT_ID;
use crate::view::BoardView;

impl BoardView {
    pub(super) fn render_gantt_chart_stage(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        // Compute relative horizontal spans across Router + Child Works from real updated_at timestamps.
        let mut min_ts = normalize_epoch_ms(group.updated_at);
        let mut max_ts = min_ts;
        for w in works {
            let ts = normalize_epoch_ms(w.updated_at);
            if ts > 0 {
                if min_ts == 0 || ts < min_ts {
                    min_ts = ts;
                }
                if ts > max_ts {
                    max_ts = ts;
                }
            }
        }
        let span = max_ts.saturating_sub(min_ts).max(1);

        let axis =
            div()
                .w_full()
                .pb(px(4.))
                .flex()
                .items_center()
                .gap(px(10.))
                .text_size(flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE)
                .text_color(self.theme.muted())
                .child(div().w(px(140.)).flex_none().child(selectable::label(
                    self.t("board.gantt_lane_header"),
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child("0%")
                        .child("25%")
                        .child("50%")
                        .child("75%")
                        .child(selectable::label(self.t("board.gantt_now"))),
                );

        let mut rows = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(axis)
            .child(theme::h_divider());

        // Router swimlane
        let router_state = AgentVisualState::from_session(group);
        let router_pct = reports.first().map_or(0, |r| r.usage_pct);
        rows = rows.child(self.render_gantt_swimlane(
            0,
            ROUTER_AGENT_ID.to_owned(),
            self.t("board.router_agent_label"),
            router_state,
            router_pct,
            0.0,
            0.94,
            self.t(router_state.label_key()),
            selected_id == ROUTER_AGENT_ID,
            cx,
        ));

        let total_w = works.len().max(1);
        for (idx, worker) in works.iter().enumerate() {
            let st = AgentVisualState::from_worker(worker);
            let pct = reports
                .iter()
                .find(|r| r.agent_id == worker.session_id)
                .map_or(0, |r| r.usage_pct);
            let ts = normalize_epoch_ms(worker.updated_at);
            let end_ratio = if ts > 0 && max_ts > min_ts {
                let rel = (ts.saturating_sub(min_ts) as f32) / (span as f32);
                rel.mul_add(0.66, 0.28).clamp(0.32, 0.94)
            } else {
                let frac = ((idx + 1) as f32) / (total_w as f32);
                frac.mul_add(0.50, 0.42).clamp(0.42, 0.94)
            };
            let start_ratio =
                (idx as f32).mul_add(0.08, 0.08).min(end_ratio - 0.18);
            rows = rows.child(self.render_gantt_swimlane(
                idx + 1,
                worker.session_id.clone(),
                worker.title.clone(),
                st,
                pct,
                start_ratio.max(0.0),
                (end_ratio - start_ratio).clamp(0.18, 0.94),
                worker.status_hint.clone(),
                selected_id == worker.session_id,
                cx,
            ));
        }

        rows.into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "renders one self-contained gantt swimlane row"
    )]
    fn render_gantt_swimlane(
        &self,
        idx: usize,
        agent_id: String,
        label: String,
        state: AgentVisualState,
        ctx_pct: u8,
        start_ratio: f32,
        width_ratio: f32,
        phase_label: String,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let ctx_color = context_pressure_color(ctx_pct, self.theme);
        let left_pct = start_ratio.clamp(0.0, 0.80);
        let bar_pct = width_ratio.clamp(0.16, 1.0 - left_pct);
        let right_pct = (1.0 - left_pct - bar_pct).max(0.0);

        let hover_bg = self.theme.hover_bg();
        let hover_bd = self.theme.control_border_hover();
        theme::interactive(
            ("board-gantt-row", idx as u64),
            label.clone(),
            &self.theme,
        )
        .w_full()
        .px(px(6.))
        .py(px(5.))
        .rounded(self.theme.radius_control())
        .border_1()
        .border_color(if selected {
            self.theme.selected_ink()
        } else {
            self.theme.hairline().opacity(0.)
        })
        .bg(if selected {
            self.theme.selected_bg()
        } else {
            self.theme.card().opacity(0.)
        })
        .when(!selected, move |row| {
            row.hover(move |s| s.bg(hover_bg).border_color(hover_bd))
        })
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .w(px(140.))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            div()
                                .size(px(6.))
                                .flex_none()
                                .rounded(self.theme.radius_pill())
                                .bg(state.dot_color(self.theme)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(self.theme.caption_size())
                                .font_weight(if selected {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(self.theme.ink())
                                .child(selectable::label(label)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE)
                                .text_color(self.theme.muted())
                                .child(selectable::label(format!(
                                    "{ctx_pct}%"
                                ))),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(4.))
                        .rounded(self.theme.radius_pill())
                        .bg(self.theme.card())
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative((f32::from(ctx_pct)) / 100.0))
                                .rounded(self.theme.radius_pill())
                                .bg(ctx_color),
                        ),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(24.))
                .rounded(px(6.))
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.card())
                .relative()
                .flex()
                .items_center()
                .px(px(2.))
                .child(
                    // 25% / 50% / 75% vertical reference grid + live "Now" line
                    div()
                        .size_full()
                        .absolute()
                        .top_0()
                        .left_0()
                        .flex()
                        .flex_row()
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .border_r_1()
                                .border_color(self.theme.hairline()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .border_r_1()
                                .border_color(self.theme.hairline()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .border_r_1()
                                .border_color(self.theme.hairline()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h_full()
                                .flex()
                                .justify_end()
                                .pr(px(4.))
                                .child(
                                    div()
                                        .w(px(1.5))
                                        .h_full()
                                        .bg(self.theme.viz_blue().opacity(0.6)),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(18.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(div().w(gpui::relative(left_pct)))
                        .child(
                            div()
                                .w(gpui::relative(bar_pct))
                                .h_full()
                                .px(px(6.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(state.border_color(self.theme))
                                .bg(state.soft_bg(self.theme))
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_size(flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE)
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(state.pill_fg(self.theme))
                                        .child(phase_label),
                                ),
                        )
                        .child(div().w(gpui::relative(right_pct))),
                ),
        )
        .on_click(cx.listener(move |board, _, _, cx| {
            board.board_state.select_agent(agent_id.clone());
            cx.notify();
        }))
        .into_any_element()
    }
}
