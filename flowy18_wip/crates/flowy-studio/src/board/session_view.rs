//! Single-Session Board surface (`BoardScope::Session(session_id)`).
//!
//! Layout:
//! - Band 1 (Above-the-Fold Hero):
//!   * Left (7 cols): Pure visual Execution Topology (`OrchestrationTree` | `Gantt`).
//!     Zero bottom error/retry banner; clicking any node ONLY switches `selected_agent_id`.
//!   * Right (5 cols): Agent Status & Control Strip (Router + urgency-sorted Child Works).
//!     Zero `.border_l_2()`. Clicking the row body ONLY switches `selected_agent_id`.
//!     Dedicated `⋯` three-dot `IconButton` (with amber/red indicator pip when intervention
//!     is needed, zero text label) toggles `action_drawer_agent_id` with wired actions.
//! - Band 2 (Side-by-Side):
//!   * Left (5 cols): Session Data Overview (Work composition, honest 4-tier & per-turn
//!     credits mini-bars + collapsible `calls[]` ledger, and All-Agent Context Water-Level).
//!   * Right (7 cols): Active Agent Independent Context Report (`context_report.rs`).

use flowy_agent::{ReceiptState, SessionTurnTracking, WorkAccessMode};
use flowy_ui as theme;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, FontWeight, Rgba, Role, div,
    prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

use crate::board::charts::{
    BarDatum, EdgeTone, InteractiveBarChart, OrchestrationEdgeColumn,
};
use crate::board::context_report::{
    AgentContextReport, context_pressure_color,
};
use crate::board::state::{
    ROUTER_AGENT_ID, TopologyViewMode, is_wide_board_layout,
};
use crate::credits::{BillingMode, grouped};
use crate::panel::{StudioEvent, StudioPanel};
use crate::ports::{
    BranchPhase, ChildWorkDelegation, SessionBoardGroup, WorkBranchSummary,
    normalize_epoch_ms,
};

/// Urgency-ordered work status classification for single-session visuals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentVisualState {
    Error = 0,
    Decision = 1,
    Running = 2,
    Done = 3,
    Idle = 4,
}

impl AgentVisualState {
    #[must_use]
    pub const fn from_session(group: &SessionBoardGroup) -> Self {
        if group.has_error {
            Self::Error
        } else if group.has_blocker {
            Self::Decision
        } else if group.is_running {
            Self::Running
        } else if group.has_delivered {
            Self::Done
        } else {
            Self::Idle
        }
    }

    #[must_use]
    pub fn from_worker(worker: &ChildWorkDelegation) -> Self {
        if worker.has_error {
            Self::Error
        } else if worker.has_blocker {
            Self::Decision
        } else if worker.is_running {
            Self::Running
        } else if worker.deliverable_count > 0
            || matches!(worker.state.as_str(), "completed" | "delivered")
        {
            Self::Done
        } else {
            Self::Idle
        }
    }

    #[must_use]
    pub fn dot_color(self, t: theme::ResolvedTheme) -> Rgba {
        match self {
            Self::Error => t.danger(),
            Self::Decision => t.status_attention(),
            Self::Running => t.viz_blue(),
            Self::Done => t.status_verified(),
            Self::Idle => t.muted(),
        }
    }

    #[must_use]
    pub fn border_color(self, t: theme::ResolvedTheme) -> Rgba {
        match self {
            Self::Error => t.danger().opacity(0.75),
            Self::Decision => t.viz_warn().opacity(0.75),
            Self::Running => t.viz_blue().opacity(0.75),
            Self::Done => t.viz_green().opacity(0.55),
            Self::Idle => t.control_border(),
        }
    }

    #[must_use]
    pub fn soft_bg(self, t: theme::ResolvedTheme) -> Rgba {
        match self {
            Self::Error => t.viz_danger_bg(),
            Self::Decision => t.viz_warn_bg(),
            Self::Running => t.viz_blue_bg(),
            Self::Done => t.viz_green_bg(),
            Self::Idle => t.soft(),
        }
    }

    /// AA-compliant (`>= 4.5:1`) foreground ink paired with [`Self::soft_bg`]
    /// over both `card()` and `canvas()` in Light & Dark themes.
    #[must_use]
    pub fn pill_fg(self, t: theme::ResolvedTheme) -> Rgba {
        match self {
            Self::Error => t.danger(),
            Self::Decision => t.viz_warn_ink(),
            Self::Running => t.viz_blue_ink(),
            Self::Done => t.viz_green_ink(),
            Self::Idle => t.muted(),
        }
    }

    #[must_use]
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Error => "board.state_error",
            Self::Decision => "board.state_decision",
            Self::Running => "board.state_running",
            Self::Done => "board.state_done",
            Self::Idle => "board.state_idle",
        }
    }

    #[must_use]
    pub const fn edge_tone(self) -> EdgeTone {
        match self {
            Self::Running => EdgeTone::Running,
            Self::Decision => EdgeTone::Decision,
            Self::Error => EdgeTone::Error,
            Self::Done | Self::Idle => EdgeTone::Calm,
        }
    }
}

/// Urgency-sorts Child Works: Error -> Decision -> Running -> Done -> Idle.
pub fn sort_workers_by_urgency(
    workers: &[ChildWorkDelegation],
) -> Vec<&ChildWorkDelegation> {
    let mut sorted: Vec<&ChildWorkDelegation> = workers.iter().collect();
    sorted.sort_by_key(|w| {
        (
            AgentVisualState::from_worker(w),
            std::cmp::Reverse(w.updated_at),
            w.session_id.as_str(),
        )
    });
    sorted
}

impl StudioPanel {
    /// Renders the Single-Session Board view for `group`.
    pub(crate) fn render_board_session_view(
        &self,
        group: &SessionBoardGroup,
        now_ms: u64,
        tz_offset_secs: i32,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let wide = is_wide_board_layout(self.board_state.board_width_px);
        let sorted_works = sort_workers_by_urgency(&group.child_workers);
        let reports = self.build_session_context_reports(group);

        let selected_id = if reports
            .iter()
            .any(|r| r.agent_id == self.board_state.selected_agent_id)
        {
            self.board_state.selected_agent_id.as_str()
        } else {
            ROUTER_AGENT_ID
        };
        let active_report = reports
            .iter()
            .find(|r| r.agent_id == selected_id)
            .or_else(|| reports.first());

        let router_state = AgentVisualState::from_session(group);
        let active_dot = if selected_id == ROUTER_AGENT_ID {
            router_state.dot_color(self.theme)
        } else {
            sorted_works
                .iter()
                .find(|w| w.session_id == selected_id)
                .map_or_else(
                    || self.theme.muted(),
                    |w| AgentVisualState::from_worker(w).dot_color(self.theme),
                )
        };

        let topo_card = self.render_pure_topology_card(
            group,
            &sorted_works,
            &reports,
            selected_id,
            cx,
        );
        let ctrl_card = self.render_agent_control_strip_card(
            group,
            &sorted_works,
            selected_id,
            cx,
        );

        let band1 = if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(self.theme.space(14.))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(px(0.))
                        .min_w_0()
                        .child(topo_card),
                )
                .child(div().w(px(390.)).flex_none().child(ctrl_card))
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(14.))
                .child(topo_card)
                .child(ctrl_card)
        };

        let metrics_card = self.render_session_data_overview_card(
            group,
            &sorted_works,
            &reports,
            selected_id,
            now_ms,
            tz_offset_secs,
            cx,
        );
        let context_card = match active_report {
            Some(rep) => {
                self.render_agent_context_report_card(rep, active_dot, wide, cx)
            }
            None => div().into_any_element(),
        };

        let band2 = if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .gap(self.theme.space(14.))
                .child(div().w(px(410.)).flex_none().child(metrics_card))
                .child(
                    div()
                        .flex_grow(1.0)
                        .flex_basis(px(0.))
                        .min_w_0()
                        .child(context_card),
                )
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(14.))
                .child(metrics_card)
                .child(context_card)
        };

        div()
            .id("board-session-body")
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(14.))
            .child(band1)
            .child(band2)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 1 Left: Pure Visual Execution Topology (Orchestration Tree / Gantt)
    // -----------------------------------------------------------------------

    fn render_pure_topology_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mode = self.board_state.topology_view;
        let seg = self.render_segmented_control(
            vec![
                (
                    "topo-mode-tree",
                    self.t("board.topo_tab_tree"),
                    mode == TopologyViewMode::OrchestrationTree,
                    false,
                    TopologyViewMode::OrchestrationTree,
                ),
                (
                    "topo-mode-gantt",
                    self.t("board.topo_tab_gantt"),
                    mode == TopologyViewMode::Gantt,
                    false,
                    TopologyViewMode::Gantt,
                ),
            ],
            |panel, next, cx| {
                panel.board_state.topology_view = next;
                cx.notify();
            },
            cx,
        );

        let visual = match mode {
            TopologyViewMode::OrchestrationTree => self
                .render_orchestration_tree_stage(
                    group,
                    works,
                    reports,
                    selected_id,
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

        div()
            .w_full()
            .h_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(self.theme.space(10.))
            .child(
                div()
                    .w_full()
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
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(self.t("board.topo_title")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(self.theme.muted())
                                    .child(self.t("board.topo_click_hint")),
                            ),
                    )
                    .child(seg),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .p(self.theme.space(12.))
                    .rounded(self.theme.radius_tile())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(10.))
                    .child(visual),
            )
            .into_any_element()
    }

    fn render_orchestration_tree_stage(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let router_state = AgentVisualState::from_session(group);
        let router_pct = reports.first().map_or(0, |r| r.usage_pct);
        let router_selected = selected_id == ROUTER_AGENT_ID;
        let router_free = 100_u8.saturating_sub(router_pct);

        if works.is_empty() {
            let direct_node = theme::interactive(
                "topo-node-router-direct",
                self.t("board.router_direct_title"),
                &self.theme,
            )
            .w(px(268.))
            .p(px(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(if router_selected {
                self.theme.ink()
            } else {
                router_state.border_color(self.theme)
            })
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(router_state.pill_fg(self.theme))
                    .child(self.t("board.router_direct_title")),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.ink())
                    .child(self.t("board.router_no_works")),
            )
            .child(self.render_node_context_bar(router_pct, router_free))
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.board_state.select_agent(ROUTER_AGENT_ID.to_owned());
                cx.notify();
            }));

            return div()
                .w_full()
                .min_h(px(140.))
                .flex()
                .items_center()
                .justify_center()
                .child(direct_node)
                .into_any_element();
        }

        let router_card = theme::interactive(
            "topo-node-router",
            self.t("board.router_agent_label"),
            &self.theme,
        )
        .w(px(154.))
        .flex_none()
        .p(px(12.))
        .rounded(self.theme.radius_card())
        .border_1()
        .border_color(if router_selected {
            self.theme.ink()
        } else {
            router_state.border_color(self.theme)
        })
        .bg(self.theme.card())
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(router_state.pill_fg(self.theme))
                        .child(self.t("board.router_node_tag")),
                )
                .child(
                    div()
                        .size(px(7.))
                        .rounded(self.theme.radius_pill())
                        .bg(router_state.dot_color(self.theme)),
                ),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::BOLD)
                .text_color(self.theme.ink())
                .child(self.t(router_state.label_key())),
        )
        .child(self.render_node_context_bar(router_pct, router_free))
        .child(
            div()
                .text_size(px(10.))
                .text_color(self.theme.muted())
                .child(self.tf(
                    "board.topo_works_count",
                    &[("count", &works.len().to_string())],
                )),
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.board_state.select_agent(ROUTER_AGENT_ID.to_owned());
            cx.notify();
        }));

        let edge_tones: Vec<EdgeTone> = works
            .iter()
            .map(|w| AgentVisualState::from_worker(w).edge_tone())
            .collect();
        let has_active_edge = edge_tones
            .iter()
            .any(|t| matches!(t, EdgeTone::Running | EdgeTone::Decision));
        let reduced =
            self.theme.motion_policy() == theme::MotionPolicy::Reduced;
        let edge_col_theme = self.theme;
        let edge_column_inner: AnyElement = if has_active_edge && !reduced {
            let tones_anim = edge_tones;
            div()
                .w(px(40.))
                .flex_1()
                .flex()
                .flex_col()
                .with_animation(
                    "board-topo-edges-pulse",
                    Animation::new(crate::motion::RING_PULSE)
                        .repeat()
                        .with_easing(crate::motion::pulsing_sine()),
                    move |el, delta| {
                        let alpha = 0.45_f32.mul_add(delta, 0.50);
                        el.child(OrchestrationEdgeColumn::new(
                            tones_anim.clone(),
                            edge_col_theme,
                            alpha,
                        ))
                    },
                )
                .into_any_element()
        } else {
            OrchestrationEdgeColumn::new(edge_tones, edge_col_theme, 0.9)
                .into_any_element()
        };
        let edge_column = div()
            .id("board-topo-edge-column")
            .debug_selector(|| "board-topo-edge-column".to_owned())
            .w(px(40.))
            .flex_none()
            .flex()
            .flex_col()
            .child(edge_column_inner);

        let mut work_rows =
            div().flex_1().min_w_0().flex().flex_col().gap(px(8.));
        for (idx, worker) in works.iter().enumerate() {
            let st = AgentVisualState::from_worker(worker);
            let is_sel = selected_id == worker.session_id;
            let pct = reports
                .iter()
                .find(|r| r.agent_id == worker.session_id)
                .map_or(0, |r| r.usage_pct);
            let ctx_color = context_pressure_color(pct, self.theme);
            let wid_select = worker.session_id.clone();

            let mut node = theme::interactive(
                ("topo-node-work", idx as u64),
                worker.title.clone(),
                &self.theme,
            )
            .flex_1()
            .min_w_0()
            .px(px(10.))
            .py(px(8.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(if is_sel {
                self.theme.ink()
            } else {
                st.border_color(self.theme)
            })
            .bg(self.theme.card())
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
                            .gap(px(6.))
                            .child(
                                div()
                                    .size(px(8.))
                                    .flex_none()
                                    .rounded(self.theme.radius_pill())
                                    .bg(st.dot_color(self.theme)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(worker.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(st.pill_fg(self.theme))
                            .child(self.t(st.label_key())),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .h(px(5.))
                            .rounded(self.theme.radius_pill())
                            .bg(self.theme.canvas())
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative((f32::from(pct)) / 100.0))
                                    .rounded(self.theme.radius_pill())
                                    .bg(ctx_color),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(9.5))
                            .text_color(self.theme.muted())
                            .child(format!("{pct}%")),
                    ),
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.board_state.select_agent(wid_select.clone());
                cx.notify();
            }));

            if matches!(st, AgentVisualState::Running) && !reduced {
                let pulse_border = self.theme.viz_blue();
                node = node.border_color(if is_sel {
                    self.theme.ink()
                } else {
                    pulse_border
                });
            }

            let output_chip: Option<AnyElement> =
                if st == AgentVisualState::Error {
                    let wid_err = worker.session_id.clone();
                    Some(
                        theme::interactive(
                            ("topo-err", idx as u64),
                            self.t("board.topo_interrupted"),
                            &self.theme,
                        )
                        .w(px(108.))
                        .flex_none()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(self.theme.radius_control())
                        .border_1()
                        .border_color(self.theme.danger().opacity(0.45))
                        .bg(self.theme.viz_danger_bg())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(self.theme.danger())
                                .child(self.t("board.topo_interrupted")),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .text_color(self.theme.muted())
                                .child(self.t("board.topo_use_more_hint")),
                        )
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.board_state.select_agent(wid_err.clone());
                            cx.notify();
                        }))
                        .into_any_element(),
                    )
                } else if matches!(
                    st,
                    AgentVisualState::Done | AgentVisualState::Decision
                ) && let Some(name) =
                    worker.primary_deliverable_name.as_deref()
                {
                    let is_pending = st == AgentVisualState::Decision;
                    let chip_state = if is_pending {
                        AgentVisualState::Decision
                    } else {
                        AgentVisualState::Done
                    };
                    let o_bg = chip_state.soft_bg(self.theme);
                    let o_fg = chip_state.pill_fg(self.theme);
                    let o_border = if is_pending {
                        self.theme.viz_warn().opacity(0.45)
                    } else {
                        self.theme.viz_green().opacity(0.45)
                    };
                    let wid_out = worker.session_id.clone();
                    Some(
                        theme::interactive(
                            ("topo-out", idx as u64),
                            name.to_owned(),
                            &self.theme,
                        )
                        .w(px(108.))
                        .flex_none()
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(self.theme.radius_control())
                        .border_1()
                        .border_color(o_border)
                        .bg(o_bg)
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
                                .child(name.to_owned()),
                        )
                        .child(div().text_size(px(9.5)).text_color(o_fg).child(
                            if is_pending {
                                self.t("board.state_decision")
                            } else {
                                self.t("verify.card.passed")
                            },
                        ))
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
            work_rows = work_rows.child(row);
        }

        let graph_row = div()
            .w_full()
            .flex_1()
            .flex()
            .flex_row()
            .items_stretch()
            .child(div().flex_none().flex().items_center().child(router_card))
            .child(edge_column)
            .child(work_rows);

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
            .child(
                div()
                    .text_color(self.theme.viz_teal_ink())
                    .child(self.t("board.topo_legend_note")),
            );

        div()
            .w_full()
            .flex_1()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.))
            .child(graph_row)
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
                    .child(
                        div()
                            .text_color(self.theme.muted())
                            .child(self.t("board.ctx_short_label")),
                    )
                    .child(div().text_color(self.theme.ink()).child(self.tf(
                        "board.ctx_pct_and_free",
                        &[
                            ("used", &pct.to_string()),
                            ("free", &free_pct.to_string()),
                        ],
                    ))),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded(self.theme.radius_pill())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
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
            .child(label)
            .into_any_element()
    }

    fn render_gantt_chart_stage(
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

        let axis = div()
            .w_full()
            .pb(px(4.))
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(10.5))
            .text_color(self.theme.muted())
            .child(
                div()
                    .w(px(140.))
                    .flex_none()
                    .child(self.t("board.gantt_lane_header")),
            )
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
                    .child(self.t("board.gantt_now")),
            );

        let mut rows = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(axis)
            .child(theme::h_divider(&self.theme));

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
            self.theme.ink()
        } else {
            self.theme.hairline().opacity(0.)
        })
        .bg(if selected {
            self.theme.soft()
        } else {
            self.theme.card().opacity(0.)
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
                                .text_size(px(11.5))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(self.theme.ink())
                                .child(label),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .text_color(self.theme.muted())
                                .child(format!("{ctx_pct}%")),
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
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(state.pill_fg(self.theme))
                                        .child(phase_label),
                                ),
                        )
                        .child(div().w(gpui::relative(right_pct))),
                ),
        )
        .on_click(cx.listener(move |panel, _, _, cx| {
            panel.board_state.select_agent(agent_id.clone());
            cx.notify();
        }))
        .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 1 Right: Agent Status & Control Strip (Row Click != Three-Dot Drawer)
    // -----------------------------------------------------------------------

    fn render_agent_control_strip_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        selected_id: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let total_agents = 1 + works.len();
        let mut rows = div().w_full().flex().flex_col().gap(px(6.));

        // 1. Router row
        rows = rows.child(self.render_router_control_row(
            group,
            works,
            selected_id == ROUTER_AGENT_ID,
            cx,
        ));

        // 2. Urgency-sorted Child Work rows
        for (idx, worker) in works.iter().enumerate() {
            rows = rows.child(self.render_worker_control_row(
                idx,
                group,
                worker,
                selected_id == worker.session_id,
                cx,
            ));
        }

        div()
            .w_full()
            .h_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(self.theme.space(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(self.t("board.agent_ctrl_title")),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(self.theme.muted())
                                    .child(self.t("board.agent_ctrl_hint")),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(self.tf(
                                "board.agent_count",
                                &[("count", &total_agents.to_string())],
                            )),
                    ),
            )
            .child(rows)
            .into_any_element()
    }

    fn render_router_control_row(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let st = AgentVisualState::from_session(group);
        let drawer_open = self.board_state.action_drawer_agent_id.as_deref()
            == Some(ROUTER_AGENT_ID);
        let sub_text = if works.is_empty() {
            self.t("board.direct_turn_tag")
        } else {
            self.tf(
                "board.router_dispatched_summary",
                &[("count", &works.len().to_string())],
            )
        };

        let row_body = theme::interactive(
            "board-agent-row-router",
            self.t("board.router_agent_label"),
            &self.theme,
        )
        .flex_1()
        .min_w_0()
        .px(px(10.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .size(px(7.))
                .flex_none()
                .rounded(self.theme.radius_pill())
                .bg(st.dot_color(self.theme)),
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
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(self.theme.ink())
                                .child(self.t("board.router_agent_label")),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(self.theme.radius_pill())
                                .border_1()
                                .border_color(self.theme.hairline())
                                .bg(self.theme.card())
                                .text_size(px(10.))
                                .text_color(self.theme.muted())
                                .child(self.t("board.badge_router")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(self.theme.muted())
                        .child(sub_text),
                ),
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.board_state.select_agent(ROUTER_AGENT_ID.to_owned());
            cx.notify();
        }));

        let router_attn_pip = match st {
            AgentVisualState::Error => Some(self.theme.danger()),
            AgentVisualState::Decision => Some(self.theme.status_attention()),
            _ => None,
        };
        let more_btn = self.render_three_dot_button(
            "board-agent-more-router".into(),
            drawer_open,
            router_attn_pip,
            ROUTER_AGENT_ID.to_owned(),
            group.session_id.clone(),
            cx,
        );

        let mut card = div()
            .w_full()
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(if selected {
                self.theme.ink()
            } else {
                self.theme.hairline()
            })
            .bg(if selected {
                self.theme.soft()
            } else {
                self.theme.canvas()
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .pr(px(8.))
                    .child(row_body)
                    .child(more_btn),
            );

        if drawer_open {
            let sid_open = group.session_id.clone();
            let running_work_ids: Vec<String> = works
                .iter()
                .filter(|w| w.is_running)
                .map(|w| w.session_id.clone())
                .collect();
            let has_running_works = !running_work_ids.is_empty();
            let root_for_stop = group.session_id.clone();
            let sid_trace = group.session_id.clone();

            let router_note = group
                .assistant_summary
                .as_deref()
                .map(|raw| {
                    crate::sanitize_user_facing_summary(raw, &|k| self.t(k))
                })
                .or_else(|| group.preview.clone())
                .unwrap_or_else(|| self.t(st.label_key()));

            let router_branches: Vec<&WorkBranchSummary> = group
                .branches
                .iter()
                .filter(|b| {
                    b.owner_session_id.is_none()
                        || b.owner_session_id.as_deref()
                            == Some(group.session_id.as_str())
                })
                .collect();

            let mut actions =
                div().flex().flex_wrap().items_center().gap(px(6.));
            actions = self.append_branch_actions(
                actions,
                group,
                &router_branches,
                None,
                None,
                cx,
            );

            if !group.is_synthetic() {
                actions = actions.child(
                    theme::Button::new(
                        "board-drawer-open-chat",
                        self.t("board.open_chat"),
                    )
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Small)
                    .render(
                        &self.theme,
                        cx.listener(move |panel, _, _, cx| {
                            panel.open_session(&sid_open, cx);
                        }),
                    ),
                );
            }
            if has_running_works {
                actions = actions.child(
                    theme::Button::new(
                        "board-drawer-stop-all",
                        self.t("board.action_stop_all_works"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .render(
                        &self.theme,
                        cx.listener(move |panel, _, _, cx| {
                            for wid in &running_work_ids {
                                panel.cancel_child_work(
                                    &root_for_stop,
                                    wid,
                                    cx,
                                );
                            }
                            panel.board_state.close_action_drawer();
                            cx.notify();
                        }),
                    ),
                );
            } else if group.is_running
                && works.is_empty()
                && !group.is_synthetic()
            {
                let direct_stop = root_for_stop;
                actions = actions.child(
                    theme::Button::new(
                        "board-drawer-stop-direct",
                        self.t("board.action_stop"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .render(
                        &self.theme,
                        cx.listener(move |panel, _, _, cx| {
                            panel.stop_session_turn(&direct_stop, cx);
                            panel.board_state.close_action_drawer();
                            cx.notify();
                        }),
                    ),
                );
            }
            actions = actions.child(
                theme::Button::new(
                    "board-drawer-trace-router",
                    self.t("board.action_view_trace"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(move |panel, _, _, cx| {
                        panel.board_state.show_trace_panel =
                            !panel.board_state.show_trace_panel;
                        if panel.board_state.show_trace_panel {
                            panel.refresh_trace_cache_for(&sid_trace);
                        } else {
                            panel.refresh_trace_cache();
                        }
                        cx.notify();
                    }),
                ),
            );

            let (note_bg, note_border, note_fg) = match st {
                AgentVisualState::Error | AgentVisualState::Decision => (
                    st.soft_bg(self.theme),
                    st.border_color(self.theme),
                    st.pill_fg(self.theme),
                ),
                _ => (
                    self.theme.canvas(),
                    self.theme.hairline(),
                    self.theme.muted(),
                ),
            };

            let mut drawer = div()
                .w_full()
                .px(px(10.))
                .py(px(10.))
                .bg(self.theme.card())
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(theme::h_divider(&self.theme))
                .child(
                    div()
                        .w_full()
                        .p(px(8.))
                        .rounded(self.theme.radius_control())
                        .border_1()
                        .border_color(note_border)
                        .bg(note_bg)
                        .text_size(px(11.5))
                        .text_color(note_fg)
                        .whitespace_normal()
                        .child(router_note),
                )
                .when_some(group.session_contract.as_ref(), |col, prog| {
                    col.child(self.contract_progress_checklist(prog))
                })
                .child(actions);

            if self.board_state.show_trace_panel {
                drawer = drawer
                    .child(theme::h_divider(&self.theme))
                    .child(self.modal_trace_panel(&group.session_id, cx));
            }
            card = card.child(drawer);
        }

        card.into_any_element()
    }

    fn render_worker_control_row(
        &self,
        idx: usize,
        group: &SessionBoardGroup,
        worker: &ChildWorkDelegation,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let st = AgentVisualState::from_worker(worker);
        let drawer_open = self.board_state.action_drawer_agent_id.as_deref()
            == Some(worker.session_id.as_str());
        let mode_label = match worker.access_mode {
            WorkAccessMode::ReadOnly => self.t("board.badge_readonly"),
            WorkAccessMode::ReadWrite => self.t("board.badge_readwrite"),
        };

        let attn_pip = match st {
            AgentVisualState::Error => Some(self.theme.danger()),
            AgentVisualState::Decision => Some(self.theme.status_attention()),
            _ => None,
        };

        // Contract progress pips (done / total)
        let pips_el: AnyElement = if let Some(contract) = &worker.contract {
            let total = contract
                .required_labels
                .len()
                .max(contract.delivered_count + contract.missing_items.len())
                .max(1);
            let done = contract.delivered_count.min(total);
            let pending_col = match st {
                AgentVisualState::Error => self.theme.danger(),
                AgentVisualState::Decision => self.theme.viz_warn(),
                AgentVisualState::Running => self.theme.viz_blue(),
                AgentVisualState::Done | AgentVisualState::Idle => {
                    self.theme.soft()
                }
            };
            let mut track = div().flex().items_center().gap(px(3.));
            for p in 0..total.min(6) {
                track = track.child(
                    div()
                        .w(px(12.))
                        .h(px(4.))
                        .rounded(self.theme.radius_pill())
                        .bg(if p < done {
                            self.theme.viz_green()
                        } else {
                            pending_col
                        }),
                );
            }
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(track)
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(self.theme.muted())
                        .child(format!("{done}/{total}")),
                )
                .into_any_element()
        } else {
            div()
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(px(11.))
                .text_color(self.theme.muted())
                .child(worker.status_hint.clone())
                .into_any_element()
        };

        let wid_select = worker.session_id.clone();
        let row_body = theme::interactive(
            ("board-agent-row-work", idx as u64),
            worker.title.clone(),
            &self.theme,
        )
        .flex_1()
        .min_w_0()
        .px(px(10.))
        .py(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .size(px(7.))
                .flex_none()
                .rounded(self.theme.radius_pill())
                .bg(st.dot_color(self.theme)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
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
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(self.theme.ink())
                                .child(worker.title.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(self.theme.radius_pill())
                                .border_1()
                                .border_color(self.theme.hairline())
                                .bg(self.theme.card())
                                .text_size(px(10.))
                                .text_color(self.theme.muted())
                                .child(mode_label),
                        ),
                )
                .child(pips_el),
        )
        .on_click(cx.listener(move |panel, _, _, cx| {
            panel.board_state.select_agent(wid_select.clone());
            cx.notify();
        }));

        let more_btn = self.render_three_dot_button(
            ("board-agent-more-work", idx as u64).into(),
            drawer_open,
            attn_pip,
            worker.session_id.clone(),
            worker.session_id.clone(),
            cx,
        );

        let mut card = div()
            .w_full()
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(if selected {
                self.theme.ink()
            } else {
                self.theme.hairline()
            })
            .bg(if selected {
                self.theme.soft()
            } else {
                self.theme.canvas()
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .pr(px(8.))
                    .child(row_body)
                    .child(more_btn),
            );

        if drawer_open {
            card = card.child(
                self.render_worker_action_drawer(idx, group, worker, st, cx),
            );
        }

        card.into_any_element()
    }

    /// Dedicated `⋯` three-dot `IconButton` (no text label, optional attention pip).
    fn render_three_dot_button(
        &self,
        id: gpui::ElementId,
        open: bool,
        pip_color: Option<Rgba>,
        agent_id: String,
        _trace_sid: String,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let icon_btn = theme::IconButton::new(
            id,
            self.t("board.action_drawer_toggle"),
            theme::icons::ellipsis().size(px(14.)),
        )
        .framed()
        .extent(px(28.))
        .variant(if open {
            theme::ControlVariant::Secondary
        } else {
            theme::ControlVariant::Ghost
        })
        .render(
            &self.theme,
            cx.listener(move |panel, _, _, cx| {
                panel.board_state.toggle_action_drawer(agent_id.clone());
                panel.refresh_trace_cache();
                cx.notify();
            }),
        );

        div()
            .relative()
            .flex_none()
            .child(icon_btn)
            .when_some(pip_color, |wrap, color| {
                wrap.child(
                    div()
                        .size(px(8.))
                        .rounded(self.theme.radius_pill())
                        .border_1()
                        .border_color(self.theme.card())
                        .bg(color)
                        .absolute()
                        .top(px(-2.))
                        .right(px(-2.)),
                )
            })
            .into_any_element()
    }

    /// Shared wired branch actions (Approve/Override, Retry Delivery, Retry Dead
    /// Receipt, Open/Reveal Artifact) reused by both Router/Direct-Turn/Unassigned
    /// drawers and Child Work drawers.
    fn append_branch_actions(
        &self,
        mut actions: gpui::Div,
        group: &SessionBoardGroup,
        branches: &[&WorkBranchSummary],
        child_worker: Option<&ChildWorkDelegation>,
        extra_artifact_path: Option<&str>,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        let id_salt: u64 = child_worker.map_or(1_000, |w| {
            w.session_id.bytes().fold(0_u64, |acc, b| {
                acc.wrapping_mul(131).wrapping_add(u64::from(b))
            })
        });
        let mut seen_artifact_paths: Vec<String> = Vec::new();
        let mut has_delivery_retry = false;

        for (b_idx, branch) in branches.iter().enumerate() {
            let key_idx = id_salt.wrapping_add(b_idx as u64);
            let owner_sid = branch
                .owner_session_id
                .as_deref()
                .or_else(|| child_worker.map(|w| w.session_id.as_str()))
                .unwrap_or(group.session_id.as_str())
                .to_owned();

            match &branch.phase {
                BranchPhase::NeedsApproval {
                    report_id,
                    artifact_path,
                    ..
                } if !report_id.trim().is_empty() => {
                    let ack_toggle = format!("{report_id}:{artifact_path}");
                    let acked = self.board_state.override_ack_key.as_deref()
                        == Some(ack_toggle.as_str());
                    let overriding =
                        self.overriding_reports.contains(report_id);
                    let rid_confirm = report_id.clone();
                    let apath_confirm = artifact_path.clone();
                    let owner_confirm = owner_sid;

                    actions = actions
                        .child(
                            theme::Button::new(
                                ("board-override-ack", key_idx),
                                if acked {
                                    self.t("board.action_override_armed")
                                } else {
                                    self.t("board.action_override_arm")
                                },
                            )
                            .variant(theme::ControlVariant::Secondary)
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    if panel
                                        .board_state
                                        .override_ack_key
                                        .as_deref()
                                        == Some(ack_toggle.as_str())
                                    {
                                        panel.board_state.override_ack_key =
                                            None;
                                    } else {
                                        panel.board_state.override_ack_key =
                                            Some(ack_toggle.clone());
                                    }
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            theme::Button::new(
                                ("board-override-confirm", key_idx),
                                self.t("board.action_approve_release"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .disabled(!acked)
                            .loading(overriding)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.confirm_override_for_session(
                                        &owner_confirm,
                                        &rid_confirm,
                                        &apath_confirm,
                                        cx,
                                    );
                                }),
                            ),
                        );
                }
                BranchPhase::NeedsApproval { .. } => {
                    if let Some(worker) = child_worker {
                        let root_chat = group.session_id.clone();
                        let wid_chat = worker.session_id.clone();
                        let title_chat = worker.title.clone();
                        actions = actions.child(
                            theme::Button::new(
                                ("board-open-approval-chat", key_idx),
                                self.t("board.action_confirm_in_chat"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.open_child_work_in_parent(
                                        &root_chat,
                                        &wid_chat,
                                        title_chat.clone(),
                                        cx,
                                    );
                                }),
                            ),
                        );
                    } else if !group.is_synthetic() {
                        let sid_chat = group.session_id.clone();
                        actions = actions.child(
                            theme::Button::new(
                                ("board-open-approval-chat", key_idx),
                                self.t("board.action_confirm_in_chat"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.open_session(&sid_chat, cx);
                                }),
                            ),
                        );
                    }
                }
                BranchPhase::DeliveryFailed if !has_delivery_retry => {
                    has_delivery_retry = true;
                    let retry_sid = owner_sid;
                    let retrying = self.retrying_delivery.is_some();
                    actions = actions.child(
                        theme::Button::new(
                            ("board-retry-delivery", key_idx),
                            self.t("chat.retry_delivery"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .loading(retrying)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.retry_delivery_for_session(
                                    &retry_sid, None, cx,
                                );
                            }),
                        ),
                    );
                }
                BranchPhase::Queued {
                    receipt_id,
                    state: ReceiptState::Dead,
                } => {
                    let rid_retry = receipt_id.clone();
                    let retrying = self.retrying_receipts.contains(receipt_id);
                    actions = actions.child(
                        theme::Button::new(
                            ("board-retry-receipt", key_idx),
                            self.t("board.retry_dead_receipt"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .loading(retrying)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.retry_dead_receipt(&rid_retry, cx);
                            }),
                        ),
                    );
                }
                _ => {}
            }

            if let Some(path) = branch.deliverable_path.as_deref()
                && !path.trim().is_empty()
                && !seen_artifact_paths.iter().any(|p| p == path)
            {
                seen_artifact_paths.push(path.to_owned());
            }
        }

        if let Some(path) = extra_artifact_path
            && !path.trim().is_empty()
            && !seen_artifact_paths.iter().any(|p| p == path)
        {
            seen_artifact_paths.push(path.to_owned());
        }

        for (a_idx, path) in seen_artifact_paths.into_iter().take(2).enumerate()
        {
            let art_key = id_salt.wrapping_add(500).wrapping_add(a_idx as u64);
            let open_path = path.clone();
            let reveal_path = path;
            actions = actions
                .child(
                    theme::Button::new(
                        ("board-view-artifact", art_key),
                        self.t("board.action_view_artifact"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .render(
                        &self.theme,
                        cx.listener(move |panel, _, _, cx| {
                            panel.open_file_externally(&open_path, cx);
                        }),
                    ),
                )
                .child(
                    theme::Button::new(
                        ("board-reveal-artifact", art_key),
                        self.t("board.reveal_folder"),
                    )
                    .variant(theme::ControlVariant::Ghost)
                    .size(theme::ControlSize::Small)
                    .render(
                        &self.theme,
                        cx.listener(move |panel, _, _, cx| {
                            panel.reveal_file(&reveal_path, cx);
                        }),
                    ),
                );
        }

        actions
    }

    fn render_worker_action_drawer(
        &self,
        idx: usize,
        group: &SessionBoardGroup,
        worker: &ChildWorkDelegation,
        st: AgentVisualState,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let matching_branches: Vec<&WorkBranchSummary> = group
            .branches
            .iter()
            .filter(|b| {
                b.owner_session_id.as_deref()
                    == Some(worker.session_id.as_str())
            })
            .collect();

        let (alert_bg, alert_border, alert_fg) = match st {
            AgentVisualState::Error | AgentVisualState::Decision => (
                st.soft_bg(self.theme),
                st.border_color(self.theme),
                st.pill_fg(self.theme),
            ),
            _ => (
                self.theme.canvas(),
                self.theme.hairline(),
                self.theme.muted(),
            ),
        };

        let mut actions = div().flex().flex_wrap().items_center().gap(px(6.));
        let root_sid = group.session_id.clone();
        let wid = worker.session_id.clone();
        let w_title = worker.title.clone();

        actions = self.append_branch_actions(
            actions,
            group,
            &matching_branches,
            Some(worker),
            worker.primary_deliverable_path.as_deref(),
            cx,
        );

        if worker.is_running {
            let root_stop = root_sid.clone();
            let wid_stop = wid.clone();
            actions = actions.child(
                theme::Button::new(
                    ("board-stop-work", idx as u64),
                    self.t("board.action_stop"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(move |panel, _, _, cx| {
                        panel.cancel_child_work(&root_stop, &wid_stop, cx);
                    }),
                ),
            );
        }

        // Open child work in parent chat + inline redacted Trace toggle
        let root_open = root_sid;
        let wid_open = wid.clone();
        let title_open = w_title;
        let trace_wid = wid;
        actions = actions
            .child(
                theme::Button::new(
                    ("board-work-open-chat", idx as u64),
                    self.t("board.open_chat"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(move |panel, _, _, cx| {
                        panel.open_child_work_in_parent(
                            &root_open,
                            &wid_open,
                            title_open.clone(),
                            cx,
                        );
                    }),
                ),
            )
            .child(
                theme::Button::new(
                    ("board-work-trace", idx as u64),
                    self.t("board.action_view_trace"),
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(move |panel, _, _, cx| {
                        panel.board_state.show_trace_panel =
                            !panel.board_state.show_trace_panel;
                        if panel.board_state.show_trace_panel {
                            panel.refresh_trace_cache_for(&trace_wid);
                        }
                        cx.notify();
                    }),
                ),
            );

        let mut drawer = div()
            .w_full()
            .px(px(10.))
            .py(px(10.))
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(theme::h_divider(&self.theme))
            .child(
                div()
                    .w_full()
                    .p(px(8.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(alert_border)
                    .bg(alert_bg)
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .when_some(
                        worker.primary_error_code.as_ref(),
                        |box_el, code| {
                            box_el.child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(alert_fg)
                                    .child(code.clone()),
                            )
                        },
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(alert_fg)
                            .whitespace_normal()
                            .child(worker.status_hint.clone()),
                    ),
            )
            .when_some(worker.contract.as_ref(), |col, prog| {
                col.child(self.contract_progress_checklist(prog))
            })
            .child(actions);

        if self.board_state.show_trace_panel {
            drawer = drawer
                .child(theme::h_divider(&self.theme))
                .child(self.modal_trace_panel(&worker.session_id, cx));
        }

        drawer.into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 2 Left: Session Data Overview + Per-Turn Credits + Context Compare
    // -----------------------------------------------------------------------

    #[expect(
        clippy::too_many_arguments,
        reason = "aggregates session summary, turn credits, and context water-level comparison"
    )]
    fn render_session_data_overview_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        now_ms: u64,
        tz_offset_secs: i32,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let rel_time =
            self.format_relative_time(group.updated_at, now_ms, tz_offset_secs);
        let router_state = AgentVisualState::from_session(group);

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
        let done_n = works
            .iter()
            .filter(|w| {
                AgentVisualState::from_worker(w) == AgentVisualState::Done
            })
            .count();
        let total_w = works.len().max(1) as f32;

        let verified_d = group.group_kpi.formal_deliverable_count;
        let total_d = verified_d + group.group_kpi.approval_count;

        let composition_tile = div()
            .flex_1()
            .min_w_0()
            .p(px(10.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(self.t("board.session_exec_mix")),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(self.theme.radius_pill())
                            .bg(router_state.soft_bg(self.theme))
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(router_state.pill_fg(self.theme))
                            .child(self.t(router_state.label_key())),
                    ),
            )
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(self.theme.ink())
                    .child(if works.is_empty() {
                        self.t("board.direct_turn_tag")
                    } else {
                        self.tf(
                            "board.works_short_n",
                            &[("count", &works.len().to_string())],
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .h(px(6.))
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.soft())
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .gap(px(1.))
                    .when(dec_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((dec_n as f32) / total_w))
                                .bg(self.theme.viz_warn()),
                        )
                    })
                    .when(err_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((err_n as f32) / total_w))
                                .bg(self.theme.danger()),
                        )
                    })
                    .when(run_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((run_n as f32) / total_w))
                                .bg(self.theme.viz_blue()),
                        )
                    })
                    .when(done_n > 0, |bar| {
                        bar.child(
                            div()
                                .h_full()
                                .w(gpui::relative((done_n as f32) / total_w))
                                .bg(self.theme.viz_green()),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(self.theme.muted())
                    .child(if works.is_empty() {
                        self.t("board.session_direct_sub")
                    } else {
                        self.tf(
                            "board.session_deliv_ratio",
                            &[
                                ("verified", &verified_d.to_string()),
                                ("total", &total_d.to_string()),
                            ],
                        )
                    }),
            );

        let (credits_tile, turn_ledger_section) =
            self.render_session_credits_and_turns(group, cx);

        // Sanitized assistant summary (guarantees zero raw i18n keys like `chat.no_full_text_available`)
        let summary_box = group.assistant_summary.as_deref().and_then(|raw| {
            let localized =
                crate::sanitize_user_facing_summary(raw, &|k| self.t(k));
            let trimmed = localized.trim();
            if trimmed.is_empty() {
                None
            } else {
                let text = trimmed.to_owned();
                Some(
                    div()
                        .id("board-answer-summary")
                        .debug_selector(|| "board-answer-summary".to_owned())
                        .role(Role::Status)
                        .aria_label(text.clone())
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(self.theme.radius_control())
                        .border_1()
                        .border_color(self.theme.hairline())
                        .bg(self.theme.canvas())
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.muted())
                                .child(self.t("board.section_answer_summary")),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(self.theme.ink())
                                .whitespace_normal()
                                .child(text),
                        )
                        .test_support(),
                )
            }
        });

        // All-Agent Context Water-Level comparison (clickable rows switch right report)
        let mut compare_list = div()
            .w_full()
            .pt(px(6.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(theme::h_divider(&self.theme))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(self.t("board.ctx_compare_title")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(self.t("board.ctx_compare_hint")),
                    ),
            );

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

            compare_list = compare_list.child(
                theme::interactive(
                    ("board-ctx-compare-row", idx as u64),
                    rep.label.clone(),
                    &self.theme,
                )
                .w_full()
                .px(px(7.))
                .py(px(5.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if is_active {
                    self.theme.ink()
                } else {
                    self.theme.hairline().opacity(0.)
                })
                .bg(if is_active {
                    self.theme.soft()
                } else {
                    self.theme.card().opacity(0.)
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(100.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(5.))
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
                                .text_size(px(11.5))
                                .text_color(self.theme.ink())
                                .child(rep.short_label.clone()),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(8.))
                        .rounded(self.theme.radius_pill())
                        .border_1()
                        .border_color(self.theme.hairline())
                        .bg(self.theme.canvas())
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
                        .w(px(34.))
                        .flex_none()
                        .text_right()
                        .text_size(px(11.))
                        .text_color(if rep.usage_pct >= 60 {
                            self.theme.status_attention()
                        } else {
                            self.theme.muted()
                        })
                        .child(format!("{}%", rep.usage_pct)),
                )
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        panel.board_state.select_agent(aid.clone());
                        cx.notify();
                    },
                )),
            );
        }

        div()
            .w_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(self.theme.space(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(self.t("board.session_overview_title")),
                    )
                    .when(!rel_time.is_empty(), |row| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(self.theme.muted())
                                .child(rel_time),
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .gap(px(10.))
                    .child(composition_tile)
                    .child(credits_tile),
            )
            .when_some(turn_ledger_section, gpui::ParentElement::child)
            .when_some(summary_box, gpui::ParentElement::child)
            .child(compare_list)
            .into_any_element()
    }

    fn render_session_credits_and_turns(
        &self,
        group: &SessionBoardGroup,
        cx: &Context<'_, Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        match &self.board_credits.billing_mode {
            BillingMode::CustomThirdPartyKey { provider } => {
                let p = if provider.trim().is_empty() {
                    self.t("board.billing_byok_generic")
                } else {
                    provider.clone()
                };
                return (
                    self.render_session_credit_degrade_tile(
                        self.t("board.credit_tag_byok"),
                        self.t("board.session_credits_unsupported"),
                        self.tf(
                            "board.session_credits_byok_sub",
                            &[("provider", &p)],
                        ),
                    ),
                    None,
                );
            }
            BillingMode::FlowyApiKey => {
                return (
                    self.render_session_credit_degrade_tile(
                        self.t("board.billing_flowy_key_tag"),
                        self.t("board.billing_login_required"),
                        self.t("board.session_credits_flowy_key_sub"),
                    ),
                    None,
                );
            }
            BillingMode::SignedOut => {
                return (
                    self.render_session_credit_degrade_tile(
                        self.t("board.billing_signed_out"),
                        self.t("board.session_credits_sign_in"),
                        self.t("board.session_credits_no_fake_zero"),
                    ),
                    None,
                );
            }
            BillingMode::FlowyCloudJwt => {}
        }

        let idx = &group.turn_usage_index;
        match idx.tracking {
            SessionTurnTracking::Empty => (
                self.render_session_credit_degrade_tile(
                    self.t("board.session_turns_empty_tag"),
                    "—".to_owned(),
                    self.t("board.session_turns_empty_sub"),
                ),
                None,
            ),
            SessionTurnTracking::UntrackedLegacy => (
                self.render_session_credit_degrade_tile(
                    self.t("board.session_turns_legacy_tag"),
                    self.t("board.credit_tag_untracked"),
                    self.tf(
                        "board.session_turns_legacy_sub",
                        &[("count", &idx.untracked_turn_count.to_string())],
                    ),
                ),
                None,
            ),
            SessionTurnTracking::Ready | SessionTurnTracking::Partial => {
                let mut total_credits = 0_u64;
                let mut total_calls = 0_usize;
                let mut bars = Vec::with_capacity(idx.tracked_turn_ids.len());

                for (t_i, tid) in idx.tracked_turn_ids.iter().enumerate() {
                    let turn_num = t_i + 1;
                    if let Some(usage) = self.board_credits.turn_usage.get(tid)
                    {
                        let c = usage.credits_consumed.max(0) as u64;
                        total_credits += c;
                        total_calls += usage.call_count;
                        let failed = usage.calls.iter().any(|call| {
                            call.call_status.eq_ignore_ascii_case("FAILED")
                        });
                        bars.push(BarDatum {
                            x_label: format!("T#{turn_num}"),
                            y_label: self.tf(
                                "board.tip_turn_credits",
                                &[
                                    ("credits", &grouped(c)),
                                    ("calls", &usage.call_count.to_string()),
                                ],
                            ),
                            value: c as f32,
                            color: if failed {
                                self.theme.danger()
                            } else {
                                self.theme.viz_blue()
                            },
                        });
                    } else {
                        bars.push(BarDatum {
                            x_label: format!("T#{turn_num}"),
                            y_label: if self
                                .board_credits
                                .turn_usage_errors
                                .contains(tid)
                            {
                                self.t("credits.error")
                            } else {
                                self.t("credits.loading")
                            },
                            value: 0.0,
                            color: self.theme.muted(),
                        });
                    }
                }

                let partial = idx.tracking == SessionTurnTracking::Partial;
                let head_title = if partial {
                    self.t("board.session_credits_partial_title")
                } else {
                    self.t("board.session_credits_title")
                };
                let head_meta = self.tf(
                    "board.session_turns_calls_meta",
                    &[
                        ("turns", &idx.tracked_turn_ids.len().to_string()),
                        ("calls", &total_calls.to_string()),
                    ],
                );
                let val_str = if partial {
                    format!("{}+", grouped(total_credits))
                } else {
                    grouped(total_credits)
                };

                let weak = cx.entity().downgrade();
                let mini_bars = InteractiveBarChart::new(
                    "board-session-turn-bars",
                    bars,
                    px(34.),
                    self.theme,
                )
                .gap(3.0)
                .show_track(false)
                .on_bar_click(move |_, _, cx| {
                    let _ = weak.update(cx, |panel, cx| {
                        panel.board_state.show_turn_ledger =
                            !panel.board_state.show_turn_ledger;
                        cx.notify();
                    });
                });

                let tile = div()
                    .flex_1()
                    .min_w_0()
                    .p(px(10.))
                    .rounded(self.theme.radius_tile())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.))
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(head_title)
                            .child(head_meta),
                    )
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(self.theme.ink())
                            .child(val_str),
                    )
                    .child(mini_bars)
                    .into_any_element();

                // Collapsible per-turn `calls[]` ledger
                let open = self.board_state.show_turn_ledger;
                let toggle_label = if open {
                    self.t("board.turn_ledger_hide")
                } else {
                    self.t("board.turn_ledger_show")
                };
                let mut ledger_col =
                    div().w_full().flex().flex_col().gap(px(6.)).child(
                        theme::interactive(
                            "board-turn-ledger-toggle",
                            toggle_label.clone(),
                            &self.theme,
                        )
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .py(px(2.))
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(
                            (if open {
                                theme::icons::chevron_down()
                            } else {
                                theme::icons::chevron_right()
                            })
                            .size(px(12.))
                            .text_color(self.theme.muted()),
                        )
                        .child(toggle_label)
                        .on_click(cx.listener(
                            |panel, _, _, cx| {
                                panel.board_state.show_turn_ledger =
                                    !panel.board_state.show_turn_ledger;
                                cx.notify();
                            },
                        )),
                    );

                if open {
                    let mut table = div()
                        .w_full()
                        .rounded(self.theme.radius_control())
                        .border_1()
                        .border_color(self.theme.hairline())
                        .bg(self.theme.canvas())
                        .flex()
                        .flex_col();

                    for (t_i, tid) in idx.tracked_turn_ids.iter().enumerate() {
                        if t_i > 0 {
                            table = table.child(theme::h_divider(&self.theme));
                        }
                        let row_open =
                            self.board_state.expanded_turn_ids.contains(tid);
                        let usage = self.board_credits.turn_usage.get(tid);
                        let is_loading =
                            self.board_credits.turn_usage_loading.contains(tid);
                        let is_err =
                            self.board_credits.turn_usage_errors.contains(tid);

                        let (model_lbl, calls_lbl, creds_lbl) =
                            if let Some(u) = usage {
                                let primary_model = u
                                    .calls
                                    .first()
                                    .map_or("—", |c| c.model_name.as_str())
                                    .to_owned();
                                (
                                    primary_model,
                                    self.tf(
                                        "board.turn_calls_n",
                                        &[("count", &u.call_count.to_string())],
                                    ),
                                    grouped(u.credits_consumed.max(0) as u64),
                                )
                            } else if is_loading {
                                (
                                    self.t("credits.loading"),
                                    String::new(),
                                    "—".to_owned(),
                                )
                            } else if is_err {
                                (
                                    self.t("credits.error"),
                                    self.t("board.turn_retry_hint"),
                                    "—".to_owned(),
                                )
                            } else {
                                ("—".to_owned(), String::new(), "—".to_owned())
                            };

                        let tid_click = tid.clone();
                        let needs_fetch = usage.is_none() && !is_loading;

                        table = table.child(
                            theme::interactive(
                                ("board-turn-row", t_i as u64),
                                format!("Turn #{}", t_i + 1),
                                &self.theme,
                            )
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .text_size(px(11.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        (if row_open {
                                            theme::icons::chevron_down()
                                        } else {
                                            theme::icons::chevron_right()
                                        })
                                        .size(px(11.))
                                        .text_color(self.theme.muted()),
                                    )
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(self.theme.ink())
                                            .child(format!("T#{}", t_i + 1)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_color(self.theme.muted())
                                    .child(model_lbl),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(self.theme.muted())
                                    .child(calls_lbl),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(creds_lbl),
                            )
                            .on_click(cx.listener(
                                move |panel, _, _, cx| {
                                    if needs_fetch {
                                        cx.emit(StudioEvent::FetchTurnUsage {
                                            turn_id: tid_click.clone(),
                                        });
                                    } else {
                                        panel
                                            .board_state
                                            .toggle_turn_row(tid_click.clone());
                                    }
                                    cx.notify();
                                },
                            )),
                        );

                        if row_open && let Some(u) = usage {
                            let mut sub = div()
                                .w_full()
                                .px(px(16.))
                                .py(px(5.))
                                .bg(self.theme.card())
                                .flex()
                                .flex_col()
                                .gap(px(3.));
                            for call in &u.calls {
                                sub = sub.child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.))
                                        .text_size(px(10.5))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .truncate()
                                                .text_color(self.theme.muted())
                                                .child(format!(
                                                    "{} ({})",
                                                    call.model_name,
                                                    call.call_status
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(self.theme.ink())
                                                .child(grouped(
                                                    call.credit_consumed.max(0)
                                                        as u64,
                                                )),
                                        ),
                                );
                            }
                            table = table.child(sub);
                        }
                    }

                    if idx.untracked_turn_count > 0 {
                        table =
                            table.child(theme::h_divider(&self.theme)).child(
                                div()
                                    .w_full()
                                    .px(px(8.))
                                    .py(px(5.))
                                    .text_size(px(10.5))
                                    .text_color(self.theme.muted())
                                    .child(
                                        self.tf(
                                            "board.session_turns_legacy_sub",
                                            &[(
                                                "count",
                                                &idx.untracked_turn_count
                                                    .to_string(),
                                            )],
                                        ),
                                    ),
                            );
                    }
                    ledger_col = ledger_col.child(table);
                }

                (tile, Some(ledger_col.into_any_element()))
            }
        }
    }

    fn render_session_credit_degrade_tile(
        &self,
        tag: String,
        value: String,
        sub: String,
    ) -> AnyElement {
        div()
            .flex_1()
            .min_w_0()
            .p(px(10.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .text_size(px(11.))
                    .child(
                        div()
                            .text_color(self.theme.muted())
                            .child(self.t("board.session_credits_title")),
                    )
                    .child(div().text_color(self.theme.muted()).child(tag)),
            )
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.ink())
                    .child(value),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(self.theme.muted())
                    .child(sub),
            )
            .into_any_element()
    }
}
