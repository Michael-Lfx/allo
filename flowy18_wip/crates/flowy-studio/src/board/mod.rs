//! Progress Board root surface (`StudioSurface::Board`).
//!
//! Architecture:
//! - Sticky top header rendered OUTSIDE the scrollable body:
//!   * Scope dropdown (`全部总览` / each session) via measured `anchor_trigger`
//!     + `ActivePopover::BoardScope`.
//!   * `← 返回总览` button when viewing a single session.
//!   * Persistent `日 | 周 | 月` granularity switcher (Global) + primary action.
//! - Scrollable body (`flowy_ui::scroll_area`) backed by `BoardState::board_scroll_handle`,
//!   automatically resetting scroll offset to `(0, 0)` on scope switches.
//! - In-place routing between [`global_view`] and [`session_view`] (zero overlay
//!   side drawer replacing the canvas).

pub mod charts;
pub mod context_report;
mod global_view;
mod modal;
mod session_view;
pub mod state;
mod trace_panel;

#[cfg(test)]
mod tests;

use flowy_ui as theme;
use gpui::{
    AnyElement, App, Context, ElementId, FontWeight, Rgba, Window, div,
    prelude::*, px,
};

use crate::board::state::{BoardGranularity, BoardScope};
use crate::panel::{ActivePopover, StudioEvent, StudioPanel};
use crate::ports::{
    AgentActionKind, AgentPersonaRole, DeliverableFormat, SessionBoardGroup,
    civil_month_day_in_tz, local_days_ago, local_tz_offset_secs,
    normalize_epoch_ms, now_epoch_ms,
};

pub use state::BoardState;
pub use trace_panel::TraceFilter;

pub(in crate::board) fn effective_motion_policy(
    policy: theme::MotionPolicy,
    cx: &App,
) -> theme::MotionPolicy {
    if cx.reduce_motion() {
        theme::MotionPolicy::Reduced
    } else {
        policy
    }
}

#[derive(gpui::IntoElement)]
pub(in crate::board) struct KeyedCollapsibleReveal {
    pub(in crate::board) state_key: ElementId,
    pub(in crate::board) reveal_id: ElementId,
    pub(in crate::board) expanded: bool,
    pub(in crate::board) estimated_height: f32,
    pub(in crate::board) policy: theme::MotionPolicy,
    pub(in crate::board) content: AnyElement,
}

impl gpui::RenderOnce for KeyedCollapsibleReveal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let measured =
            window.use_keyed_state(self.state_key, cx, |_, _| 0.0_f32);
        let policy = effective_motion_policy(self.policy, cx);
        crate::motion::collapsible_reveal(
            self.reveal_id,
            self.expanded,
            measured,
            self.estimated_height,
            policy,
            self.content,
        )
    }
}

/// Localized role label key for one persona role (shared by topology, crew rows, and modals).
#[must_use]
pub const fn persona_role_label_key(role: AgentPersonaRole) -> &'static str {
    match role {
        AgentPersonaRole::Lead => "board.role_lead",
        AgentPersonaRole::Data => "board.role_data",
        AgentPersonaRole::Researcher => "board.role_researcher",
        AgentPersonaRole::Qa => "board.role_qa",
        AgentPersonaRole::Security => "board.role_security",
        AgentPersonaRole::Designer => "board.role_designer",
        AgentPersonaRole::Docs => "board.role_docs",
        AgentPersonaRole::Engineer => "board.role_engineer",
        AgentPersonaRole::Operator => "board.role_operator",
        AgentPersonaRole::Helper => "board.role_helper",
    }
}

impl StudioPanel {
    /// Renders a restrained dual-layer monochrome SVG avatar (role glyph +
    /// corner live-action badge) tinted purely with Botanical `ResolvedTheme`
    /// tokens (zero raw Unicode Emoji).
    pub(super) fn render_persona_avatar(
        &self,
        role: AgentPersonaRole,
        action: AgentActionKind,
        size_px: f32,
    ) -> AnyElement {
        let icon_px = (size_px * 0.52).round();
        let (role_icon, role_bg, role_fg): (theme::icons::Icon, Rgba, Rgba) =
            match role {
                AgentPersonaRole::Lead => (
                    theme::icons::sparkles(),
                    self.theme.viz_blue_bg(),
                    self.theme.viz_blue_ink(),
                ),
                AgentPersonaRole::Data => (
                    theme::icons::sliders_horizontal(),
                    self.theme.viz_teal_bg(),
                    self.theme.viz_teal_ink(),
                ),
                AgentPersonaRole::Researcher => (
                    theme::icons::globe(),
                    self.theme.viz_blue_bg(),
                    self.theme.viz_blue_ink(),
                ),
                AgentPersonaRole::Qa => (
                    theme::icons::list_check(),
                    self.theme.viz_green_bg(),
                    self.theme.viz_green_ink(),
                ),
                AgentPersonaRole::Security => (
                    theme::icons::eye(),
                    self.theme.viz_warn_bg(),
                    self.theme.viz_warn_ink(),
                ),
                AgentPersonaRole::Designer => (
                    theme::icons::square_pen(),
                    self.theme.viz_purple().opacity(0.14),
                    self.theme.viz_purple_ink(),
                ),
                AgentPersonaRole::Docs => (
                    theme::icons::book(),
                    self.theme.viz_teal_bg(),
                    self.theme.viz_teal_ink(),
                ),
                AgentPersonaRole::Engineer => (
                    theme::icons::workflow(),
                    self.theme.viz_blue_bg(),
                    self.theme.viz_blue_ink(),
                ),
                AgentPersonaRole::Operator => (
                    theme::icons::sliders_horizontal(),
                    self.theme.soft(),
                    self.theme.ink(),
                ),
                AgentPersonaRole::Helper => (
                    theme::icons::user(),
                    self.theme.soft(),
                    self.theme.muted(),
                ),
            };

        let policy = self.theme.motion_policy();
        let badge_sz = (size_px * 0.46).clamp(13.0, 16.0);
        let badge_icon_sz = (badge_sz * 0.62).round();
        let (badge_icon, badge_bg, badge_fg): (theme::icons::Icon, Rgba, Rgba) =
            match action {
                AgentActionKind::Thinking { .. } => (
                    theme::icons::sparkles(),
                    self.theme.viz_blue_bg(),
                    self.theme.viz_blue_ink(),
                ),
                AgentActionKind::ActingTool(_) => (
                    theme::icons::loader_circle().spinning(policy),
                    self.theme.viz_blue_bg(),
                    self.theme.viz_blue_ink(),
                ),
                AgentActionKind::Verifying => (
                    theme::icons::eye(),
                    self.theme.viz_teal_bg(),
                    self.theme.viz_teal_ink(),
                ),
                AgentActionKind::NeedsApproval => (
                    theme::icons::circle_alert(),
                    self.theme.viz_warn_bg(),
                    self.theme.viz_warn_ink(),
                ),
                AgentActionKind::Error => (
                    theme::icons::x(),
                    self.theme.viz_danger_bg(),
                    self.theme.danger(),
                ),
                AgentActionKind::Completed => (
                    theme::icons::check(),
                    self.theme.viz_green_bg(),
                    self.theme.viz_green_ink(),
                ),
                AgentActionKind::Idle => (
                    theme::icons::moon(),
                    self.theme.soft(),
                    self.theme.muted(),
                ),
            };

        div()
            .relative()
            .size(px(size_px))
            .flex_none()
            .rounded(self.theme.radius_pill())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(role_bg)
            .flex()
            .items_center()
            .justify_center()
            .child(role_icon.size(px(icon_px)).text_color(role_fg))
            .child(
                div()
                    .size(px(badge_sz))
                    .rounded(self.theme.radius_pill())
                    .border_1()
                    .border_color(self.theme.card())
                    .bg(badge_bg)
                    .absolute()
                    .bottom(px(-2.))
                    .right(px(-2.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        badge_icon.size(px(badge_icon_sz)).text_color(badge_fg),
                    ),
            )
            .into_any_element()
    }
    pub(crate) fn format_tag_label(&self, format: DeliverableFormat) -> String {
        match format {
            DeliverableFormat::Pdf => self.t("board.format_pdf"),
            DeliverableFormat::Markdown => self.t("board.format_md"),
            DeliverableFormat::CodeWeb => self.t("deliverables.kind_code"),
            DeliverableFormat::Other => self.t("deliverables.kind_file"),
            other => other.tag().to_owned(),
        }
    }

    pub(crate) fn format_relative_time(
        &self,
        updated_at: u64,
        now_ms: u64,
        tz_offset_secs: i32,
    ) -> String {
        let ts = normalize_epoch_ms(updated_at);
        if ts == 0 {
            return String::new();
        }
        let age_secs = now_ms.saturating_sub(ts) / 1_000;
        if age_secs < 60 {
            self.t("time.just_now")
        } else if age_secs < 3_600 {
            let mins = (age_secs / 60).max(1);
            self.tf("time.mins_ago", &[("n", &mins.to_string())])
        } else if age_secs < 86_400 {
            let hours = (age_secs / 3_600).max(1);
            self.tf("time.hours_ago", &[("n", &hours.to_string())])
        } else if age_secs < 30 * 86_400 {
            let days = local_days_ago(ts, now_ms, tz_offset_secs)
                .filter(|d| *d > 0)
                .map_or_else(|| (age_secs / 86_400).max(1), i64::cast_unsigned);
            self.tf("time.days_ago", &[("n", &days.to_string())])
        } else {
            let (month, day) = civil_month_day_in_tz(ts, tz_offset_secs);
            format!("{month}/{day}")
        }
    }

    /// Switches back to Global overview, closes scope popover, and scrolls to top.
    pub(crate) fn enter_board_global(&mut self, cx: &mut Context<'_, Self>) {
        if self.popover == ActivePopover::BoardScope {
            self.close_all_popovers();
        }
        self.board_state.enter_global();
        self.preview_state.clear();
        if self.board_credits.billing_mode.supports_full_billing() {
            cx.emit(StudioEvent::RefreshBoardCredits {
                dim: self.board_state.granularity.to_consumption_dim(),
                month: self.board_state.calendar_ym(),
            });
        }
        cx.notify();
    }

    /// Enters Single-Session scope, scrolls to top, and requests any missing
    /// per-turn cloud credits for tracked turns when JWT is signed in.
    pub(crate) fn enter_board_session(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.popover == ActivePopover::BoardScope {
            self.close_all_popovers();
        }
        let exists = self
            .board_snapshot
            .sessions
            .iter()
            .any(|g| g.session_id == session_id);
        if !exists {
            self.refresh_board_snapshot();
        }
        let tracked_to_fetch: Vec<String> = self
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == session_id)
            .map_or_default(|group| {
                group
                    .turn_usage_index
                    .tracked_turn_ids
                    .iter()
                    .filter(|tid| {
                        !self.board_credits.turn_usage.contains_key(*tid)
                            && !self
                                .board_credits
                                .turn_usage_loading
                                .contains(*tid)
                            && !self
                                .board_credits
                                .turn_usage_errors
                                .contains(*tid)
                    })
                    .cloned()
                    .collect()
            });

        if !self
            .board_snapshot
            .sessions
            .iter()
            .any(|g| g.session_id == session_id)
        {
            self.board_state.enter_global();
            cx.notify();
            return;
        }

        self.board_state.enter_session(session_id);
        self.preview_state.clear();
        if self.board_credits.billing_mode.supports_full_billing() {
            for turn_id in tracked_to_fetch {
                cx.emit(StudioEvent::FetchTurnUsage { turn_id });
            }
        }
        cx.notify();
    }

    /// Updates the persistent time granularity (`Day | Week | Month`) and
    /// triggers a cloud billing refresh when JWT is active.
    pub(crate) fn set_board_granularity(
        &mut self,
        granularity: BoardGranularity,
        cx: &mut Context<'_, Self>,
    ) {
        if self.board_state.granularity != granularity {
            self.board_state.granularity = granularity;
            if self.board_credits.billing_mode.supports_full_billing() {
                cx.emit(StudioEvent::RefreshBoardCredits {
                    dim: granularity.to_consumption_dim(),
                    month: self.board_state.calendar_ym(),
                });
            }
            cx.notify();
        }
    }

    /// Resolves the currently active single-session group when in `BoardScope::Session`.
    #[must_use]
    pub(crate) fn active_board_session_group(
        &self,
    ) -> Option<&SessionBoardGroup> {
        let sid = self.board_state.selected_session_id()?;
        self.board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == sid)
    }

    /// Root Progress Board surface (`StudioSurface::Board`).
    pub(crate) fn board_canvas(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let snapshot = &self.board_snapshot;
        let now_ms = if snapshot.generated_at_ms > 0 {
            snapshot.generated_at_ms
        } else {
            now_epoch_ms()
        };
        let tz_offset_secs = if snapshot.generated_at_ms > 0 {
            snapshot.tz_offset_secs
        } else {
            local_tz_offset_secs()
        };

        let active_session = self.active_board_session_group();
        let header = self.render_board_sticky_header(active_session, cx);
        let body_content = match active_session {
            Some(group) => self.render_board_session_view(
                group,
                now_ms,
                tz_offset_secs,
                cx,
            ),
            None => self.render_board_global_view(now_ms, tz_offset_secs, cx),
        };
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let body_content = if self.board_state.view_transition_epoch > 0
            && crate::motion::travel_scale(policy) > 0.0
        {
            crate::motion::view_transition_reveal(
                (
                    "board-view-transition",
                    self.board_state.view_transition_epoch,
                ),
                self.board_state.view_transition_dir,
                policy,
                body_content,
            )
        } else {
            body_content
        };

        let scrollable_body =
            theme::scroll_area("board-main-scroll", &self.theme)
                .track_scroll(&self.board_state.board_scroll_handle)
                .a11y_label(self.t("a11y.scroll_board_main"))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .viewport_style({
                    let px_pad = self.theme.space(22.);
                    let py_top = self.theme.space(16.);
                    let py_bot = self.theme.space(28.);
                    move |v| v.px(px_pad).pt(py_top).pb(py_bot)
                })
                .child(body_content);

        let weak_panel = cx.entity().downgrade();
        let root = div()
            .id("board-root")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .child(header)
            .child(theme::h_divider(&self.theme))
            .child(scrollable_body);

        theme::PrepaintBounds::new(root, move |bounds, cx| {
            let next_w = f32::from(bounds.size.width);
            if next_w >= 200.0 {
                let _ = weak_panel.update(cx, |panel, cx| {
                    if (panel.board_state.board_width_px - next_w).abs() > 2.0 {
                        panel.board_state.board_width_px = next_w;
                        cx.notify();
                    }
                });
            }
        })
        .into_any_element()
    }

    fn render_board_sticky_header(
        &self,
        active_session: Option<&SessionBoardGroup>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let scope_label = match active_session {
            None => self.t("board.scope_global"),
            Some(group) => {
                if group.child_workers.is_empty() {
                    format!(
                        "{} ({})",
                        group.title,
                        self.t("board.direct_turn_tag")
                    )
                } else {
                    format!(
                        "{} ({})",
                        group.title,
                        self.tf(
                            "board.works_short_n",
                            &[(
                                "count",
                                &group.child_workers.len().to_string()
                            )],
                        )
                    )
                }
            }
        };

        let trigger_hover_bg = self.theme.soft();
        let trigger_hover_bd = self.theme.control_border_hover();
        let scope_trigger = theme::anchor_trigger(
            theme::interactive(
                "board-scope-trigger-btn",
                self.t("board.scope_picker_a11y"),
                &self.theme,
            )
            .min_w(px(210.))
            .max_w(px(300.))
            .h(self.theme.control_height(theme::ControlSize::Small))
            .px(px(10.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(if self.popover == ActivePopover::BoardScope {
                self.theme.ink()
            } else {
                self.theme.control_border()
            })
            .bg(self.theme.card())
            .hover(move |s| {
                s.bg(trigger_hover_bg).border_color(trigger_hover_bd)
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(self.theme.helper_size())
                    .line_height(
                        self.theme
                            .control_line_height_for(theme::ControlSize::Small),
                    )
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(scope_label),
            )
            .child(
                theme::icons::chevron_down()
                    .size(px(13.))
                    .flex_none()
                    .text_color(self.theme.muted()),
            )
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.toggle_popover(ActivePopover::BoardScope);
                cx.notify();
            })),
            "board-scope-trigger",
            &self.ui,
        );

        let left_group = match active_session {
            None => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(self.theme.section_title_size())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(self.theme.ink())
                        .child(crate::selectable::label(self.t("board.title"))),
                )
                .child(scope_trigger),
            Some(group) => {
                let (dot_col, pill_bg, pill_fg, pill_text) =
                    self.session_state_visual(group);
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        theme::Button::new(
                            "board-back-global",
                            self.t("board.back_to_global"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .icon(theme::icons::arrow_left().size(px(13.)))
                        .render(
                            &self.theme,
                            cx.listener(|panel, _, _, cx| {
                                panel.enter_board_global(cx);
                            }),
                        ),
                    )
                    .child(scope_trigger)
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(self.theme.radius_pill())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .bg(self.theme.card())
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .child(group.workspace_display.clone()),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(self.theme.radius_pill())
                            .bg(pill_bg)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded(self.theme.radius_pill())
                                    .bg(dot_col),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pill_fg)
                                    .child(pill_text),
                            ),
                    )
            }
        };

        let right_group = match active_session {
            None => {
                let gran = self.board_state.granularity;
                let gran_tabs = self.render_segmented_control(
                    "board-gran-seg",
                    vec![
                        (
                            "board-gran-day",
                            self.t("board.gran_day"),
                            gran == BoardGranularity::Day,
                            false,
                            BoardGranularity::Day,
                        ),
                        (
                            "board-gran-week",
                            self.t("board.gran_week"),
                            gran == BoardGranularity::Week,
                            false,
                            BoardGranularity::Week,
                        ),
                        (
                            "board-gran-month",
                            self.t("board.gran_month"),
                            gran == BoardGranularity::Month,
                            false,
                            BoardGranularity::Month,
                        ),
                    ],
                    |panel, next, cx| {
                        panel.set_board_granularity(next, cx);
                    },
                    cx,
                );
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(gran_tabs)
                    .child(
                        theme::Button::new(
                            "board-header-new-task",
                            self.t("dock.new_task"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(|panel, _, _, cx| {
                                panel.new_task(cx);
                            }),
                        ),
                    )
            }
            Some(group) => {
                let sid_open = group.session_id.clone();
                let is_synthetic = group.is_synthetic();
                div().flex().flex_wrap().items_center().gap(px(8.)).when(
                    !is_synthetic,
                    |row| {
                        row.child(
                            theme::Button::new(
                                "board-header-open-chat",
                                self.t("board.open_chat"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .trailing_icon(
                                theme::icons::arrow_up_right().size(px(13.)),
                            )
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.open_session(&sid_open, cx);
                                }),
                            ),
                        )
                    },
                )
            }
        };

        div()
            .id("board-sticky-header")
            .w_full()
            .flex_none()
            .px(self.theme.space(22.))
            .py(self.theme.space(11.))
            .bg(self.theme.canvas())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(left_group)
            .child(right_group)
            .into_any_element()
    }

    /// Dropdown popover listing Global overview + every active session.
    pub(crate) fn board_scope_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_global = self.board_state.scope == BoardScope::Global;
        let mut list = div().w_full().flex().flex_col().gap(px(2.));

        let opt_hover_bg = self.theme.soft();
        let opt_hover_bd = self.theme.control_border_hover();
        list = list.child(
            theme::interactive(
                "board-scope-opt-global",
                self.t("board.scope_global"),
                &self.theme,
            )
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(if is_global {
                self.theme.control_border()
            } else {
                self.theme.card().opacity(0.)
            })
            .bg(if is_global {
                self.theme.soft()
            } else {
                self.theme.card().opacity(0.)
            })
            .hover(move |s| s.bg(opt_hover_bg).border_color(opt_hover_bd))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(if is_global {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(self.theme.ink())
                    .child(crate::selectable::label(
                        self.t("board.scope_global"),
                    )),
            )
            .when(is_global, |row| {
                row.child(
                    theme::icons::check()
                        .size(px(13.))
                        .text_color(self.theme.ink()),
                )
            })
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.enter_board_global(cx);
            })),
        );

        let sessions: Vec<&SessionBoardGroup> = self
            .board_snapshot
            .sessions
            .iter()
            .filter(|g| !g.archived)
            .collect();
        if !sessions.is_empty() {
            list = list
                .child(div().py(px(3.)).child(theme::h_divider(&self.theme)));
        }

        for (idx, group) in sessions.iter().enumerate() {
            let selected = self.board_state.selected_session_id()
                == Some(group.session_id.as_str());
            let (dot_col, _, _, _) = self.session_state_visual(group);
            let sid = group.session_id.clone();
            let meta = if group.child_workers.is_empty() {
                self.t("board.direct_turn_tag")
            } else {
                self.tf(
                    "board.works_short_n",
                    &[("count", &group.child_workers.len().to_string())],
                )
            };

            list = list.child(
                theme::interactive(
                    ("board-scope-opt", idx as u64),
                    group.title.clone(),
                    &self.theme,
                )
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if selected {
                    self.theme.control_border()
                } else {
                    self.theme.card().opacity(0.)
                })
                .bg(if selected {
                    self.theme.soft()
                } else {
                    self.theme.card().opacity(0.)
                })
                .hover(move |s| s.bg(opt_hover_bg).border_color(opt_hover_bd))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(7.))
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
                        .text_size(px(12.5))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(self.theme.ink())
                        .child(group.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(meta)),
                )
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        panel.enter_board_session(sid.clone(), cx);
                    },
                )),
            );
        }

        div()
            .w(px(320.))
            .p(px(6.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.modal_border())
            .bg(self.theme.card())
            .child(
                theme::scroll_area("board-scope-menu-scroll", &self.theme)
                    .a11y_label(self.t("a11y.scroll_board_scope_menu"))
                    .max_h_viewport(px(340.))
                    .child(list),
            )
            .into_any_element()
    }
}
