//! Band 5 of Global Progress Board: Dedicated full-width Multi-Task Status card,
//! row rendering, filter controls, and honest per-session credit tagging.

use flowy_agent::SessionTurnTracking;
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Role, div, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

use crate::board::context_report::{
    context_pressure_color, peak_session_context_pct,
};
use crate::board::session_view::AgentVisualState;
use crate::board::state::{SessionStatusFilter, matches_session_status_filter};
use crate::credits::{BillingMode, grouped};
use crate::panel::{StudioEvent, StudioPanel};
use crate::ports::SessionBoardGroup;

pub(in crate::board) const MULTI_TASK_DEFAULT_VISIBLE: usize = 5;
const TASK_STRIP_ROW_PITCH_PX: f32 = 62.0;

impl StudioPanel {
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
            |panel, next, cx| {
                panel.board_state.session_status_filter = next;
                panel.board_state.tasks_expanded = false;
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
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.empty_title"),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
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
            crate::board::KeyedCollapsibleReveal {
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
                        .trailing_icon(crate::motion::rotating_icon(
                            "board-tasks-toggle-chevron",
                            theme::icons::chevron_down()
                                .size(px(12.))
                                .flex_none(),
                            if expanded { std::f32::consts::PI } else { 0.0 },
                            policy,
                        ))
                        .render(
                            &self.theme,
                            cx.listener(|panel, _, _, cx| {
                                panel.board_state.tasks_expanded =
                                    !panel.board_state.tasks_expanded;
                                cx.notify();
                            }),
                        ),
                )
                .into_any_element()
        });

        div()
            .id("board-multi-task-band")
            .debug_selector(|| "board-multi-task-band".to_owned())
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
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::label(
                                        self.t("board.multi_task_title"),
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(
                                        self.t("board.multi_task_hint"),
                                    )),
                            ),
                    )
                    .child(seg),
            )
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
            self.installed_skills.len(),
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
                .map(|raw| {
                    crate::sanitize_user_facing_summary(raw, &|k| self.t(k))
                })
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
                .text_size(px(11.))
                .text_color(self.theme.muted())
                .child(crate::selectable::label(
                    self.t("board.direct_turn_tag"),
                ))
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

        // Clean 1px neutral row: ZERO `.border_l_2()`, ZERO glowing dot halos
        theme::interactive(
            ("board-task-row", idx as u64),
            self.tf("board.card_a11y", &[("title", &group.title)]),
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
            let hover_bg = self.theme.soft();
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
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .child(group.title.clone()),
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
                        .text_size(px(11.5))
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
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(badge_fg)
                        .child(crate::selectable::label(badge_text)),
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
                        .text_size(px(11.))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(format!(
                            "{peak_pct}%"
                        ))),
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
                .text_size(px(11.))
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
        .on_click(cx.listener(move |panel, _, _, cx| {
            panel.enter_board_session(sid_click.clone(), cx);
        }))
        .when(!is_synthetic, |el| {
            el.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, event: &gpui::MouseDownEvent, _, cx| {
                    cx.emit(StudioEvent::OpenSessionMenu {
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
        match &self.board_credits.billing_mode {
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
                    let mut sum = 0_u64;
                    let mut fetched = 0_usize;
                    for tid in &group.turn_usage_index.tracked_turn_ids {
                        if let Some(usage) =
                            self.board_credits.turn_usage.get(tid)
                        {
                            sum += usage.credits_consumed.max(0) as u64;
                            fetched += 1;
                        }
                    }
                    if fetched == 0 {
                        self.tf(
                            "board.turns_count_short",
                            &[(
                                "count",
                                &group
                                    .turn_usage_index
                                    .tracked_turn_ids
                                    .len()
                                    .to_string(),
                            )],
                        )
                    } else if group.turn_usage_index.tracking
                        == SessionTurnTracking::Partial
                    {
                        format!("{}+", grouped(sum))
                    } else {
                        grouped(sum)
                    }
                }
            },
        }
    }
}
