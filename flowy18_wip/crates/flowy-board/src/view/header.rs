//! Progress Board sticky top header, persona avatar renderer, and shared
//! deliverable-format / relative-time formatters on [`BoardView`].

use flowy_studio_ports::{
    AgentActionKind, AgentPersonaRole, DeliverableFormat, SessionBoardGroup,
    civil_month_day_in_tz, local_days_ago, normalize_epoch_ms,
};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, Rgba, div, prelude::*, px};

use super::{BoardEvent, BoardView, full_access_chip};
use crate::state::BoardGranularity;

impl BoardView {
    /// Renders a restrained dual-layer monochrome SVG avatar (role glyph +
    /// corner live-action badge) tinted purely with Botanical `ResolvedTheme`
    /// tokens (zero raw Unicode Emoji).
    pub(crate) fn render_persona_avatar(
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

    pub(super) fn render_board_sticky_header(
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

        let trigger_hover_bg = self.theme.hover_bg();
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
            .border_color(if self.data.scope_popover_open {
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
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(BoardEvent::ToggleScopePopover);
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
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .child(theme::selectable::label(self.t("board.title"))),
                )
                .child(scope_trigger),
            Some(group) => {
                let (dot_col, pill_bg, pill_fg, pill_text) =
                    self.session_state_visual(group);
                let access_chip = group.full_access.then(|| {
                    full_access_chip(
                        "board-session-full-access-badge",
                        self.t("chat.full_access"),
                        self.theme,
                    )
                });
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
                        .on_click(cx.listener(
                            |_, _, _, cx| {
                                cx.emit(BoardEvent::EnterGlobal);
                            },
                        )),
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
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(group.workspace_display.clone()),
                    )
                    .when_some(access_chip, gpui::ParentElement::child)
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
                                    .text_size(self.theme.caption_size())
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
                    |_, next, cx| {
                        cx.emit(BoardEvent::SetGranularity(next));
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
                            self.t("chat.fold_section"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .on_click(cx.listener(
                            |_, _, _, cx| {
                                cx.emit(BoardEvent::NewTask);
                            },
                        )),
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
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(BoardEvent::OpenSession(
                                        sid_open.clone(),
                                    ));
                                },
                            )),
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
}
