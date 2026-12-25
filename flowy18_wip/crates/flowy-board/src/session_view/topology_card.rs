//! Band 1 container of Single-Session Board: topology mode switch
//! (`OrchestrationTree` | `Gantt`) and live Lead mission banner.

use flowy_studio_ports::{
    AgentPersonaRole, ChildWorkDelegation, SessionBoardGroup,
};
use flowy_ui as theme;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::AgentVisualState;
use crate::context_report::AgentContextReport;
use crate::state::TopologyViewMode;
use crate::view::BoardView;

impl BoardView {
    // -----------------------------------------------------------------------
    // Band 1 (Full-Width, Natural Height): Execution Topology & Live Mission
    // -----------------------------------------------------------------------

    pub(super) fn render_pure_topology_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        time: (u64, i32),
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mode = self.board_state.topology_view;
        let seg =
            theme::SegmentedControl::new("board-topo-mode-seg", &self.theme)
                .option(
                    theme::SegmentedOption::new(
                        "topo-mode-tree",
                        self.t("board.topo_tab_tree"),
                    )
                    .selected(mode == TopologyViewMode::OrchestrationTree)
                    .on_click(cx.listener(
                        |board, _, _, cx| {
                            board.board_state.topology_view =
                                TopologyViewMode::OrchestrationTree;
                            cx.notify();
                        },
                    )),
                )
                .option(
                    theme::SegmentedOption::new(
                        "topo-mode-gantt",
                        self.t("board.topo_tab_gantt"),
                    )
                    .selected(mode == TopologyViewMode::Gantt)
                    .on_click(cx.listener(
                        |board, _, _, cx| {
                            board.board_state.topology_view =
                                TopologyViewMode::Gantt;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element();

        let rel_time =
            self.format_relative_time(group.updated_at, time.0, time.1);
        let mission_banner =
            self.render_lead_mission_banner(group, works, &rel_time);
        let visual = match mode {
            TopologyViewMode::OrchestrationTree => self
                .render_orchestration_tree_stage(
                    group,
                    works,
                    reports,
                    selected_id,
                    time,
                    cx,
                ),
            TopologyViewMode::Gantt => self.render_gantt_chart_stage(
                group,
                works,
                reports,
                selected_id,
                cx,
            ),
        };
        let intervention_strip =
            self.render_actionable_intervention_strip(group, works, cx);

        theme::PanelCard::new(self.t("board.topo_title"))
            .subtitle(self.t("board.topo_click_hint"))
            .trailing(seg)
            .child(mission_banner)
            .child(
                div()
                    .w_full()
                    .p(self.theme.space(12.))
                    .rounded(self.theme.radius_tile())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(visual),
            )
            .when_some(intervention_strip, gpui::ParentElement::child)
            .into_any_element()
    }

    fn render_lead_mission_banner(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        rel_time: &str,
    ) -> AnyElement {
        let err_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Error
            })
            .count();
        let dec_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Decision
            })
            .count();
        let run_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Running
            })
            .count();

        let (accent_bg, accent_border, accent_fg, mission_text) = if err_n > 0 {
            (
                self.theme.viz_danger_bg(),
                self.theme.danger().opacity(0.35),
                self.theme.danger(),
                self.tf(
                    "board.mission_banner_error",
                    &[("count", &err_n.to_string())],
                ),
            )
        } else if dec_n > 0 {
            (
                self.theme.viz_warn_bg(),
                self.theme.viz_warn().opacity(0.35),
                self.theme.viz_warn_ink(),
                self.tf(
                    "board.mission_banner_decision",
                    &[("count", &dec_n.to_string())],
                ),
            )
        } else if run_n > 0 {
            (
                self.theme.viz_blue_bg(),
                self.theme.viz_blue().opacity(0.35),
                self.theme.viz_blue_ink(),
                self.tf(
                    "board.mission_banner_running",
                    &[
                        ("running", &run_n.to_string()),
                        ("total", &works.len().to_string()),
                    ],
                ),
            )
        } else if !works.is_empty() {
            (
                self.theme.canvas(),
                self.theme.hairline(),
                self.theme.ink(),
                self.tf(
                    "board.mission_banner_all_done",
                    &[("count", &works.len().to_string())],
                ),
            )
        } else if group.has_error {
            (
                self.theme.viz_danger_bg(),
                self.theme.danger().opacity(0.35),
                self.theme.danger(),
                self.t("board.mission_banner_direct_error"),
            )
        } else if group.has_blocker {
            (
                self.theme.viz_warn_bg(),
                self.theme.viz_warn().opacity(0.35),
                self.theme.viz_warn_ink(),
                self.t("board.mission_banner_direct_decision"),
            )
        } else if group.is_running {
            (
                self.theme.viz_blue_bg(),
                self.theme.viz_blue().opacity(0.35),
                self.theme.viz_blue_ink(),
                self.t("board.mission_banner_direct_running"),
            )
        } else {
            (
                self.theme.canvas(),
                self.theme.hairline(),
                self.theme.ink(),
                self.t("board.mission_banner_direct_done"),
            )
        };

        div()
            .id("board-lead-mission-banner")
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(accent_border)
            .bg(accent_bg)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(self.render_persona_avatar(
                        AgentPersonaRole::Lead,
                        group.router_activity.action,
                        30.0,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(self.theme.caption_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.ink())
                                    .child(selectable::label(
                                        self.t("board.lead_assistant_name"),
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_size(self.theme.caption_size())
                                    .text_color(accent_fg)
                                    .child(mission_text),
                            ),
                    ),
            )
            .when(!rel_time.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(rel_time.to_owned()),
                )
            })
            .into_any_element()
    }
}
