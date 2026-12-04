//! Single child Work node row inside the Orchestration Tree stage,
//! including persona avatar, stage stepper, clamped speech, context meter,
//! and provenance/error/decision output chips.

use flowy_agent::WorkAccessMode;
use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::AgentVisualState;
use crate::board::context_report::{
    AgentContextReport, context_pressure_color,
};
use crate::board::persona_role_label_key;
use crate::panel::StudioPanel;
use crate::ports::ChildWorkDelegation;

impl StudioPanel {
    pub(super) fn render_orchestration_work_row(
        &self,
        idx: usize,
        worker: &ChildWorkDelegation,
        reports: &[AgentContextReport],
        selected_id: &str,
        time: (u64, i32),
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let hover_bg = self.theme.soft();
        let hover_bd = self.theme.control_border_hover();
        let reduced =
            self.theme.motion_policy() == theme::MotionPolicy::Reduced;
        let st = AgentVisualState::from_worker(worker);
        let is_sel = selected_id == worker.session_id;
        let pct = reports
            .iter()
            .find(|r| r.agent_id == worker.session_id)
            .map_or(0, |r| r.usage_pct);
        let ctx_color = context_pressure_color(pct, self.theme);
        let wid_select = worker.session_id.clone();
        let role = worker.live_activity.role;
        let role_label = self.t(persona_role_label_key(role));
        let speech = self
            .format_agent_speech(&worker.live_activity, &worker.status_hint);

        let trace_wid = worker.session_id.clone();
        let trace_title = worker.title.clone();
        let quick_trace = theme::IconButton::new(
            ("board-topo-trace-work", idx as u64),
            self.t("board.action_view_trace"),
            theme::icons::list().size(px(12.)),
        )
        .framed()
        .extent(px(22.))
        .variant(theme::ControlVariant::Ghost)
        .render(
            &self.theme,
            cx.listener(move |panel, _, _, cx| {
                panel.board_state.select_agent(trace_wid.clone());
                panel.open_board_agent_trace(
                    trace_wid.clone(),
                    trace_wid.clone(),
                    trace_title.clone(),
                    role,
                    cx,
                );
            }),
        );

        let mode_label = match worker.access_mode {
            WorkAccessMode::ReadOnly => self.t("board.badge_readonly"),
            WorkAccessMode::ReadWrite => self.t("board.badge_readwrite"),
        };
        let tool_calls = worker.live_activity.tool_call_count;
        let deliv_n = worker.deliverable_count;
        let work_rel =
            self.format_relative_time(worker.updated_at, time.0, time.1);

        let node_body = theme::interactive(
            ("topo-node-work", idx as u64),
            worker.title.clone(),
            &self.theme,
        )
        .flex_1()
        .min_w_0()
        .pl(px(10.))
        .pr(px(4.))
        .py(px(8.))
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.render_persona_avatar(
                            role,
                            worker.live_activity.action,
                            26.0,
                        ))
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
                                .child(worker.title.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(self.theme.radius_pill())
                                .border_1()
                                .border_color(self.theme.hairline())
                                .bg(self.theme.canvas())
                                .text_size(px(9.5))
                                .text_color(self.theme.muted())
                                .child(role_label),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(st.pill_fg(self.theme))
                        .child(crate::selectable::label(
                            self.t(st.label_key()),
                        )),
                ),
        )
        .child(self.render_stage_stepper(worker.live_activity.stages, false))
        .child(
            // Strictly clamped to 1 line so all Work cards share uniform
            // height and align cleanly with OrchestrationEdgeColumn curves.
            div()
                .w_full()
                .px(px(7.))
                .py(px(3.))
                .rounded(px(6.))
                .bg(self.theme.canvas())
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(px(10.5))
                .text_color(self.theme.muted())
                .child(speech),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(self.theme.radius_pill())
                                .border_1()
                                .border_color(self.theme.hairline())
                                .bg(self.theme.canvas())
                                .text_size(px(9.5))
                                .text_color(self.theme.muted())
                                .child(mode_label),
                        )
                        .when(tool_calls > 0, |meta| {
                            meta.child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(self.tf(
                                        "board.model_calls_total",
                                        &[("count", &tool_calls.to_string())],
                                    ))),
                            )
                        })
                        .when(deliv_n > 0, |meta| {
                            meta.child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(self.tf(
                                        "board.deliverable_count_unit",
                                        &[("count", &deliv_n.to_string())],
                                    ))),
                            )
                        })
                        .when(!work_rel.is_empty(), |meta| {
                            meta.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_size(px(10.))
                                    .text_color(self.theme.muted())
                                    .child(work_rel),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            div()
                                .w(px(64.))
                                .h(px(5.))
                                .rounded(self.theme.radius_pill())
                                .bg(self.theme.line())
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(
                                            (f32::from(pct)) / 100.0,
                                        ))
                                        .rounded(self.theme.radius_pill())
                                        .bg(ctx_color),
                                ),
                        )
                        .child(
                            div()
                                .w(px(28.))
                                .flex_none()
                                .text_right()
                                .text_size(px(9.5))
                                .text_color(self.theme.muted())
                                .child(crate::selectable::label(format!(
                                    "{pct}%"
                                ))),
                        ),
                ),
        )
        .on_click(cx.listener(move |panel, _, _, cx| {
            panel.board_state.select_agent(wid_select.clone());
            cx.notify();
        }));

        let node = div()
            .flex_1()
            .min_w_0()
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(if is_sel {
                self.theme.ink()
            } else if matches!(st, AgentVisualState::Running) && !reduced {
                self.theme.viz_blue()
            } else {
                st.border_color(self.theme)
            })
            .bg(self.theme.card())
            .hover(move |s| s.bg(hover_bg).border_color(hover_bd))
            .overflow_hidden()
            .flex()
            .items_start()
            .child(node_body)
            .child(div().flex_none().pt(px(8.)).pr(px(8.)).child(quick_trace));

        let prov_warns = worker.live_activity.provenance_warning_count;
        let output_chip: Option<AnyElement> = if st == AgentVisualState::Error {
            let wid_err = worker.session_id.clone();
            Some(
                theme::interactive(
                    ("topo-err", idx as u64),
                    self.t("board.topo_interrupted"),
                    &self.theme,
                )
                .w(px(124.))
                .flex_none()
                .px(px(8.))
                .py(px(6.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(self.theme.danger().opacity(0.45))
                .bg(self.theme.viz_danger_bg())
                .hover(move |s| s.bg(hover_bg).border_color(hover_bd))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(self.theme.danger())
                        .child(crate::selectable::label(
                            self.t("board.topo_interrupted"),
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(9.5))
                        .text_color(self.theme.muted())
                        .child(
                            worker
                                .primary_error_code
                                .clone()
                                .unwrap_or_else(|| self.t("board.state_error")),
                        ),
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.board_state.select_agent(wid_err.clone());
                    cx.notify();
                }))
                .into_any_element(),
            )
        } else if st == AgentVisualState::Decision {
            let chip_title = worker
                .primary_deliverable_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(worker.status_hint.as_str())
                .to_owned();
            let sub_label = if prov_warns > 0 {
                self.tf(
                    "board.provenance_warn_n",
                    &[("count", &prov_warns.to_string())],
                )
            } else {
                self.t("board.state_decision")
            };
            let wid_dec = worker.session_id.clone();
            Some(
                theme::interactive(
                    ("topo-out", idx as u64),
                    chip_title.clone(),
                    &self.theme,
                )
                .w(px(124.))
                .flex_none()
                .px(px(8.))
                .py(px(6.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(self.theme.viz_warn().opacity(0.5))
                .bg(self.theme.viz_warn_bg())
                .hover(move |s| s.bg(hover_bg).border_color(hover_bd))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(self.theme.ink())
                        .child(chip_title),
                )
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.viz_warn_ink())
                        .child(sub_label),
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.board_state.select_agent(wid_dec.clone());
                    cx.notify();
                }))
                .into_any_element(),
            )
        } else if st == AgentVisualState::Done
            && let Some(name) = worker.primary_deliverable_name.as_deref()
        {
            let has_prov_warn = prov_warns > 0;
            let (o_bg, o_fg, o_border, sub_label) = if has_prov_warn {
                (
                    self.theme.viz_warn_bg(),
                    self.theme.viz_warn_ink(),
                    self.theme.viz_warn().opacity(0.5),
                    self.tf(
                        "board.provenance_warn_n",
                        &[("count", &prov_warns.to_string())],
                    ),
                )
            } else {
                (
                    self.theme.viz_green_bg(),
                    self.theme.viz_green_ink(),
                    self.theme.viz_green().opacity(0.45),
                    self.t("verify.card.passed"),
                )
            };
            let wid_out = worker.session_id.clone();
            Some(
                theme::interactive(
                    ("topo-out", idx as u64),
                    name.to_owned(),
                    &self.theme,
                )
                .w(px(124.))
                .flex_none()
                .px(px(8.))
                .py(px(6.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(o_border)
                .bg(o_bg)
                .hover(move |s| s.bg(hover_bg).border_color(hover_bd))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(self.theme.ink())
                        .child(crate::selectable::label(name.to_owned())),
                )
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(o_fg)
                        .child(sub_label),
                )
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.board_state.select_agent(wid_out.clone());
                    cx.notify();
                }))
                .into_any_element(),
            )
        } else {
            None
        };

        let row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(node)
            .when_some(output_chip, |r, chip| {
                r.child(
                    div()
                        .w(px(12.))
                        .h(px(1.5))
                        .flex_none()
                        .bg(self.theme.control_border()),
                )
                .child(chip)
            });
        row.into_any_element()
    }
}
