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

mod context_compare;
mod gantt_timeline;
mod intervention_strip;
mod orchestration_tree;
mod session_credits;
mod session_overview;
mod topology_card;
mod work_node_card;

use flowy_studio_ports::sanitize::sanitize_user_facing_summary;
use flowy_studio_ports::{
    AgentActionKind, AgentLiveActivity, AgentStageTrack, ChildWorkDelegation,
    SessionBoardGroup, ToolActivityGroup,
};
use flowy_ui as theme;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, Rgba, div, prelude::*, px};

use crate::charts::EdgeTone;
use crate::state::{ROUTER_AGENT_ID, is_wide_board_layout};
use crate::view::BoardView;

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
    pub const fn from_worker(worker: &ChildWorkDelegation) -> Self {
        if worker.has_error {
            Self::Error
        } else if worker.has_blocker {
            Self::Decision
        } else if worker.is_running {
            Self::Running
        } else if worker.deliverable_count > 0
            || matches!(
                worker.state,
                flowy_agent::ChildWorkState::Completed
                    | flowy_agent::ChildWorkState::Delivered
            )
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

impl BoardView {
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
            .map(|raw| sanitize_user_facing_summary(raw, &|k| self.t(k)))
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty() && text.as_str() != base.as_str())
            .or_else(|| {
                let sanitized =
                    sanitize_user_facing_summary(fallback, &|k| self.t(k));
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
                        .text_size(flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE)
                        .text_color(self.theme.muted())
                        .child(selectable::label(self.t(active_key))),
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
                            .text_size(
                                flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE,
                            )
                            .text_color(self.theme.muted())
                            .child(selectable::label(self.t(label_key))),
                    ),
            );
        }
        row.into_any_element()
    }
}
