//! Single-Session Board surface (`BoardScope::Session(session_id)`).
//!
//! 4-Band Zero-Jitter Layout:
//! - Band 1 (Full-Width, Natural Height): Live `Flowy` Lead mission banner +
//!   Personified Execution Topology (`OrchestrationTree` | `Gantt`) with
//!   dual-layer monochrome SVG avatars, mini stage steppers, single-line clamped
//!   speech bubbles, slim Work metadata + compact context meter, bold-selected
//!   Bezier edges + flowing light beads, provenance-aware deliverable chips,
//!   window-root `AgentTrace` modal launcher, and an urgent-only intervention
//!   strip (`NeedsApproval` / `DeliveryFailed` / `ReceiptState::Dead`; zero
//!   height change on node selection).
//! - Band 2 (Full-Width, Fixed Height): Session Data Overview (`execution mix`
//!   + `session credits` 1:1 duo, zero Taffy collapse on narrow viewports).
//! - Band 3 (Balanced 2-Col `.items_stretch()`, Top-Edge Flush, Permanently
//!   Fixed Height): Left = All-Agent Context Water-Level comparison card |
//!   Right = Active Agent Independent Context Report (5 fixed single-line rows
//!   opening window-root `BoardModal::ContextDetail`).
//! - Band 4 (Full-Width Bottom, Optional): Independent collapsible Per-Turn
//!   Model Call Ledger at page floor (expanding pushes nothing below it).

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
    AgentContextReport, context_pressure_color, format_tokens_with_accuracy,
};
use crate::board::persona_role_label_key;
use crate::board::state::{
    ROUTER_AGENT_ID, TopologyViewMode, is_wide_board_layout,
};
use crate::credits::{BillingMode, grouped};
use crate::panel::{StudioEvent, StudioPanel};
use crate::ports::{
    AgentActionKind, AgentLiveActivity, AgentPersonaRole, AgentStageTrack,
    BranchPhase, ChildWorkDelegation, SessionBoardGroup, ToolActivityGroup,
    WorkBranchSummary, normalize_epoch_ms,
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

        let rel_time =
            self.format_relative_time(group.updated_at, now_ms, tz_offset_secs);
        let time_ctx = (now_ms, tz_offset_secs);

        let topo_card = self.render_pure_topology_card(
            group,
            &sorted_works,
            &reports,
            selected_id,
            time_ctx,
            cx,
        );

        let (overview_card, turn_ledger_card) = self
            .render_session_overview_band_card(
                group,
                &sorted_works,
                &rel_time,
                wide,
                cx,
            );

        let compare_card = self.render_agent_context_compare_card(
            group,
            &sorted_works,
            &reports,
            selected_id,
            cx,
        );
        let context_card = match active_report {
            Some(rep) => self.render_agent_context_report_card(
                &group.session_id,
                rep,
                active_dot,
                wide,
                cx,
            ),
            None => div().into_any_element(),
        };

        let band3 = if wide {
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
                        .child(compare_card),
                )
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
                .child(compare_card)
                .child(context_card)
        };

        div()
            .id("board-session-body")
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(14.))
            .child(topo_card)
            .child(overview_card)
            .child(band3)
            .when_some(turn_ledger_card, gpui::ParentElement::child)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 1 (Full-Width, Natural Height): Execution Topology & Live Mission
    // -----------------------------------------------------------------------

    fn render_pure_topology_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        reports: &[AgentContextReport],
        selected_id: &str,
        time: (u64, i32),
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mode = self.board_state.topology_view;
        let seg = self.render_segmented_control(
            "board-topo-mode-seg",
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
                                    .child(crate::selectable::label(
                                        self.t("board.topo_title"),
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(
                                        self.t("board.topo_click_hint"),
                                    )),
                            ),
                    )
                    .child(seg),
            )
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
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::label(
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
                                    .text_size(px(12.))
                                    .text_color(accent_fg)
                                    .child(mission_text),
                            ),
                    ),
            )
            .when(!rel_time.is_empty(), |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(self.theme.muted())
                        .child(rel_time.to_owned()),
                )
            })
            .into_any_element()
    }

    fn format_agent_speech(
        &self,
        activity: &AgentLiveActivity,
        fallback: &str,
    ) -> String {
        let base = match activity.action {
            AgentActionKind::Thinking { duration_secs }
                if duration_secs > 0 =>
            {
                self.tf(
                    "board.action_thinking_secs",
                    &[("secs", &duration_secs.to_string())],
                )
            }
            AgentActionKind::Thinking { .. } => self.t("board.action_thinking"),
            AgentActionKind::ActingTool(group) => match group {
                ToolActivityGroup::WebSearch => self.t("board.action_tool_web"),
                ToolActivityGroup::WorkspaceRead => {
                    self.t("board.action_tool_read")
                }
                ToolActivityGroup::WorkspaceWrite => {
                    self.t("board.action_tool_write")
                }
                ToolActivityGroup::Shell => self.t("board.action_tool_shell"),
                ToolActivityGroup::SkillMcp => {
                    self.t("board.action_tool_skill")
                }
                ToolActivityGroup::Generic => {
                    self.t("board.action_tool_generic")
                }
            },
            AgentActionKind::Verifying => self.t("board.action_verifying"),
            AgentActionKind::NeedsApproval => {
                self.t("board.action_waiting_decision")
            }
            AgentActionKind::Error => self.t("board.action_hit_error"),
            AgentActionKind::Completed => self.t("board.action_completed"),
            AgentActionKind::Idle => self.t("board.action_idle"),
        };

        let detail = activity
            .live_excerpt
            .as_deref()
            .map(|raw| crate::sanitize_user_facing_summary(raw, &|k| self.t(k)))
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty() && text.as_str() != base.as_str())
            .or_else(|| {
                let sanitized =
                    crate::sanitize_user_facing_summary(fallback, &|k| {
                        self.t(k)
                    });
                let trimmed = sanitized.trim();
                (!trimmed.is_empty() && trimmed != base)
                    .then(|| trimmed.to_owned())
            });

        match detail {
            Some(snippet) => format!("{base}: {snippet}"),
            None => base,
        }
    }

    fn render_stage_stepper(
        &self,
        stages: AgentStageTrack,
        compact: bool,
    ) -> AnyElement {
        let mut steps: Vec<(&'static str, Rgba)> = vec![
            (
                "board.stage_received",
                if stages.received {
                    self.theme.viz_green()
                } else {
                    self.theme.control_border()
                },
            ),
            (
                "board.stage_thought",
                if stages.thought {
                    self.theme.viz_green()
                } else if stages.received {
                    self.theme.viz_blue()
                } else {
                    self.theme.control_border()
                },
            ),
            (
                "board.stage_acted",
                if stages.acted {
                    self.theme.viz_green()
                } else if stages.thought && !stages.delivered {
                    self.theme.viz_blue()
                } else {
                    self.theme.control_border()
                },
            ),
        ];
        if stages.has_verify_stage {
            steps.push((
                "board.stage_verified",
                if stages.verified_warn {
                    self.theme.viz_warn()
                } else if stages.verified_ok {
                    self.theme.viz_green()
                } else if stages.acted {
                    self.theme.viz_blue()
                } else {
                    self.theme.control_border()
                },
            ));
        }
        steps.push((
            "board.stage_delivered",
            if stages.delivered {
                self.theme.viz_green()
            } else {
                self.theme.control_border()
            },
        ));

        if compact {
            let active_key = if stages.delivered {
                "board.stage_delivered"
            } else if stages.has_verify_stage
                && (stages.verified_warn || stages.verified_ok || stages.acted)
            {
                "board.stage_verified"
            } else if stages.acted {
                "board.stage_acted"
            } else if stages.thought {
                "board.stage_thought"
            } else {
                "board.stage_received"
            };
            let mut dots =
                div().flex_1().min_w_0().flex().items_center().gap(px(3.));
            for (idx, (_, dot_col)) in steps.into_iter().enumerate() {
                if idx > 0 {
                    dots = dots.child(
                        div()
                            .flex_1()
                            .min_w(px(6.))
                            .h(px(1.5))
                            .bg(self.theme.hairline()),
                    );
                }
                dots = dots.child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded(self.theme.radius_pill())
                        .bg(dot_col),
                );
            }
            return div()
                .w_full()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dots)
                .child(
                    div()
                        .flex_none()
                        .max_w(px(64.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(9.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(self.t(active_key))),
                )
                .into_any_element();
        }

        let mut row = div()
            .w_full()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(4.));
        for (idx, (label_key, dot_col)) in steps.into_iter().enumerate() {
            if idx > 0 {
                row = row.child(
                    div()
                        .flex_1()
                        .min_w(px(6.))
                        .h(px(1.5))
                        .bg(self.theme.hairline()),
                );
            }
            row = row.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .child(
                        div()
                            .size(px(6.))
                            .rounded(self.theme.radius_pill())
                            .bg(dot_col),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(self.t(label_key))),
                    ),
            );
        }
        row.into_any_element()
    }

    fn render_orchestration_tree_stage(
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
            let speech = self.format_agent_speech(
                &worker.live_activity,
                &worker.status_hint,
            );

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
            .child(
                self.render_stage_stepper(worker.live_activity.stages, false),
            )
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
                                        .child(crate::selectable::label(
                                            self.tf(
                                                "board.model_calls_total",
                                                &[(
                                                    "count",
                                                    &tool_calls.to_string(),
                                                )],
                                            ),
                                        )),
                                )
                            })
                            .when(deliv_n > 0, |meta| {
                                meta.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.))
                                        .text_color(self.theme.muted())
                                        .child(crate::selectable::label(
                                            self.tf(
                                                "board.deliverable_count_unit",
                                                &[(
                                                    "count",
                                                    &deliv_n.to_string(),
                                                )],
                                            ),
                                        )),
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
                .child(
                    div().flex_none().pt(px(8.)).pr(px(8.)).child(quick_trace),
                );

            let prov_warns = worker.live_activity.provenance_warning_count;
            let output_chip: Option<AnyElement> = if st
                == AgentVisualState::Error
            {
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
                                    .unwrap_or_else(|| {
                                        self.t("board.state_error")
                                    }),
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
            work_rows = work_rows.child(row);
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
            .child(div().w(px(140.)).flex_none().child(
                crate::selectable::label(self.t("board.gantt_lane_header")),
            ))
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
                    .child(crate::selectable::label(self.t("board.gantt_now"))),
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

        let hover_bg = self.theme.soft();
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
            self.theme.ink()
        } else {
            self.theme.hairline().opacity(0.)
        })
        .bg(if selected {
            self.theme.soft()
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
                                .text_size(px(11.5))
                                .font_weight(if selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(self.theme.ink())
                                .child(crate::selectable::label(label)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.))
                                .text_color(self.theme.muted())
                                .child(crate::selectable::label(format!(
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

    /// Returns true when a branch requires explicit human intervention
    /// (approval override/confirmation, delivery retry, or dead receipt retry).
    const fn is_urgent_intervention_branch(branch: &WorkBranchSummary) -> bool {
        matches!(
            branch.phase,
            BranchPhase::NeedsApproval { .. }
                | BranchPhase::DeliveryFailed
                | BranchPhase::Queued {
                    state: ReceiptState::Dead,
                    ..
                }
        )
    }

    /// On-demand bottom intervention strip mounted inside `topo_card` ONLY when
    /// genuine urgent blocking branches (`NeedsApproval` / `DeliveryFailed` /
    /// `ReceiptState::Dead`) exist across the session. Never depends on
    /// `selected_id` and never shows passive deliverable buttons (zero height
    /// jitter when switching nodes).
    fn render_actionable_intervention_strip(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let router_branches: Vec<&WorkBranchSummary> = group
            .branches
            .iter()
            .filter(|b| {
                let is_router_owned = b.owner_session_id.is_none()
                    || b.owner_session_id.as_deref()
                        == Some(group.session_id.as_str());
                is_router_owned && Self::is_urgent_intervention_branch(b)
            })
            .collect();

        let mut worker_entries: Vec<(
            &ChildWorkDelegation,
            Vec<&WorkBranchSummary>,
        )> = Vec::new();
        for worker in works {
            let matching: Vec<&WorkBranchSummary> = group
                .branches
                .iter()
                .filter(|b| {
                    b.owner_session_id.as_deref()
                        == Some(worker.session_id.as_str())
                        && Self::is_urgent_intervention_branch(b)
                })
                .collect();
            if !matching.is_empty() {
                worker_entries.push((worker, matching));
            }
        }

        if router_branches.is_empty() && worker_entries.is_empty() {
            return None;
        }

        let is_error_branch = |b: &&WorkBranchSummary| {
            matches!(
                b.phase,
                BranchPhase::DeliveryFailed
                    | BranchPhase::Queued {
                        state: ReceiptState::Dead,
                        ..
                    }
            )
        };
        let has_error_action = router_branches.iter().any(is_error_branch)
            || worker_entries
                .iter()
                .any(|(_, bs)| bs.iter().any(is_error_branch));

        let (strip_bg, strip_border, dot_color, text_color, heading) =
            if has_error_action {
                (
                    self.theme.viz_danger_bg(),
                    self.theme.danger().opacity(0.4),
                    self.theme.danger(),
                    self.theme.danger(),
                    self.t("board.state_error"),
                )
            } else {
                (
                    self.theme.viz_warn_bg(),
                    self.theme.viz_warn().opacity(0.45),
                    self.theme.status_attention(),
                    self.theme.viz_warn_ink(),
                    self.t("board.state_needs_approval"),
                )
            };

        let mut actions = div().flex().flex_wrap().items_center().gap(px(6.));
        if !router_branches.is_empty() {
            actions = self.append_branch_actions(
                actions,
                group,
                &router_branches,
                None,
                cx,
            );
        }
        for (worker, branches) in &worker_entries {
            actions = self.append_branch_actions(
                actions,
                group,
                branches,
                Some(worker),
                cx,
            );
        }

        Some(
            div()
                .id("board-intervention-strip")
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(strip_border)
                .bg(strip_bg)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded(self.theme.radius_pill())
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(text_color)
                                .child(crate::selectable::label(heading)),
                        ),
                )
                .child(actions)
                .into_any_element(),
        )
    }

    /// Shared wired urgent intervention branch actions (Approve/Override,
    /// Review in chat fallback, Retry Delivery, Retry Dead Receipt).
    fn append_branch_actions(
        &self,
        mut actions: gpui::Div,
        group: &SessionBoardGroup,
        branches: &[&WorkBranchSummary],
        child_worker: Option<&ChildWorkDelegation>,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        let id_salt: u64 = child_worker.map_or(1_000, |w| {
            w.session_id.bytes().fold(0_u64, |acc, b| {
                acc.wrapping_mul(131).wrapping_add(u64::from(b))
            })
        });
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
        }

        actions
    }

    // -----------------------------------------------------------------------
    // Band 3 Left (1:1 Top-Edge Flush): All-Agent Context Water-Level Compare
    // -----------------------------------------------------------------------

    fn render_agent_context_compare_card(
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

            let row_hover_bg = self.theme.soft();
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
                    self.theme.ink()
                } else {
                    self.theme.hairline().opacity(0.)
                })
                .bg(if is_active {
                    self.theme.soft()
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
                                .text_size(px(12.))
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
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
                        .text_size(px(11.))
                        .text_color(usage_color)
                        .child(usage_label),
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
            .h_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .justify_start()
            .gap(self.theme.space(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.ctx_compare_title"),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
                                self.t("board.ctx_compare_hint"),
                            )),
                    ),
            )
            .child(rows)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 2 (Full-Width Fixed Height): Session Data Overview
    // + Band 4 (Full-Width Page Floor): Optional Collapsible Turn Ledger Card
    // -----------------------------------------------------------------------

    fn render_session_overview_band_card(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        rel_time: &str,
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> (AnyElement, Option<AnyElement>) {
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
            .w_full()
            .h_full()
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
                            .child(crate::selectable::label(
                                self.t("board.session_exec_mix"),
                            )),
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
                            .child(crate::selectable::label(
                                self.t(router_state.label_key()),
                            )),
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
                    .bg(self.theme.line())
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

        let summary_row = if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(px(12.))
                .child(div().flex_1().min_w_0().child(composition_tile))
                .child(div().flex_1().min_w_0().child(credits_tile))
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(composition_tile)
                .child(credits_tile)
        };

        let overview_card = div()
            .w_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .justify_start()
            .gap(self.theme.space(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.session_overview_title"),
                            )),
                    )
                    .when(!rel_time.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(self.theme.muted())
                                .child(rel_time.to_owned()),
                        )
                    }),
            )
            .child(summary_row)
            .into_any_element();

        let turn_ledger_card = turn_ledger_section.map(|ledger| {
            div()
                .id("board-turn-ledger-card")
                .debug_selector(|| "board-turn-ledger-card".to_owned())
                .w_full()
                .p(self.theme.space(14.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.card())
                .flex()
                .flex_col()
                .child(ledger)
                .into_any_element()
        });

        (overview_card, turn_ledger_card)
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
                    .w_full()
                    .h_full()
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
                let policy = self.theme.motion_policy();
                let open = self.board_state.show_turn_ledger;
                let toggle_label = if open {
                    self.t("board.turn_ledger_hide")
                } else {
                    self.t("board.turn_ledger_show")
                };
                let ledger_col = div().w_full().flex().flex_col().child(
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
                    .child(crate::motion::rotating_chevron(
                        "board-turn-ledger-chevron",
                        open,
                        px(12.),
                        policy,
                    ))
                    .child(toggle_label)
                    .on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.board_state.show_turn_ledger =
                                !panel.board_state.show_turn_ledger;
                            cx.notify();
                        },
                    )),
                );

                let inner_radius =
                    (self.theme.radius_control() - px(1.)).max(px(0.));
                let last_t_idx = idx.tracked_turn_ids.len().saturating_sub(1);
                let has_untracked_footer = idx.untracked_turn_count > 0;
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
                    let is_last_row = t_i == last_t_idx
                        && !has_untracked_footer
                        && !(row_open && usage.is_some());

                    let turn_hover_bg = self.theme.soft();
                    table = table.child(
                        theme::interactive(
                            ("board-turn-row", t_i as u64),
                            format!("Turn #{}", t_i + 1),
                            &self.theme,
                        )
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .when(t_i == 0, |row| row.rounded_t(inner_radius))
                        .when(is_last_row, |row| row.rounded_b(inner_radius))
                        .hover(move |s| s.bg(turn_hover_bg))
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
                                        .child(crate::selectable::label(
                                            format!("T#{}", t_i + 1),
                                        )),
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
                        let is_last_sub =
                            t_i == last_t_idx && !has_untracked_footer;
                        let mut sub = div()
                            .w_full()
                            .px(px(16.))
                            .py(px(5.))
                            .when(is_last_sub, |s| s.rounded_b(inner_radius))
                            .bg(self.theme.card())
                            .flex()
                            .flex_col()
                            .gap(px(3.));
                        for (call_ix, call) in u.calls.iter().enumerate() {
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
                                            .child(crate::selectable::text(
                                                ("board-call-model", call_ix),
                                                format!(
                                                    "{} ({})",
                                                    call.model_name,
                                                    call.call_status
                                                ),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(self.theme.ink())
                                            .child(crate::selectable::text(
                                                ("board-call-credits", call_ix),
                                                grouped(
                                                    call.credit_consumed.max(0)
                                                        as u64,
                                                ),
                                            )),
                                    ),
                            );
                        }
                        table = table.child(sub);
                    }
                }

                if idx.untracked_turn_count > 0 {
                    table = table.child(theme::h_divider(&self.theme)).child(
                        div()
                            .w_full()
                            .px(px(8.))
                            .py(px(5.))
                            .rounded_b(inner_radius)
                            .text_size(px(10.5))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(self.tf(
                                "board.session_turns_legacy_sub",
                                &[(
                                    "count",
                                    &idx.untracked_turn_count.to_string(),
                                )],
                            ))),
                    );
                }

                let row_pitch_px = 29.0_f32;
                let footer_h = if has_untracked_footer { 24.0 } else { 0.0 };
                let estimated_h = (idx.tracked_turn_ids.len() as f32)
                    .mul_add(row_pitch_px, 8.0 + footer_h);
                let state_key: gpui::ElementId =
                    gpui::SharedString::from(format!(
                        "board-turn-ledger-h-{}-{}",
                        group.session_id,
                        idx.tracked_turn_ids.len()
                    ))
                    .into();
                let ledger_reveal = crate::board::KeyedCollapsibleReveal {
                    state_key,
                    reveal_id: "board-turn-ledger-reveal".into(),
                    expanded: open,
                    estimated_height: estimated_h,
                    policy,
                    content: div()
                        .w_full()
                        .pt(px(6.))
                        .child(table)
                        .into_any_element(),
                };
                let ledger_col = ledger_col.child(ledger_reveal);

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
            .w_full()
            .h_full()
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
                    .child(div().text_color(self.theme.muted()).child(
                        crate::selectable::label(
                            self.t("board.session_credits_title"),
                        ),
                    ))
                    .child(
                        div()
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(tag)),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.ink())
                    .child(crate::selectable::label(value)),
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
