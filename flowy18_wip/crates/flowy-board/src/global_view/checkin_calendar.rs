//! Band 3 (right) of Global Progress Board: Automatic Check-in Calendar,
//! month navigation, and local check-in timestamp formatting.

use std::collections::HashMap;

use chrono::{Datelike, Local, NaiveDate};
use flowy_studio_ports::credits::{
    AutoCheckinState, BillingMode, CheckinDayEntry, RemoteLoadState, grouped,
};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, Role, div, prelude::*, px};
use gpui_kit::base::TestSupportExt as _;

use super::parse_cloud_timestamp_to_local;
use crate::view::{BoardEvent, BoardView};

/// Formats a check-in timestamp into compact local `HH:MM` so the green status
/// banner never overflows across narrow viewports or verbose locales.
pub fn format_checkin_local_hm(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(local) = parse_cloud_timestamp_to_local(trimmed) {
        return local.format("%H:%M").to_string();
    }
    if trimmed
        .as_bytes()
        .get(10)
        .is_some_and(|b| *b == b'T' || *b == b' ')
        && let Some(hm) = trimmed.get(11..16)
    {
        return hm.to_owned();
    }
    trimmed.to_owned()
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month >= 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let Some(first_next) = NaiveDate::from_ymd_opt(next_y, next_m, 1) else {
        return 30;
    };
    first_next.pred_opt().map_or(30, |last_day| last_day.day())
}

fn month_first_weekday_monday0(year: i32, month: u32) -> usize {
    NaiveDate::from_ymd_opt(year, month, 1)
        .map_or(0, |d| d.weekday().num_days_from_monday() as usize)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckinDayStatus {
    /// Confirmed by server monthly check-in history with its recorded grant.
    Recorded(i64),
    /// Synthesized for today from `AutoCheckinState::Completed` while monthly
    /// history is still loading or has not yet returned today's entry.
    CompletedToday { credits_granted: i64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EffectiveCheckinMonth {
    day_records: HashMap<u32, CheckinDayStatus>,
    checked_in_month: usize,
    total_checkin_days: Option<i64>,
}

fn resolve_effective_checkin_month(
    checkin_days: &RemoteLoadState<Vec<CheckinDayEntry>>,
    checkin_state: &AutoCheckinState,
    total_checkin_days: Option<i64>,
    is_current_month: bool,
    today_num: u32,
) -> EffectiveCheckinMonth {
    let mut day_records = HashMap::new();
    if let Some(entries) = checkin_days.data() {
        for entry in entries {
            if entry.day > 0 {
                day_records.insert(
                    entry.day,
                    CheckinDayStatus::Recorded(entry.granted_points.max(0)),
                );
            }
        }
    }
    if is_current_month
        && today_num > 0
        && let AutoCheckinState::Completed {
            credits_granted, ..
        } = checkin_state
    {
        day_records.entry(today_num).or_insert_with(|| {
            CheckinDayStatus::CompletedToday {
                credits_granted: (*credits_granted).max(0),
            }
        });
    }
    let checked_in_month = day_records.len();
    let checked_in_month_i64 =
        i64::try_from(checked_in_month).unwrap_or(i64::MAX);
    let adjusted_total =
        total_checkin_days.map(|total| total.max(checked_in_month_i64));
    EffectiveCheckinMonth {
        day_records,
        checked_in_month,
        total_checkin_days: adjusted_total,
    }
}

impl BoardView {
    pub(super) fn render_checkin_calendar_card(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        match &self.board_credits().billing_mode {
            BillingMode::FlowyApiKey => {
                let bal = self
                    .board_credits()
                    .balance
                    .format_label(|k| self.i18n.t(k));
                return self.render_degraded_card(
                    self.t("board.checkin_title"),
                    self.t("board.billing_flowy_key_tag"),
                    self.t("board.checkin_degrade_flowy_key_title"),
                    self.tf(
                        "board.checkin_degrade_flowy_key_desc",
                        &[("balance", &bal)],
                    ),
                );
            }
            BillingMode::CustomThirdPartyKey { provider } => {
                let provider_label = if provider.trim().is_empty() {
                    self.t("board.billing_byok_generic")
                } else {
                    provider.clone()
                };
                return self.render_degraded_card(
                    self.t("board.checkin_title"),
                    self.t("board.billing_byok_mode_tag"),
                    self.t("board.checkin_degrade_byok_title"),
                    self.tf(
                        "board.checkin_degrade_byok_desc",
                        &[("provider", &provider_label)],
                    ),
                );
            }
            BillingMode::SignedOut => {
                return self.render_degraded_card(
                    self.t("board.checkin_title"),
                    self.t("board.billing_signed_out"),
                    self.t("board.checkin_degrade_signed_out_title"),
                    self.t("board.checkin_degrade_signed_out_desc"),
                );
            }
            BillingMode::FlowyCloudJwt => {}
        }

        let now = Local::now();
        let cur_y = now.year();
        let cur_m = now.month();
        let today_num = now.day();
        let cal_y = self.board_state.cal_year;
        let cal_m = self.board_state.cal_month;
        let is_current_month = cal_y == cur_y && cal_m == cur_m;

        let effective = resolve_effective_checkin_month(
            &self.board_credits().checkin_days,
            &self.board_credits().checkin_state,
            self.board_credits().total_checkin_days,
            is_current_month,
            today_num,
        );
        let day_records = effective.day_records;
        let checked_in_month = effective.checked_in_month;
        let total_days_label = if checked_in_month == 0
            && self.board_credits().checkin_days.is_loading()
        {
            self.t("credits.loading")
        } else {
            match effective.total_checkin_days {
                Some(total) if checked_in_month == 1 => self.tf(
                    "board.checkin_month_and_total_one",
                    &[("total", &total.max(0).to_string())],
                ),
                Some(total) => self.tf(
                    "board.checkin_month_and_total",
                    &[
                        ("month", &checked_in_month.to_string()),
                        ("total", &total.max(0).to_string()),
                    ],
                ),
                None if checked_in_month == 1 => {
                    self.t("board.checkin_month_only_one")
                }
                None => self.tf(
                    "board.checkin_month_only",
                    &[("month", &checked_in_month.to_string())],
                ),
            }
        };

        let banner: AnyElement = match &self.board_credits().checkin_state {
            AutoCheckinState::Completed {
                credits_granted,
                checked_at,
                ..
            } => {
                let text = if *credits_granted > 0 {
                    self.tf(
                        "board.checkin_auto_done_granted",
                        &[("points", &grouped(credits_granted.unsigned_abs()))],
                    )
                } else {
                    self.t("board.checkin_auto_done")
                };
                let time_hint = checked_at
                    .as_deref()
                    .map_or_default(format_checkin_local_hm);
                div()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.viz_green().opacity(0.32))
                    .bg(self.theme.viz_green_bg())
                    .overflow_hidden()
                    .flex()
                    .flex_wrap()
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
                                theme::icons::check()
                                    .size(px(13.))
                                    .flex_none()
                                    .text_color(self.theme.viz_green_ink()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.viz_green_ink())
                                    .child(selectable::label(text)),
                            ),
                    )
                    .when(!time_hint.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(self.theme.muted())
                                .child(time_hint),
                        )
                    })
                    .into_any_element()
            }
            AutoCheckinState::Failed => div()
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(self.theme.viz_warn().opacity(0.36))
                .bg(self.theme.viz_warn_bg())
                .overflow_hidden()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.viz_warn_ink())
                        .child(selectable::label(
                            self.t("board.checkin_auto_failed"),
                        )),
                )
                .child(
                    theme::Button::new(
                        "board-retry-checkin",
                        self.t("board.checkin_retry"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.emit(BoardEvent::RetryDailyCheckin);
                        },
                    )),
                )
                .into_any_element(),
            AutoCheckinState::InFlight | AutoCheckinState::Idle => div()
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.canvas())
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    theme::icons::loader_circle()
                        .size(px(12.))
                        .spinning(self.theme.motion_policy())
                        .text_color(self.theme.muted()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(selectable::label(
                            self.t("board.checkin_auto_syncing"),
                        )),
                )
                .into_any_element(),
        };

        let dow_keys = [
            "board.dow_mon",
            "board.dow_tue",
            "board.dow_wed",
            "board.dow_thu",
            "board.dow_fri",
            "board.dow_sat",
            "board.dow_sun",
        ];
        let mut dow_row = div().w_full().flex().flex_row().gap(px(4.));
        for key in dow_keys {
            dow_row = dow_row.child(
                div()
                    .flex_1()
                    .text_center()
                    .text_size(px(10.5))
                    .text_color(self.theme.muted())
                    .child(selectable::label(self.t(key))),
            );
        }

        let start_offset = month_first_weekday_monday0(cal_y, cal_m);
        let total_days = days_in_month(cal_y, cal_m) as usize;
        let total_cells = (start_offset + total_days).div_ceil(7) * 7;
        let mut weeks_col = div().w_full().flex().flex_col().gap(px(4.));

        for week_start in (0..total_cells).step_by(7) {
            let mut week_row = div().w_full().flex().flex_row().gap(px(4.));
            for offset in 0..7 {
                let slot = week_start + offset;
                if slot < start_offset || slot >= start_offset + total_days {
                    week_row = week_row.child(div().flex_1().h(px(28.)));
                    continue;
                }
                let day_num = (slot - start_offset + 1) as u32;
                let checked = day_records.contains_key(&day_num);
                let is_today = is_current_month && day_num == today_num;
                let is_future = is_current_month && day_num > today_num;
                let is_selected =
                    self.board_state.cal_selected_day == Some(day_num);

                let bg = if is_selected {
                    self.theme.viz_blue_bg()
                } else if checked {
                    self.theme.viz_green_bg()
                } else {
                    self.theme.card().opacity(0.)
                };
                let border = if is_selected {
                    self.theme.viz_blue()
                } else if is_today {
                    self.theme.ink()
                } else if checked {
                    self.theme.viz_green().opacity(0.35)
                } else {
                    self.theme.hairline().opacity(0.)
                };
                let fg = if is_future {
                    self.theme.muted().opacity(0.45)
                } else if checked {
                    self.theme.status_verified()
                } else if is_today || is_selected {
                    self.theme.ink()
                } else {
                    self.theme.muted()
                };

                let cell = theme::interactive(
                    ("board-cal-day", u64::from(day_num)),
                    format!("{cal_y}-{cal_m:02}-{day_num:02}"),
                    &self.theme,
                )
                .flex_1()
                .h(px(28.))
                .rounded(px(7.))
                .border_1()
                .border_color(border)
                .bg(bg)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .font_weight(if checked || is_today {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(fg)
                .child(day_num.to_string())
                .when(checked, |c| {
                    c.child(
                        div()
                            .size(px(4.))
                            .rounded(self.theme.radius_pill())
                            .bg(self.theme.status_verified()),
                    )
                })
                .on_click(cx.listener(
                    move |board, _, _, cx| {
                        board.board_state.cal_selected_day = Some(day_num);
                        cx.notify();
                    },
                ));
                week_row = week_row.child(cell);
            }
            weeks_col = weeks_col.child(week_row);
        }

        let selected_day = self
            .board_state
            .cal_selected_day
            .unwrap_or(if is_current_month { today_num } else { 1 });
        let detail_text = match day_records.get(&selected_day) {
            Some(&CheckinDayStatus::Recorded(points)) => {
                let pts = grouped(points as u64);
                self.tf(
                    "board.checkin_day_detail_ok",
                    &[
                        ("month", &cal_m.to_string()),
                        ("day", &selected_day.to_string()),
                        ("points", &pts),
                    ],
                )
            }
            Some(&CheckinDayStatus::CompletedToday { credits_granted }) => {
                if credits_granted > 0 {
                    let pts = grouped(credits_granted as u64);
                    self.tf(
                        "board.checkin_day_detail_ok",
                        &[
                            ("month", &cal_m.to_string()),
                            ("day", &selected_day.to_string()),
                            ("points", &pts),
                        ],
                    )
                } else {
                    self.t("board.checkin_auto_done")
                }
            }
            None if is_current_month && selected_day > today_num => self.tf(
                "board.checkin_day_detail_future",
                &[
                    ("month", &cal_m.to_string()),
                    ("day", &selected_day.to_string()),
                ],
            ),
            None => self.tf(
                "board.checkin_day_detail_none",
                &[
                    ("month", &cal_m.to_string()),
                    ("day", &selected_day.to_string()),
                ],
            ),
        };

        let header_leading = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.ink())
                    .child(selectable::label(self.t("board.checkin_title"))),
            )
            .child(
                div()
                    .id("board-checkin-total-days")
                    .role(Role::Status)
                    .aria_label(total_days_label.clone())
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(self.theme.muted())
                    .child(total_days_label)
                    .test_support(),
            );
        let month_nav = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                theme::IconButton::new(
                    "board-cal-prev",
                    self.t("board.cal_prev_month"),
                    theme::icons::chevron_left().size(px(13.)),
                )
                .framed()
                .extent(px(24.))
                .on_click(cx.listener(
                    move |board, _, _, cx| {
                        if let Some(ym) = board
                            .board_state
                            .shift_calendar_month(-1, cur_y, cur_m)
                        {
                            let dim = board
                                .board_state
                                .granularity
                                .to_consumption_dim();
                            cx.emit(BoardEvent::RefreshBoardCredits {
                                dim,
                                month: ym,
                            });
                            cx.notify();
                        }
                    },
                )),
            )
            .child(
                div()
                    .min_w(px(68.))
                    .text_center()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.ink())
                    .child(selectable::label(format!("{cal_y}-{cal_m:02}"))),
            )
            .child(
                theme::IconButton::new(
                    "board-cal-next",
                    self.t("board.cal_next_month"),
                    theme::icons::chevron_right().size(px(13.)),
                )
                .framed()
                .extent(px(24.))
                .disabled(is_current_month)
                .on_click(cx.listener(
                    move |board, _, _, cx| {
                        if let Some(ym) = board
                            .board_state
                            .shift_calendar_month(1, cur_y, cur_m)
                        {
                            let dim = board
                                .board_state
                                .granularity
                                .to_consumption_dim();
                            cx.emit(BoardEvent::RefreshBoardCredits {
                                dim,
                                month: ym,
                            });
                            cx.notify();
                        }
                    },
                )),
            );

        theme::PanelCard::new("")
            .header_leading(header_leading)
            .trailing(month_nav)
            .h_full()
            .justify_between()
            .child(banner)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(dow_row)
                    .child(weeks_col),
            )
            .child(
                div()
                    .w_full()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(selectable::label(detail_text)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod checkin_calendar_tests {
    use flowy_studio_ports::credits::{
        AutoCheckinState, CheckinDayEntry, RemoteLoadState,
    };

    use super::{CheckinDayStatus, resolve_effective_checkin_month};

    #[test]
    fn completed_auto_checkin_syncs_today_while_history_loading_or_stale() {
        let completed = AutoCheckinState::Completed {
            credits_granted: 50,
            checked_at: Some("2026-12-12T08:30:00Z".into()),
            already_checked: false,
        };

        // While monthly checkin_days is still Loading, today is counted and highlighted.
        let while_loading = resolve_effective_checkin_month(
            &RemoteLoadState::Loading,
            &completed,
            Some(0),
            true,
            12,
        );
        assert_eq!(while_loading.checked_in_month, 1);
        assert_eq!(while_loading.total_checkin_days, Some(1));
        assert_eq!(
            while_loading.day_records.get(&12),
            Some(&CheckinDayStatus::CompletedToday {
                credits_granted: 50
            })
        );

        // When monthly history is Ready without today yet, today is merged cleanly.
        let stale_ready = resolve_effective_checkin_month(
            &RemoteLoadState::Ready(vec![CheckinDayEntry {
                day: 3,
                granted_points: 100,
                ..CheckinDayEntry::default()
            }]),
            &AutoCheckinState::Completed {
                credits_granted: 0,
                checked_at: None,
                already_checked: true,
            },
            Some(1),
            true,
            12,
        );
        assert_eq!(stale_ready.checked_in_month, 2);
        assert_eq!(stale_ready.total_checkin_days, Some(2));
        assert_eq!(
            stale_ready.day_records.get(&3),
            Some(&CheckinDayStatus::Recorded(100))
        );
        assert_eq!(
            stale_ready.day_records.get(&12),
            Some(&CheckinDayStatus::CompletedToday { credits_granted: 0 })
        );

        // When server history already includes today, authoritative server grant wins with zero double-count.
        let caught_up = resolve_effective_checkin_month(
            &RemoteLoadState::Ready(vec![CheckinDayEntry {
                day: 12,
                granted_points: 200,
                ..CheckinDayEntry::default()
            }]),
            &AutoCheckinState::Completed {
                credits_granted: 0,
                checked_at: None,
                already_checked: true,
            },
            Some(5),
            true,
            12,
        );
        assert_eq!(caught_up.checked_in_month, 1);
        assert_eq!(caught_up.total_checkin_days, Some(5));
        assert_eq!(
            caught_up.day_records.get(&12),
            Some(&CheckinDayStatus::Recorded(200))
        );
    }

    #[test]
    fn completed_auto_checkin_does_not_leak_to_other_months_or_incomplete_states()
     {
        let completed = AutoCheckinState::Completed {
            credits_granted: 50,
            checked_at: None,
            already_checked: false,
        };
        let previous_month = resolve_effective_checkin_month(
            &RemoteLoadState::Loading,
            &completed,
            Some(4),
            false,
            12,
        );
        assert_eq!(previous_month.checked_in_month, 0);
        assert!(!previous_month.day_records.contains_key(&12));

        for state in [
            AutoCheckinState::Idle,
            AutoCheckinState::InFlight,
            AutoCheckinState::Failed,
        ] {
            let not_done = resolve_effective_checkin_month(
                &RemoteLoadState::Loading,
                &state,
                None,
                true,
                12,
            );
            assert_eq!(not_done.checked_in_month, 0);
            assert!(!not_done.day_records.contains_key(&12));
        }
    }
}
