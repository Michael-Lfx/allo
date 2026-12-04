//! Band 1 Orchestration Tree stage: Lead/Router cards, finished-work collapse,
//! animated Bezier `OrchestrationEdgeColumn`, and stage legend.

use flowy_ui as theme;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, FontWeight, Rgba, Role, div,
    prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

use super::AgentVisualState;
use crate::board::charts::{EdgeTone, OrchestrationEdgeColumn};
use crate::board::context_report::{
    AgentContextReport, context_pressure_color,
};
use crate::board::state::ROUTER_AGENT_ID;
use crate::panel::StudioPanel;
use crate::ports::{AgentPersonaRole, ChildWorkDelegation, SessionBoardGroup};

impl StudioPanel {
    pub(super) fn render_orchestration_tree_stage(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        time: (u64, i32),
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let router_state = AgentVisualState::from_session(group);
        let router_pct = reports.first().map_or(0, |r| r.usage_pct);
        let router_selected = selected_id == ROUTER_AGENT_ID;
        let router_free = 100_u8.saturating_sub(router_pct);
        let hover_bg = self.theme.soft();
        let hover_bd = self.theme.control_border_hover();
        let router_speech = self.format_agent_speech(
            &group.router_activity,
            &self.t(router_state.label_key()),
        );

        if works.is_empty() {
            let trace_sid = group.session_id.clone();
            let trace_title = self.t("board.lead_assistant_name");
            let quick_trace = theme::IconButton::new(
                "board-topo-trace-router-direct",
                self.t("board.action_view_trace"),
                theme::icons::list().size(px(13.)),
            )
            .framed()
            .extent(px(24.))
            .variant(theme::ControlVariant::Ghost)
            .render(
                &self.theme,
                cx.listener(move |panel, _, _, cx| {
                    panel.board_state.select_agent(ROUTER_AGENT_ID.to_owned());
                    panel.open_board_agent_trace(
                        ROUTER_AGENT_ID.to_owned(),
                        trace_sid.clone(),
                        trace_title.clone(),
                        AgentPersonaRole::Lead,
                        cx,
                    );
                }),
            );

            let direct_body = theme::interactive(
                "topo-node-router-direct",
                self.t("board.router_direct_title"),
                &self.theme,
            )
            .flex_1()
            .min_w_0()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(self.render_persona_avatar(
                        AgentPersonaRole::Lead,
                        group.router_activity.action,
                        34.0,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(self.theme.ink())
                                            .child(crate::selectable::label(
                                                self.t(
                                                    "board.lead_assistant_name",
                                                ),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(self.theme.radius_pill())
                                            .bg(router_state
                                                .soft_bg(self.theme))
                                            .text_size(px(10.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(
                                                router_state
                                                    .pill_fg(self.theme),
                                            )
                                            .child(
                                                crate::selectable::label(
                                                    self.t(router_state
                                                        .label_key()),
                                                ),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(
                                        self.t("board.router_no_works"),
                                    )),
                            ),
                    ),
            )
            .child(
                self.render_stage_stepper(group.router_activity.stages, false),
            )
            .child(
                div()
                    .id("board-router-speech")
                    .debug_selector(|| "board-router-speech".to_owned())
                    .role(Role::Status)
                    .aria_label(router_speech.clone())
                    .w_full()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(self.theme.ink())
                    .child(router_speech)
                    .test_support(),
            )
            .child(self.render_node_context_bar(router_pct, router_free))
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.board_state.select_agent(ROUTER_AGENT_ID.to_owned());
                cx.notify();
            }));

            let direct_card = div()
                .w_full()
                .max_w(px(460.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(if router_selected {
                    self.theme.ink()
                } else {
                    router_state.border_color(self.theme)
                })
                .bg(self.theme.card())
                .hover(move |s| s.bg(hover_bg).border_color(hover_bd))
                .overflow_hidden()
                .flex()
                .items_start()
                .child(direct_body)
                .child(
                    div()
                        .flex_none()
                        .pt(px(12.))
                        .pr(px(12.))
                        .child(quick_trace),
                );

            return div()
                .w_full()
                .py(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .child(direct_card)
                .into_any_element();
        }

        // Collapse finished works when active works exist AND finished >= 3,
        // keeping the currently selected agent ALWAYS visible without ever
        // emitting a "Show 0 more" toggle.
        let is_worker_active = |w: &&ChildWorkDelegation| {
            matches!(
                AgentVisualState::from_worker(w),
                AgentVisualState::Error
                    | AgentVisualState::Decision
                    | AgentVisualState::Running
            )
        };
        let active_count = works.iter().filter(|w| is_worker_active(w)).count();
        let finished_count = works.len().saturating_sub(active_count);
        let can_collapse_finished = active_count > 0 && finished_count >= 3;
        let selected_is_finished = works
            .iter()
            .any(|w| w.session_id == selected_id && !is_worker_active(w));
        let extra_finished_quota: usize =
            if selected_is_finished { 1 } else { 2 };
        let visible_works: Vec<&ChildWorkDelegation> = if can_collapse_finished
            && !self.board_state.finished_works_expanded
        {
            let mut shown_finished = 0_usize;
            works
                .iter()
                .copied()
                .filter(|w| {
                    if is_worker_active(w) || w.session_id == selected_id {
                        true
                    } else if shown_finished < extra_finished_quota {
                        shown_finished += 1;
                        true
                    } else {
                        false
                    }
                })
                .collect()
        } else {
            works.to_vec()
        };
        let hidden_finished_count =
            works.len().saturating_sub(visible_works.len());

        let router_trace_sid = group.session_id.clone();
        let router_trace_title = self.t("board.lead_assistant_name");
        let router_quick_trace = theme::IconButton::new(
            "board-topo-trace-router",
            self.t("board.action_view_trace"),
            theme::icons::list().size(px(12.)),
        )
        .framed()
        .extent(px(22.))
        .variant(theme::ControlVariant::Ghost)
        .render(
            &self.theme,
            cx.listener(move |panel, _, _, cx| {
                panel.board_state.select_agent(ROUTER_AGENT_ID.to_owned());
                panel.open_board_agent_trace(
                    ROUTER_AGENT_ID.to_owned(),
                    router_trace_sid.clone(),
                    router_trace_title.clone(),
                    AgentPersonaRole::Lead,
                    cx,
                );
            }),
        );

        let router_body = theme::interactive(
            "topo-node-router",
            self.t("board.router_agent_label"),
            &self.theme,
        )
        .flex_1()
        .min_w_0()
        .p(px(12.))
        .pr(px(4.))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(self.render_persona_avatar(
                    AgentPersonaRole::Lead,
                    group.router_activity.action,
                    28.0,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(self.theme.ink())
                                .child(crate::selectable::label(
                                    self.t("board.lead_assistant_name"),
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(router_state.pill_fg(self.theme))
                                .child(crate::selectable::label(
                                    self.t(router_state.label_key()),
                                )),
                        ),
                ),
        )
        .child(self.render_stage_stepper(group.router_activity.stages, true))
        .child(
            div()
                .id("board-router-speech")
                .debug_selector(|| "board-router-speech".to_owned())
                .role(Role::Status)
                .aria_label(router_speech.clone())
                .w_full()
                .px(px(7.))
                .py(px(4.))
                .rounded(px(6.))
                .bg(self.theme.canvas())
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(px(10.5))
                .text_color(self.theme.muted())
                .child(router_speech)
                .test_support(),
        )
        .child(self.render_node_context_bar(router_pct, router_free))
        .child(
            div()
                .text_size(px(10.))
                .text_color(self.theme.muted())
                .child(crate::selectable::label(self.tf(
                    "board.topo_works_count",
                    &[("count", &works.len().to_string())],
                ))),
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.board_state.select_agent(ROUTER_AGENT_ID.to_owned());
            cx.notify();
        }));

        let router_card = div()
            .w(px(224.))
            .flex_none()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(if router_selected {
                self.theme.ink()
            } else {
                router_state.border_color(self.theme)
            })
            .bg(self.theme.card())
            .hover(move |s| s.bg(hover_bg).border_color(hover_bd))
            .overflow_hidden()
            .flex()
            .items_start()
            .child(router_body)
            .child(
                div()
                    .flex_none()
                    .pt(px(10.))
                    .pr(px(8.))
                    .child(router_quick_trace),
            );

        let edge_tones: Vec<EdgeTone> = visible_works
            .iter()
            .map(|w| AgentVisualState::from_worker(w).edge_tone())
            .collect();
        let selected_work_idx = visible_works
            .iter()
            .position(|w| w.session_id == selected_id);
        let has_active_edge = edge_tones
            .iter()
            .any(|t| matches!(t, EdgeTone::Running | EdgeTone::Decision));
        let reduced =
            self.theme.motion_policy() == theme::MotionPolicy::Reduced;
        let edge_col_theme = self.theme;
        let edge_column_inner: AnyElement = if has_active_edge && !reduced {
            let tones_anim = edge_tones;
            div()
                .w(px(44.))
                .flex_1()
                .flex()
                .flex_col()
                .with_animation(
                    "board-topo-edges-pulse",
                    Animation::new(crate::motion::RING_PULSE).repeat(),
                    move |el, delta| {
                        let pulse = (delta * std::f32::consts::TAU)
                            .sin()
                            .mul_add(0.22, 0.72);
                        el.child(
                            OrchestrationEdgeColumn::new(
                                tones_anim.clone(),
                                edge_col_theme,
                                pulse,
                            )
                            .selected_index(selected_work_idx)
                            .bead_progress(Some(delta)),
                        )
                    },
                )
                .into_any_element()
        } else {
            OrchestrationEdgeColumn::new(edge_tones, edge_col_theme, 0.9)
                .selected_index(selected_work_idx)
                .bead_progress(None)
                .into_any_element()
        };
        let edge_column = div()
            .id("board-topo-edge-column")
            .debug_selector(|| "board-topo-edge-column".to_owned())
            .w(px(44.))
            .flex_none()
            .flex()
            .flex_col()
            .child(edge_column_inner);

        let mut work_rows =
            div().flex_1().min_w_0().flex().flex_col().gap(px(8.));
        for (idx, worker) in visible_works.iter().enumerate() {
            work_rows = work_rows.child(self.render_orchestration_work_row(
                idx,
                worker,
                reports,
                selected_id,
                time,
                cx,
            ));
        }

        let graph_row = div()
            .w_full()
            .flex()
            .flex_row()
            .items_stretch()
            .child(div().flex_none().flex().items_center().child(router_card))
            .child(edge_column)
            .child(work_rows);

        let collapse_row: Option<AnyElement> = if can_collapse_finished
            && (self.board_state.finished_works_expanded
                || hidden_finished_count > 0)
        {
            let expanded = self.board_state.finished_works_expanded;
            let toggle_label = if expanded {
                self.t("board.topo_hide_finished")
            } else {
                self.tf(
                    "board.topo_show_finished",
                    &[("count", &hidden_finished_count.to_string())],
                )
            };
            Some(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(
                        theme::Button::new(
                            "board-topo-toggle-finished",
                            toggle_label,
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .icon(
                            (if expanded {
                                theme::icons::chevron_up()
                            } else {
                                theme::icons::chevron_down()
                            })
                            .size(px(12.)),
                        )
                        .render(
                            &self.theme,
                            cx.listener(|panel, _, _, cx| {
                                panel.board_state.finished_works_expanded =
                                    !panel.board_state.finished_works_expanded;
                                cx.notify();
                            }),
                        ),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        let legend = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .text_size(px(10.5))
            .text_color(self.theme.muted())
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(self.legend_dot_item(
                        self.theme.viz_blue(),
                        self.t("board.state_running"),
                    ))
                    .child(self.legend_dot_item(
                        self.theme.status_attention(),
                        self.t("board.state_decision"),
                    ))
                    .child(self.legend_dot_item(
                        self.theme.danger(),
                        self.t("board.state_error"),
                    ))
                    .child(self.legend_dot_item(
                        self.theme.status_verified(),
                        self.t("board.state_done"),
                    )),
            )
            .child(div().text_color(self.theme.viz_teal_ink()).child(
                crate::selectable::label(self.t("board.topo_legend_note")),
            ));

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(graph_row)
            .when_some(collapse_row, gpui::ParentElement::child)
            .child(legend)
            .into_any_element()
    }

    fn render_node_context_bar(&self, pct: u8, free_pct: u8) -> AnyElement {
        let color = context_pressure_color(pct, self.theme);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(9.5))
                    .child(div().text_color(self.theme.muted()).child(
                        crate::selectable::label(
                            self.t("board.ctx_short_label"),
                        ),
                    ))
                    .child(div().text_color(self.theme.ink()).child(
                        crate::selectable::label(self.tf(
                            "board.ctx_pct_and_free",
                            &[
                                ("used", &pct.to_string()),
                                ("free", &free_pct.to_string()),
                            ],
                        )),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.line())
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative((f32::from(pct)) / 100.0))
                            .rounded(self.theme.radius_pill())
                            .bg(color),
                    ),
            )
            .into_any_element()
    }

    fn legend_dot_item(&self, color: Rgba, label: String) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .size(px(7.))
                    .rounded(self.theme.radius_pill())
                    .bg(color),
            )
            .child(crate::selectable::label(label))
            .into_any_element()
    }
}
