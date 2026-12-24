//! Band 5 of Global Progress Board: Dedicated full-width Multi-Task Status card,
//! row rendering, filter controls, and honest per-session credit tagging.

use flowy_agent::SessionTurnTracking;
use flowy_studio_ports::SessionBoardGroup;
use flowy_studio_ports::credits::{
    BillingMode, SessionCreditsCompleteness, grouped, summarize_session_credits,
};
use flowy_studio_ports::sanitize::sanitize_user_facing_summary;
use flowy_ui as theme;
use flowy_ui::motion;
use flowy_ui::prelude::*;
use flowy_ui::selectable;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Role, div, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

use crate::context_report::{context_pressure_color, peak_session_context_pct};
use crate::session_view::AgentVisualState;
use crate::state::{SessionStatusFilter, matches_session_status_filter};
use crate::view::{
    BoardEvent, BoardView, KeyedCollapsibleReveal, full_access_chip,
};

pub const MULTI_TASK_DEFAULT_VISIBLE: usize = 5;
const TASK_STRIP_ROW_PITCH_PX: f32 = 62.0;

impl BoardView {
    // -----------------------------------------------------------------------
    // Band 5: Dedicated Full-Width Multi-Task Status Card
    // -----------------------------------------------------------------------

    pub(super) fn render_multi_task_status_card(
        &self,
        sessions: &[&SessionBoardGroup],
        now_ms: u64,
        tz_offset_secs: i32,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let attn_cnt = sessions
            .iter()
            .filter(|s| {
                matches_session_status_filter(s, SessionStatusFilter::Attention)
            })
            .count();
        let run_cnt = sessions
            .iter()
            .filter(|s| {
                matches_session_status_filter(s, SessionStatusFilter::Running)
            })
            .count();
        let done_cnt = sessions
            .iter()
            .filter(|s| {
                matches_session_status_filter(s, SessionStatusFilter::Done)
            })
            .count();

        let active_filter = self.board_state.session_status_filter;
        let filtered: Vec<&SessionBoardGroup> = sessions
            .iter()
            .copied()
            .filter(|s| matches_session_status_filter(s, active_filter))
            .collect();

        let seg = self.render_segmented_control(
            "board-task-filter-seg",
            vec![
                (
                    "task-f-all",
                    self.tf(
                        "board.task_filter_all",
                        &[("count", &sessions.len().to_string())],
                    ),
                    active_filter == SessionStatusFilter::All,
                    false,
                    SessionStatusFilter::All,
                ),
                (
                    "task-f-attn",
                    self.tf(
                        "board.task_filter_attention",
                        &[("count", &attn_cnt.to_string())],
                    ),
                    active_filter == SessionStatusFilter::Attention,
                    false,
                    SessionStatusFilter::Attention,
                ),
                (
                    "task-f-run",
                    self.tf(
                        "board.task_filter_running",
                        &[("count", &run_cnt.to_string())],
                    ),
                    active_filter == SessionStatusFilter::Running,
                    false,
                    SessionStatusFilter::Running,
                ),
                (
                    "task-f-done",
                    self.tf(
                        "board.task_filter_done",
                        &[("count", &done_cnt.to_string())],
                    ),
                    active_filter == SessionStatusFilter::Done,
                    false,
                    SessionStatusFilter::Done,
                ),
            ],
            |board, next, cx| {
                board.board_state.session_status_filter = next;
                board.board_state.tasks_expanded = false;
                cx.notify();
            },
            cx,
        );

        let total_filtered = filtered.len();
        let has_overflow_tasks = total_filtered > MULTI_TASK_DEFAULT_VISIBLE;
        let ctx_window = self.active_context_window_tokens();
        let mut head_list = div().w_full().flex().flex_col().gap(px(6.));
        if filtered.is_empty() {
            head_list = head_list.child(
                div()
                    .w_full()
                    .p(self.theme.space(16.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(selectable::label(
                                self.t("board.empty_title"),
                            )),
                    )
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(selectable::label(
                                self.t("board.empty_detail"),
                            )),
                    ),
            );
        } else {
            for (idx, group) in
                filtered.iter().take(MULTI_TASK_DEFAULT_VISIBLE).enumerate()
            {
                head_list = head_list.child(self.render_task_strip_row(
                    idx,
                    group,
                    ctx_window,
                    now_ms,
                    tz_offset_secs,
                    cx,
                ));
            }
        }

        let policy = self.theme.motion_policy();
        let overflow_reveal = has_overflow_tasks.then(|| {
            let overflow_count = total_filtered - MULTI_TASK_DEFAULT_VISIBLE;
            let mut overflow_col =
                div().w_full().pt(px(6.)).flex().flex_col().gap(px(6.));
            for (rel_idx, group) in
                filtered[MULTI_TASK_DEFAULT_VISIBLE..].iter().enumerate()
            {
                let idx = MULTI_TASK_DEFAULT_VISIBLE + rel_idx;
                overflow_col = overflow_col.child(self.render_task_strip_row(
                    idx,
                    group,
                    ctx_window,
                    now_ms,
                    tz_offset_secs,
                    cx,
                ));
            }
            let estimated_h =
                (overflow_count as f32).mul_add(TASK_STRIP_ROW_PITCH_PX, 6.0);
            KeyedCollapsibleReveal {
                state_key: ("board-multi-task-overflow-h", overflow_count)
                    .into(),
                reveal_id: "board-multi-task-overflow".into(),
                expanded: self.board_state.tasks_expanded,
                estimated_height: estimated_h,
                policy,
                content: overflow_col.into_any_element(),
            }
        });

        let list = div()
            .w_full()
            .flex()
            .flex_col()
            .child(head_list)
            .when_some(overflow_reveal, gpui::ParentElement::child);

        let toggle_footer = has_overflow_tasks.then(|| {
            let expanded = self.board_state.tasks_expanded;
            let label = if expanded {
                self.t("board.tasks_collapse")
            } else {
                self.tf(
                    "board.tasks_expand_all",
                    &[("count", &total_filtered.to_string())],
                )
            };
            div()
                .w_full()
                .pt(px(4.))
                .flex()
                .justify_center()
                .child(
                    theme::Button::new("board-tasks-toggle-expand", label)
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .trailing_icon(motion::rotating_icon(
                            "board-tasks-toggle-chevron",
                            theme::icons::chevron_down()
                                .size(px(12.))
                                .flex_none(),
                            if expanded { std::f32::consts::PI } else { 0.0 },
                            policy,
                        ))
                        .on_click(cx.listener(|board, _, _, cx| {
                            board.board_state.tasks_expanded =
                                !board.board_state.tasks_expanded;
                            cx.notify();
                        })),
                )
                .into_any_element()
        });

        theme::PanelCard::new(self.t("board.multi_task_title"))
            .id("board-multi-task-band")
            .debug_selector("board-multi-task-band")
            .subtitle(self.t("board.multi_task_hint"))
            .trailing(seg)
            .child(list)
            .when_some(toggle_footer, gpui::ParentElement::child)
            .into_any_element()
    }

    fn render_task_strip_row(
        &self,
        idx: usize,
        group: &SessionBoardGroup,
        ctx_window: u64,
        now_ms: u64,
        tz_offset_secs: i32,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let (dot_color, badge_bg, badge_fg, badge_text) =
            self.session_state_visual(group);
        let peak_pct = peak_session_context_pct(
            group,
            self.data.installed_skills_count,
            ctx_window,
        );
        let gauge_color = context_pressure_color(peak_pct, self.theme);
        let rel_time =
            self.format_relative_time(group.updated_at, now_ms, tz_offset_secs);

        let sub_line = {
            let mut parts = vec![group.workspace_display.clone()];
            if let Some(note) = group
                .assistant_summary
                .as_deref()
                .map(|raw| sanitize_user_facing_summary(raw, &|k| self.t(k)))
                .or_else(|| group.preview.clone())
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(note);
            }
            if !rel_time.is_empty() {
                parts.push(rel_time);
            }
            parts.join(" | ")
        };

        let work_blocks: AnyElement = if group.child_workers.is_empty() {
            div()
                .max_w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(self.theme.caption_size())
                .text_color(self.theme.muted())
                .child(selectable::label(self.t("board.direct_turn_tag")))
                .into_any_element()
        } else {
            let mut row =
                div().flex().items_center().justify_center().gap(px(4.));
            for worker in group.child_workers.iter().take(5) {
                let block_color =
                    AgentVisualState::from_worker(worker).dot_color(self.theme);
                row = row
                    .child(div().size(px(10.)).rounded(px(3.)).bg(block_color));
            }
            row.into_any_element()
        };

        let credit_label = self.session_honest_credit_tag(group);
        let sid_click = group.session_id.clone();
        let sid_ctx = group.session_id.clone();
        let is_synthetic = group.is_synthetic();
        let mut row_a11y =
            self.tf("board.card_a11y", &[("title", &group.title)]);
        if group.full_access {
            row_a11y =
                format!("{row_a11y} \u{00b7} {}", self.t("chat.full_access"));
        }
        let access_chip = group.full_access.then(|| {
            full_access_chip(
                ("board-task-full-access", idx as u64),
                self.t("chat.full_access"),
                self.theme,
            )
        });

        // Clean 1px neutral row: ZERO `.border_l_2()`, ZERO glowing dot halos
        theme::interactive(
            ("board-task-row", idx as u64),
            row_a11y,
            &self.theme,
        )
        .w_full()
        .px(px(12.))
        .py(px(9.))
        .rounded(self.theme.radius_tile())
        .border_1()
        .border_color(self.theme.hairline())
        .bg(self.theme.canvas())
        .hover({
            let hover_bg = self.theme.hover_bg();
            let hover_border = self.theme.control_border_hover();
            move |s| s.bg(hover_bg).border_color(hover_border)
        })
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .size(px(7.))
                .flex_none()
                .rounded(self.theme.radius_pill())
                .bg(dot_color),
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
                        .w_full()
                        .min_w_0()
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
                                .text_size(self.theme.body_size())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .child(group.title.clone()),
                        )
                        .when_some(access_chip, gpui::ParentElement::child),
                )
                .child(
                    div()
                        .id(("board-task-sub", idx as u64))
                        .role(Role::Status)
                        .aria_label(sub_line.clone())
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(sub_line)
                        .test_support(),
                ),
        )
        .child(
            div()
                .w(px(90.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .max_w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(self.theme.radius_pill())
                        .bg(badge_bg)
                        .text_size(self.theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(badge_fg)
                        .child(selectable::label(badge_text)),
                ),
        )
        .child(
            div()
                .w(px(68.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(work_blocks),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(
                    div()
                        .w(px(44.))
                        .h(px(6.))
                        .rounded(self.theme.radius_pill())
                        .border_1()
                        .border_color(self.theme.hairline())
                        .bg(self.theme.card())
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(
                                    (f32::from(peak_pct)) / 100.0,
                                ))
                                .rounded(self.theme.radius_pill())
                                .bg(gauge_color),
                        ),
                )
                .child(
                    div()
                        .w(px(30.))
                        .text_right()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(format!("{peak_pct}%"))),
                ),
        )
        .child(
            div()
                .w(px(58.))
                .flex_none()
                .text_right()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(self.theme.caption_size())
                .text_color(self.theme.muted())
                .child(credit_label),
        )
        .child(
            div()
                .w(px(14.))
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .child(
                    theme::icons::arrow_right()
                        .size(px(13.))
                        .text_color(self.theme.muted()),
                ),
        )
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(BoardEvent::EnterSession(sid_click.clone()));
        }))
        .when(!is_synthetic, |el| {
            el.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, event: &gpui::MouseDownEvent, _, cx| {
                    cx.emit(BoardEvent::OpenSessionMenu {
                        session_id: sid_ctx.clone(),
                        position: event.position,
                    });
                }),
            )
        })
        .into_any_element()
    }

    pub(crate) fn session_honest_credit_tag(
        &self,
        group: &SessionBoardGroup,
    ) -> String {
        match &self.board_credits().billing_mode {
            BillingMode::CustomThirdPartyKey { .. } => {
                self.t("board.credit_tag_byok")
            }
            BillingMode::FlowyApiKey => self.t("board.credit_tag_login"),
            BillingMode::SignedOut => self.t("board.billing_signed_out"),
            BillingMode::FlowyCloudJwt => match group.turn_usage_index.tracking
            {
                SessionTurnTracking::Empty => "—".to_owned(),
                SessionTurnTracking::UntrackedLegacy => {
                    self.t("board.credit_tag_untracked")
                }
                SessionTurnTracking::Ready | SessionTurnTracking::Partial => {
                    let summary = summarize_session_credits(
                        &group.turn_usage_index,
                        &self.board_credits().turn_usage,
                    );
                    if summary.loaded_turns == 0 {
                        self.tf(
                            "board.turns_count_short",
                            &[(
                                "count",
                                &summary.total_tracked_turns.to_string(),
                            )],
                        )
                    } else if summary.completeness
                        == SessionCreditsCompleteness::Complete
                    {
                        grouped(summary.total_credits)
                    } else {
                        format!("{}+", grouped(summary.total_credits))
                    }
                }
            },
        }
    }
}
