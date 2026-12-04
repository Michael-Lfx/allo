//! Global Overview surface for the Progress Board (`BoardScope::Global`).
//!
//! Structured in 6 semantically grouped, height-balanced bands aligned with `DESIGN.md`:
//! - Band 1: 4 equal-height causal icon-free KPI cards with interactive X/Y sparklines.
//! - Band 2: 1:1:1 equal-height Visualization Trio (Model Call Distribution /
//!   Work Access Mix + Spendable Credits Mix + 24-Hour Active Rhythm).
//! - Band 3: Activity Heatmap + 4-stat summary / period bars (left) paired with
//!   Automatic Check-in Calendar (right, local `HH:MM` timestamp & 2-char English weekdays).
//! - Band 4: 1:1 equal-height Local Insights Duo (Workspace Health +
//!   Deliverable Formats / Top Skills).
//! - Band 5: Dedicated full-width Multi-Task Status card (default 5 rows with
//!   Expand/Collapse toggle and fixed-width right-hand status/work/context/credit ruler columns).
//! - Band 6 (`FlowyCloudJwt` only): Dedicated full-width `224px` fixed-height
//!   credits ledger with contained nested scroll, local timestamps, and localized reasons.

use std::collections::{BTreeMap, HashMap};

use chrono::{
    DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone, Utc,
};
use flowy_agent::SessionTurnTracking;
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Rgba, Role, div, prelude::*,
    px,
};
use gpui_kit::base::TestSupportExt as _;

use crate::board::charts::{
    BarDatum, DonutSlice, HeatmapCell, InteractiveBarChart, InteractiveDonut,
    InteractiveHeatmapGrid, InteractiveSparkline, SparkPoint,
    compute_heatmap_layout, proportional_hbar_row,
};
use crate::board::context_report::{
    context_pressure_color, peak_session_context_pct,
};
use crate::board::session_view::AgentVisualState;
use crate::board::state::{
    ActivityMetric, BoardGranularity, DeliverableSubTab, LedgerFilter,
    TaskFilter, is_wide_board_layout, matches_task_filter,
};
use crate::credits::{
    AutoCheckinState, BillingMode, CreditsViewState, LedgerEntry,
    RemoteLoadState, grouped,
};
use crate::panel::{StudioEvent, StudioPanel};
use crate::ports::{DeliverableFormat, SessionBoardGroup};

const LEDGER_FIXED_HEIGHT_PX: f32 = 224.0;
pub(super) const MULTI_TASK_DEFAULT_VISIBLE: usize = 5;
const TASK_STRIP_ROW_PITCH_PX: f32 = 62.0;

/// Parses RFC3339 (with explicit offset/`Z`) or naive UTC ISO-8601 timestamps
/// returned by `FlowyClaw` (e.g. `2026-12-03T01:25:16.247496`) into local time.
pub(super) fn parse_cloud_timestamp_to_local(
    raw: &str,
) -> Option<DateTime<Local>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Local));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(Utc.from_utc_datetime(&naive).with_timezone(&Local));
        }
    }
    None
}

/// Formats a check-in timestamp into compact local `HH:MM` so the green status
/// banner never overflows across narrow viewports or verbose locales.
pub(super) fn format_checkin_local_hm(raw: &str) -> String {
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

/// Formats a ledger event timestamp into compact local `MM-DD HH:MM` (or
/// `YYYY-MM-DD HH:MM` when from another year).
pub(super) fn format_ledger_local_time(raw: &str, current_year: i32) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "—".to_owned();
    }
    if let Some(local) = parse_cloud_timestamp_to_local(trimmed) {
        return if local.year() == current_year {
            local.format("%m-%d %H:%M").to_string()
        } else {
            local.format("%Y-%m-%d %H:%M").to_string()
        };
    }
    if NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").is_ok() {
        return trimmed.to_owned();
    }
    trimmed.to_owned()
}

/// Formats an optional batch expiry date/timestamp into compact local display.
pub(super) fn format_ledger_expire_time(
    raw: Option<&str>,
    current_year: i32,
) -> String {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "—".to_owned();
    };
    if NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").is_ok() {
        return trimmed.to_owned();
    }
    format_ledger_local_time(trimmed, current_year)
}

/// Maps known `FlowyClaw` ledger reason codes to localized i18n keys.
pub(super) fn ledger_reason_i18n_key(raw: &str) -> Option<&'static str> {
    let norm = raw.trim().to_ascii_lowercase();
    match norm.as_str() {
        "consume" | "consume_model" | "model_consume" | "model_call"
        | "llm_consume" => Some("board.ledger_reason_consume_model"),
        "daily_checkin" | "checkin" | "check_in" | "checkin_grant" => {
            Some("board.ledger_reason_daily_checkin")
        }
        "plan_grant" | "subscription_grant" | "membership_grant" => {
            Some("board.ledger_reason_plan_grant")
        }
        "pack_grant" | "topup" | "top_up" | "recharge" | "addon_grant" => {
            Some("board.ledger_reason_pack_grant")
        }
        "signup_grant" | "register_grant" | "welcome_grant" => {
            Some("board.ledger_reason_signup_grant")
        }
        "invite_reward" | "referral_reward" | "invite_grant" => {
            Some("board.ledger_reason_invite_reward")
        }
        "refund" | "credit_refund" => Some("board.ledger_reason_refund"),
        "expire" | "expired" | "batch_expire" => {
            Some("board.ledger_reason_expire")
        }
        "admin_adjust" | "manual_adjust" | "adjust" => {
            Some("board.ledger_reason_adjust")
        }
        _ => None,
    }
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

fn heatmap_level(value: u64, max_value: u64) -> u8 {
    if value == 0 || max_value == 0 {
        return 0;
    }
    let ratio = (value as f64) / (max_value as f64);
    if ratio > 0.72 {
        4
    } else if ratio > 0.45 {
        3
    } else if ratio > 0.20 {
        2
    } else {
        1
    }
}

fn format_signed_credits(delta: i64) -> String {
    if delta >= 0 {
        format!("+{}", grouped(delta.unsigned_abs()))
    } else {
        format!("-{}", grouped(delta.unsigned_abs()))
    }
}

fn localized_usage_title(
    item: &crate::UsageTypeSummary,
    locale: flowy_i18n::Locale,
) -> String {
    let preferred = match locale {
        flowy_i18n::Locale::ZhCn
        | flowy_i18n::Locale::ZhTw
        | flowy_i18n::Locale::ZhHk => item.title.as_str(),
        flowy_i18n::Locale::Ja => item.title_ja.as_str(),
        _ => item.title_en.as_str(),
    };
    let trimmed = preferred.trim();
    if !trimmed.is_empty() {
        trimmed.to_owned()
    } else if !item.title_en.trim().is_empty() {
        item.title_en.trim().to_owned()
    } else if !item.title.trim().is_empty() {
        item.title.trim().to_owned()
    } else {
        item.kind.clone()
    }
}

fn localized_ledger_explanation(
    entry: &LedgerEntry,
    locale: flowy_i18n::Locale,
) -> String {
    let preferred = match locale {
        flowy_i18n::Locale::ZhCn
        | flowy_i18n::Locale::ZhTw
        | flowy_i18n::Locale::ZhHk => entry.explanation.as_str(),
        flowy_i18n::Locale::Ja => entry.explanation_ja.as_str(),
        _ => entry.explanation_en.as_str(),
    };
    let trimmed = preferred.trim();
    if !trimmed.is_empty() {
        trimmed.to_owned()
    } else if !entry.explanation_en.trim().is_empty() {
        entry.explanation_en.trim().to_owned()
    } else if !entry.explanation.trim().is_empty() {
        entry.explanation.trim().to_owned()
    } else {
        entry.reason.clone()
    }
}

const fn is_ledger_grant(entry: &LedgerEntry) -> bool {
    entry.delta > 0
}

const fn is_ledger_consume(entry: &LedgerEntry) -> bool {
    entry.delta < 0
}

impl StudioPanel {
    /// Renders all bands of the Global Progress Board (`BoardScope::Global`).
    pub(crate) fn render_board_global_view(
        &self,
        now_ms: u64,
        tz_offset_secs: i32,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let wide = is_wide_board_layout(self.board_state.board_width_px);
        let sessions: Vec<&SessionBoardGroup> = self
            .board_snapshot
            .sessions
            .iter()
            .filter(|group| !group.archived)
            .collect();

        let attention_strip = self.render_global_attention_strip(&sessions, cx);
        let band1_kpis = self.render_global_kpi_band(&sessions, wide);
        let band2_charts = self.render_global_charts_trio_band(wide);
        let band3_activity =
            self.render_global_activity_and_checkin_band(wide, cx);
        let band4_local_duo =
            self.render_global_local_insights_duo_band(&sessions, wide, cx);
        let band5_tasks = self.render_multi_task_status_card(
            &sessions,
            now_ms,
            tz_offset_secs,
            cx,
        );

        let mut root = div()
            .id("board-global-body")
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(14.))
            .when_some(attention_strip, gpui::ParentElement::child)
            .child(band1_kpis)
            .child(band2_charts)
            .child(band3_activity)
            .child(band4_local_duo)
            .child(band5_tasks);

        if self.board_credits.billing_mode.supports_full_billing() {
            root = root.child(self.render_global_dedicated_ledger_band(cx));
        }

        root.into_any_element()
    }

    /// Above-the-fold calm attention locate strip mounted ONLY when active
    /// sessions carry pending confirmations or error attention items. Preserves
    /// Entry 3 of the 4-entry attention-navigation contract (`ux06` / dual-card).
    fn render_global_attention_strip(
        &self,
        sessions: &[&SessionBoardGroup],
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let mut items: Vec<&flowy_agent::AttentionItem> = Vec::new();
        for group in sessions {
            if let Some(attns) = self
                .board_snapshot
                .session_attentions
                .get(&group.session_id)
            {
                for item in attns.iter().take(3) {
                    items.push(item);
                    if items.len() >= 6 {
                        break;
                    }
                }
            }
            if items.len() >= 6 {
                break;
            }
        }
        if items.is_empty() {
            return None;
        }

        let item_count = items.len();
        let mut chips = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.));
        for (idx, item) in items.into_iter().enumerate() {
            let is_err = item.severity == flowy_agent::AttentionSeverity::Error;
            let dot_fg = if is_err {
                self.theme.danger()
            } else {
                self.theme.status_attention()
            };
            let state_key = match item.kind {
                flowy_agent::AttentionKind::NeedsVerification => {
                    "chat.status_needs_verification"
                }
                flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                    "notice.legacy_waiting_no_card"
                }
                flowy_agent::AttentionKind::Failed
                | flowy_agent::AttentionKind::VerificationFailed => {
                    "chat.status_error"
                }
                _ => "board.badge_approval",
            };
            let label = if item.title.trim().is_empty() {
                self.t(state_key)
            } else {
                crate::ports::redact_trace_text(item.title.trim())
            };
            let nav_target =
                crate::work_actions::AttentionNavTarget::from_item(item);
            let a11y = self.tf(
                "a11y.board_attention_target_titled",
                &[("title", label.as_str())],
            );
            chips = chips.child(
                theme::interactive(
                    ("board-attn-chip", idx as u64),
                    a11y,
                    &self.theme,
                )
                .debug_selector(|| "board-attention-target-chip".to_owned())
                .max_w(px(260.))
                .px(px(9.))
                .py(px(3.))
                .rounded_full()
                .border_1()
                .border_color(dot_fg.opacity(0.45))
                .bg(self.theme.canvas())
                .cursor_pointer()
                .hover({
                    let hover_bg = self.theme.soft();
                    let hover_border = self.theme.control_border_hover();
                    move |s| s.bg(hover_bg).border_color(hover_border)
                })
                .flex()
                .items_center()
                .gap(px(5.))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(dot_fg))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .child(label),
                )
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        cx.stop_propagation();
                        panel.close_board_drawer(cx);
                        panel.open_attention_target(nav_target.clone(), cx);
                    },
                )),
            );
        }

        Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .rounded(self.theme.radius_tile())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.card())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(self.tf(
                            "board.task_filter_attention",
                            &[("count", &item_count.to_string())],
                        ))),
                )
                .child(chips)
                .into_any_element(),
        )
    }

    // -----------------------------------------------------------------------
    // Band 1: 4 Causal Icon-Free KPI Cards with Interactive X/Y Sparklines
    // -----------------------------------------------------------------------

    fn render_global_kpi_band(
        &self,
        sessions: &[&SessionBoardGroup],
        wide: bool,
    ) -> AnyElement {
        let gran = self.board_state.granularity;
        let period_tag = match gran {
            BoardGranularity::Day => self.t("board.period_tag_day"),
            BoardGranularity::Week => self.t("board.period_tag_week"),
            BoardGranularity::Month => self.t("board.period_tag_month"),
        };

        let running_tasks = sessions.iter().filter(|s| s.is_running).count();
        let error_tasks = sessions.iter().filter(|s| s.has_error).count();
        let decision_tasks = sessions
            .iter()
            .filter(|s| s.has_blocker && !s.has_error)
            .count();

        let total_works: usize =
            sessions.iter().map(|s| s.child_workers.len()).sum();
        let mut running_works = 0_usize;
        let mut blocked_works = 0_usize;
        let mut done_works = 0_usize;
        for worker in sessions.iter().flat_map(|s| s.child_workers.iter()) {
            match AgentVisualState::from_worker(worker) {
                AgentVisualState::Running => running_works += 1,
                AgentVisualState::Error | AgentVisualState::Decision => {
                    blocked_works += 1;
                }
                AgentVisualState::Done => done_works += 1,
                AgentVisualState::Idle => {}
            }
        }
        let work_done_rate = (done_works * 100)
            .checked_div(total_works)
            .unwrap_or(0)
            .min(100);

        let verified_deliverables =
            self.board_snapshot.kpi.formal_deliverable_count;
        let pending_deliverables = self.board_snapshot.kpi.approval_count;
        let total_deliverables = verified_deliverables + pending_deliverables;
        let pass_rate = (verified_deliverables * 100)
            .checked_div(total_deliverables)
            .unwrap_or(0)
            .min(100);

        let (pts_tasks, pts_works, pts_deliv, local_period_tasks) =
            self.build_local_kpi_spark_series(gran);

        let kpi_tasks = self.render_kpi_card(
            self.t("board.kpi_tasks_title"),
            period_tag.clone(),
            sessions.len().to_string(),
            self.t("board.kpi_tasks_sub"),
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(11.))
                .child(div().text_color(self.theme.viz_blue_ink()).child(
                    self.tf(
                        "board.kpi_running_n",
                        &[("count", &running_tasks.to_string())],
                    ),
                ))
                .child(div().text_color(self.theme.muted()).child("|"))
                .child(
                    div()
                        .text_color(if decision_tasks > 0 {
                            self.theme.status_attention()
                        } else {
                            self.theme.muted()
                        })
                        .child(crate::selectable::label(self.tf(
                            "board.kpi_decision_n",
                            &[("count", &decision_tasks.to_string())],
                        ))),
                )
                .child(div().text_color(self.theme.muted()).child("|"))
                .child(
                    div()
                        .text_color(if error_tasks > 0 {
                            self.theme.danger()
                        } else {
                            self.theme.muted()
                        })
                        .child(crate::selectable::label(self.tf(
                            "board.kpi_error_n",
                            &[("count", &error_tasks.to_string())],
                        ))),
                )
                .into_any_element(),
            Some(
                InteractiveSparkline::new(
                    "board-kpi-spark-tasks",
                    pts_tasks,
                    self.theme.viz_blue(),
                    self.theme,
                )
                .into_any_element(),
            ),
        );

        let kpi_works = self.render_kpi_card(
            self.t("board.kpi_works_title"),
            period_tag.clone(),
            total_works.to_string(),
            if total_works > 0 {
                self.tf(
                    "board.kpi_done_rate",
                    &[("pct", &work_done_rate.to_string())],
                )
            } else {
                self.t("board.kpi_no_delegations")
            },
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(11.))
                .child(div().text_color(self.theme.status_verified()).child(
                    self.tf(
                        "board.kpi_done_n",
                        &[("count", &done_works.to_string())],
                    ),
                ))
                .child(div().text_color(self.theme.muted()).child("|"))
                .child(div().text_color(self.theme.viz_teal_ink()).child(
                    self.tf(
                        "board.kpi_running_n",
                        &[("count", &running_works.to_string())],
                    ),
                ))
                .child(div().text_color(self.theme.muted()).child("|"))
                .child(
                    div()
                        .text_color(if blocked_works > 0 {
                            self.theme.status_attention()
                        } else {
                            self.theme.muted()
                        })
                        .child(crate::selectable::label(self.tf(
                            "board.kpi_pending_n",
                            &[("count", &blocked_works.to_string())],
                        ))),
                )
                .into_any_element(),
            Some(
                InteractiveSparkline::new(
                    "board-kpi-spark-works",
                    pts_works,
                    self.theme.viz_teal(),
                    self.theme,
                )
                .into_any_element(),
            ),
        );

        let kpi_deliv = self.render_kpi_card(
            self.t("board.kpi_deliverables_title"),
            period_tag.clone(),
            total_deliverables.to_string(),
            if total_deliverables > 0 {
                self.tf(
                    "board.kpi_pass_rate",
                    &[("pct", &pass_rate.to_string())],
                )
            } else {
                self.t("board.kpi_no_deliverables")
            },
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(11.))
                .text_color(self.theme.muted())
                .child(crate::selectable::label(self.tf(
                    "board.kpi_verified_n",
                    &[("count", &verified_deliverables.to_string())],
                )))
                .child("|")
                .child(crate::selectable::label(self.tf(
                    "board.kpi_awaiting_n",
                    &[("count", &pending_deliverables.to_string())],
                )))
                .into_any_element(),
            Some(
                InteractiveSparkline::new(
                    "board-kpi-spark-deliv",
                    pts_deliv,
                    self.theme.viz_green(),
                    self.theme,
                )
                .into_any_element(),
            ),
        );

        let kpi_credits =
            self.render_credits_kpi_card(gran, period_tag, local_period_tasks);

        if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(self.theme.space(12.))
                .child(div().flex_1().min_w_0().child(kpi_tasks))
                .child(div().flex_1().min_w_0().child(kpi_works))
                .child(div().flex_1().min_w_0().child(kpi_deliv))
                .child(div().flex_1().min_w_0().child(kpi_credits))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(10.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_stretch()
                        .gap(self.theme.space(10.))
                        .child(div().flex_1().min_w_0().child(kpi_tasks))
                        .child(div().flex_1().min_w_0().child(kpi_works)),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_stretch()
                        .gap(self.theme.space(10.))
                        .child(div().flex_1().min_w_0().child(kpi_deliv))
                        .child(div().flex_1().min_w_0().child(kpi_credits)),
                )
                .into_any_element()
        }
    }

    fn render_kpi_card(
        &self,
        title: String,
        period_tag: String,
        value: String,
        sub_value: String,
        meta: AnyElement,
        sparkline: Option<AnyElement>,
    ) -> AnyElement {
        div()
            .w_full()
            .h_full()
            .px(self.theme.space(14.))
            .pt(self.theme.space(12.))
            .pb(self.theme.space(10.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(px(4.))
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
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(title)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .text_color(self.theme.muted())
                            .child(period_tag),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(21.))
                            .line_height(px(26.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(value)),
                    )
                    .when(!sub_value.is_empty(), |row| {
                        row.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(self.theme.muted())
                                .child(sub_value),
                        )
                    }),
            )
            .child(div().min_h(px(16.)).child(meta))
            .when_some(sparkline, |col, chart| {
                col.child(div().pt(px(4.)).child(chart))
            })
            .into_any_element()
    }

    fn render_credits_kpi_card(
        &self,
        gran: BoardGranularity,
        period_tag: String,
        local_period_tasks: usize,
    ) -> AnyElement {
        match &self.board_credits.billing_mode {
            BillingMode::FlowyCloudJwt => {
                let title = match gran {
                    BoardGranularity::Day => {
                        self.t("board.kpi_credits_day_title")
                    }
                    BoardGranularity::Week => {
                        self.t("board.kpi_credits_week_title")
                    }
                    BoardGranularity::Month => {
                        self.t("board.kpi_credits_month_title")
                    }
                };
                let balance_sub = match &self.board_credits.balance {
                    CreditsViewState::Ready { total, .. } => self.tf(
                        "board.kpi_balance_remaining",
                        &[("count", &grouped(*total))],
                    ),
                    CreditsViewState::Loading => self.t("credits.loading"),
                    CreditsViewState::Error => self.t("credits.error"),
                    CreditsViewState::Unavailable => {
                        self.t("credits.unavailable")
                    }
                };
                let series_state = self
                    .board_credits
                    .consumption_for(gran.to_consumption_dim());
                let (value_text, meta_text, spark_points) = match series_state {
                    RemoteLoadState::Ready(series) => {
                        let pts: Vec<SparkPoint> = series
                            .points
                            .iter()
                            .map(|pt| {
                                let v = pt.consumed.max(0) as u64;
                                SparkPoint {
                                    x_label: pt.bucket.clone(),
                                    y_label: self.tf(
                                        "board.tip_credits_consumed",
                                        &[("count", &grouped(v))],
                                    ),
                                    value: v as f32,
                                }
                            })
                            .collect();
                        (
                            grouped(series.total.max(0) as u64),
                            self.t("board.kpi_hover_spark_hint"),
                            pts,
                        )
                    }
                    RemoteLoadState::Loading | RemoteLoadState::Idle => (
                        self.t("credits.loading"),
                        self.t("board.kpi_hover_spark_hint"),
                        Vec::new(),
                    ),
                    RemoteLoadState::Error => (
                        self.t("credits.error"),
                        self.t("board.billing_load_failed"),
                        Vec::new(),
                    ),
                    RemoteLoadState::Unavailable => (
                        self.t("credits.unavailable"),
                        self.t("board.billing_load_failed"),
                        Vec::new(),
                    ),
                };
                self.render_kpi_card(
                    title,
                    period_tag,
                    value_text,
                    balance_sub,
                    div()
                        .text_size(px(11.))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(meta_text))
                        .into_any_element(),
                    Some(
                        InteractiveSparkline::new(
                            "board-kpi-spark-credits",
                            spark_points,
                            self.theme.viz_blue(),
                            self.theme,
                        )
                        .into_any_element(),
                    ),
                )
            }
            BillingMode::FlowyApiKey => {
                let bal_text = self.board_credits.balance.label(&self.i18n);
                self.render_kpi_card(
                    self.t("board.kpi_balance_only_title"),
                    self.t("board.billing_badge_balance_only"),
                    bal_text,
                    String::new(),
                    div()
                        .text_size(px(11.))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("board.kpi_flowy_key_desc"),
                        ))
                        .into_any_element(),
                    None,
                )
            }
            BillingMode::CustomThirdPartyKey { provider } => {
                let provider_label = if provider.trim().is_empty() {
                    self.t("board.billing_byok_generic")
                } else {
                    provider.clone()
                };
                self.render_kpi_card(
                    self.t("board.kpi_billing_mode_title"),
                    self.t("board.billing_no_credits_source"),
                    self.tf(
                        "board.billing_byok_short",
                        &[("provider", &provider_label)],
                    ),
                    String::new(),
                    div()
                        .text_size(px(11.))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(self.tf(
                            "board.kpi_byok_desc",
                            &[("count", &local_period_tasks.to_string())],
                        )))
                        .into_any_element(),
                    None,
                )
            }
            BillingMode::SignedOut => self.render_kpi_card(
                self.t("board.kpi_cloud_credits_title"),
                self.t("board.billing_signed_out"),
                self.t("board.billing_signed_out_title"),
                String::new(),
                div()
                    .text_size(px(11.))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("board.kpi_signed_out_desc"),
                    ))
                    .into_any_element(),
                None,
            ),
        }
    }

    fn build_local_kpi_spark_series(
        &self,
        gran: BoardGranularity,
    ) -> (Vec<SparkPoint>, Vec<SparkPoint>, Vec<SparkPoint>, usize) {
        match gran {
            BoardGranularity::Day => {
                let hist = &self.board_snapshot.daily_history;
                let start = hist.len().saturating_sub(14);
                let slice = &hist[start..];
                let sum_tasks: usize =
                    slice.iter().rev().take(7).map(|d| d.tasks).sum();
                let tasks = slice
                    .iter()
                    .map(|d| SparkPoint {
                        x_label: format!(
                            "{:04}-{:02}-{:02}",
                            d.year, d.month, d.day
                        ),
                        y_label: self.tf(
                            "board.tip_active_tasks",
                            &[("count", &d.tasks.to_string())],
                        ),
                        value: d.tasks as f32,
                    })
                    .collect();
                let works = slice
                    .iter()
                    .map(|d| SparkPoint {
                        x_label: format!(
                            "{:04}-{:02}-{:02}",
                            d.year, d.month, d.day
                        ),
                        y_label: self.tf(
                            "board.tip_dispatched_works",
                            &[("count", &d.dispatched_works.to_string())],
                        ),
                        value: d.dispatched_works as f32,
                    })
                    .collect();
                let deliv = slice
                    .iter()
                    .map(|d| SparkPoint {
                        x_label: format!(
                            "{:04}-{:02}-{:02}",
                            d.year, d.month, d.day
                        ),
                        y_label: self.tf(
                            "board.tip_deliverables",
                            &[("count", &d.deliverables.to_string())],
                        ),
                        value: d.deliverables as f32,
                    })
                    .collect();
                (tasks, works, deliv, sum_tasks)
            }
            BoardGranularity::Week => {
                let slice = &self.board_snapshot.weekly_12w;
                let sum_tasks: usize =
                    slice.iter().rev().take(4).map(|w| w.tasks).sum();
                let tasks = slice
                    .iter()
                    .map(|w| SparkPoint {
                        x_label: format!("{} ({})", w.label, w.range),
                        y_label: self.tf(
                            "board.tip_active_tasks",
                            &[("count", &w.tasks.to_string())],
                        ),
                        value: w.tasks as f32,
                    })
                    .collect();
                let works = slice
                    .iter()
                    .map(|w| SparkPoint {
                        x_label: format!("{} ({})", w.label, w.range),
                        y_label: self.tf(
                            "board.tip_dispatched_works",
                            &[("count", &w.dispatched_works.to_string())],
                        ),
                        value: w.dispatched_works as f32,
                    })
                    .collect();
                let deliv = slice
                    .iter()
                    .map(|w| SparkPoint {
                        x_label: format!("{} ({})", w.label, w.range),
                        y_label: self.tf(
                            "board.tip_deliverables",
                            &[("count", &w.deliverables.to_string())],
                        ),
                        value: w.deliverables as f32,
                    })
                    .collect();
                (tasks, works, deliv, sum_tasks)
            }
            BoardGranularity::Month => {
                let slice = &self.board_snapshot.monthly_12m;
                let sum_tasks: usize = slice.iter().map(|m| m.tasks).sum();
                let tasks = slice
                    .iter()
                    .map(|m| SparkPoint {
                        x_label: m.label.clone(),
                        y_label: self.tf(
                            "board.tip_active_tasks",
                            &[("count", &m.tasks.to_string())],
                        ),
                        value: m.tasks as f32,
                    })
                    .collect();
                let works = slice
                    .iter()
                    .map(|m| SparkPoint {
                        x_label: m.label.clone(),
                        y_label: self.tf(
                            "board.tip_dispatched_works",
                            &[("count", &m.dispatched_works.to_string())],
                        ),
                        value: m.dispatched_works as f32,
                    })
                    .collect();
                let deliv = slice
                    .iter()
                    .map(|m| SparkPoint {
                        x_label: m.label.clone(),
                        y_label: self.tf(
                            "board.tip_deliverables",
                            &[("count", &m.deliverables.to_string())],
                        ),
                        value: m.deliverables as f32,
                    })
                    .collect();
                (tasks, works, deliv, sum_tasks)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Band 3: Responsive Activity Heatmap / Period Bars + Auto Check-in Calendar
    // -----------------------------------------------------------------------

    fn render_global_activity_and_checkin_band(
        &self,
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let activity = self.render_activity_heatmap_card(cx);
        let calendar = self.render_checkin_calendar_card(cx);
        if wide {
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
                        .child(activity),
                )
                .child(div().w(px(360.)).flex_none().child(calendar))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(14.))
                .child(activity)
                .child(calendar)
                .into_any_element()
        }
    }

    fn render_activity_heatmap_card(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let has_jwt = self.board_credits.billing_mode.supports_full_billing();
        let metric = self.board_state.effective_activity_metric(has_jwt);
        let gran = self.board_state.granularity;
        let is_green = matches!(metric, ActivityMetric::Deliverables);

        let title = match gran {
            BoardGranularity::Day => self.t("board.activity_heatmap_title"),
            BoardGranularity::Week => self.t("board.activity_week_title"),
            BoardGranularity::Month => self.t("board.activity_month_title"),
        };

        // Map JWT daily credits by YYYY-MM-DD when available
        let mut credits_by_day: HashMap<String, u64> = HashMap::new();
        if has_jwt
            && let Some(series) = self.board_credits.consumption_day.data()
        {
            for pt in &series.points {
                let key = pt.bucket.chars().take(10).collect::<String>();
                *credits_by_day.entry(key).or_default() +=
                    pt.consumed.max(0) as u64;
            }
        }

        let metric_day_val = |d: &crate::ports::LocalActivityDay| -> u64 {
            match metric {
                ActivityMetric::Credits => {
                    let key =
                        format!("{:04}-{:02}-{:02}", d.year, d.month, d.day);
                    credits_by_day.get(&key).copied().unwrap_or(0)
                }
                ActivityMetric::Tasks => d.tasks as u64,
                ActivityMetric::Deliverables => d.deliverables as u64,
            }
        };

        // 4-stat summary strip from recent daily history
        let hist = &self.board_snapshot.daily_history;
        let active_days = hist.iter().filter(|d| metric_day_val(d) > 0).count();
        let mut streak = 0_usize;
        for d in hist.iter().rev() {
            if metric_day_val(d) > 0 {
                streak += 1;
            } else {
                break;
            }
        }
        let sum_all: u64 = hist.iter().map(metric_day_val).sum();
        let avg_val = if active_days > 0 {
            sum_all / (active_days as u64)
        } else {
            0
        };
        let peak_val = hist.iter().map(metric_day_val).max().unwrap_or(0);
        let fmt_metric = |v: u64| -> String {
            if matches!(metric, ActivityMetric::Credits) {
                grouped(v)
            } else {
                v.to_string()
            }
        };

        let metric_seg = self.render_segmented_control(
            "board-hm-metric-seg",
            vec![
                (
                    "hm-metric-credits",
                    self.t("board.metric_credits"),
                    metric == ActivityMetric::Credits,
                    !has_jwt,
                    ActivityMetric::Credits,
                ),
                (
                    "hm-metric-tasks",
                    self.t("board.metric_tasks"),
                    metric == ActivityMetric::Tasks,
                    false,
                    ActivityMetric::Tasks,
                ),
                (
                    "hm-metric-deliverables",
                    self.t("board.metric_deliverables"),
                    metric == ActivityMetric::Deliverables,
                    false,
                    ActivityMetric::Deliverables,
                ),
            ],
            |panel, next, cx| {
                panel.board_state.activity_metric = next;
                cx.notify();
            },
            cx,
        );

        let (subtitle, chart_body, footer_right): (
            String,
            AnyElement,
            AnyElement,
        ) = if gran == BoardGranularity::Day {
            let layout =
                compute_heatmap_layout(self.board_state.heatmap_width_px);
            let sub = self.tf(
                "board.heatmap_weeks_label",
                &[("weeks", &layout.cols.to_string())],
            );

            // Pad trailing days through Sunday of snapshot week so columns stay Monday-aligned
            let anchor_date = hist
                .last()
                .and_then(|d| {
                    NaiveDate::from_ymd_opt(
                        d.year,
                        u32::from(d.month),
                        u32::from(d.day),
                    )
                })
                .unwrap_or_else(|| Local::now().date_naive());
            let trailing_future = (6_u32)
                .saturating_sub(anchor_date.weekday().num_days_from_monday())
                as usize;
            let total_slots = layout.cols * 7;
            let needed_past = total_slots.saturating_sub(trailing_future);
            let start_idx = hist.len().saturating_sub(needed_past);
            let slice = &hist[start_idx..];

            let max_v = slice.iter().map(metric_day_val).max().unwrap_or(0);
            let mut cells = Vec::with_capacity(total_slots);
            // If history is shorter than needed_past, pad leading empty days as calm 0-activity cells
            let missing_lead = needed_past.saturating_sub(slice.len());
            for _ in 0..missing_lead {
                cells.push(HeatmapCell {
                    x_label: String::new(),
                    y_label: String::new(),
                    level: 0,
                    is_future: false,
                });
            }
            for d in slice {
                let v = metric_day_val(d);
                let x_label =
                    format!("{:04}-{:02}-{:02}", d.year, d.month, d.day);
                let y_label = match metric {
                    ActivityMetric::Credits => self.tf(
                        "board.tip_credits_consumed",
                        &[("count", &grouped(v))],
                    ),
                    ActivityMetric::Tasks => self.tf(
                        "board.tip_active_tasks",
                        &[("count", &v.to_string())],
                    ),
                    ActivityMetric::Deliverables => self.tf(
                        "board.tip_deliverables",
                        &[("count", &v.to_string())],
                    ),
                };
                cells.push(HeatmapCell {
                    x_label,
                    y_label,
                    level: heatmap_level(v, max_v),
                    is_future: false,
                });
            }
            for _ in 0..trailing_future {
                cells.push(HeatmapCell {
                    x_label: String::new(),
                    y_label: String::new(),
                    level: 0,
                    is_future: true,
                });
            }

            // Pixel-aligned weekday column (`一 / 三 / 五 / 日` localized)
            let dow_labels = [
                self.t("board.dow_mon"),
                String::new(),
                self.t("board.dow_wed"),
                String::new(),
                self.t("board.dow_fri"),
                String::new(),
                self.t("board.dow_sun"),
            ];
            let mut dow_col = div()
                .w(px(22.))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(layout.gap_px));
            for lbl in dow_labels {
                dow_col = dow_col.child(
                    div()
                        .h(px(layout.cell_px))
                        .flex()
                        .items_center()
                        .justify_end()
                        .text_size(px(9.5))
                        .text_color(self.theme.muted())
                        .child(lbl),
                );
            }

            let grid = InteractiveHeatmapGrid::new(
                "board-activity-heatmap",
                cells,
                layout,
                is_green,
                self.theme,
            );

            let weak = cx.entity().downgrade();
            let stage = theme::PrepaintBounds::new(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(6.))
                    .child(dow_col)
                    .child(grid),
                move |bounds, cx| {
                    let measured = f32::from(bounds.size.width);
                    if measured >= 180.0 {
                        let _ = weak.update(cx, |panel, cx| {
                            if (panel.board_state.heatmap_width_px - measured)
                                .abs()
                                > 4.0
                            {
                                panel.board_state.heatmap_width_px = measured;
                                cx.notify();
                            }
                        });
                    }
                },
            );

            let stats_strip = div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(self.render_hm_stat_box(
                    self.t("board.stat_active_days"),
                    self.tf(
                        "board.days_unit",
                        &[("count", &active_days.to_string())],
                    ),
                ))
                .child(self.render_hm_stat_box(
                    self.t("board.stat_streak"),
                    self.tf(
                        "board.days_unit",
                        &[("count", &streak.to_string())],
                    ),
                ))
                .child(self.render_hm_stat_box(
                    self.t("board.stat_daily_avg"),
                    fmt_metric(avg_val),
                ))
                .child(self.render_hm_stat_box(
                    self.t("board.stat_daily_peak"),
                    if peak_val > 0 {
                        fmt_metric(peak_val)
                    } else {
                        "—".to_owned()
                    },
                ));

            let mut legend = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(10.5))
                .text_color(self.theme.muted())
                .child(crate::selectable::label(self.t("board.heatmap_less")));
            for lvl in 0..=4_u8 {
                let sq_color = if is_green {
                    self.theme.heatmap_green(lvl)
                } else {
                    self.theme.heatmap_blue(lvl)
                };
                legend = legend
                    .child(div().size(px(10.)).rounded(px(2.)).bg(sq_color));
            }
            legend = legend
                .child(crate::selectable::label(self.t("board.heatmap_more")));

            (
                sub,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(stage)
                    .child(stats_strip)
                    .into_any_element(),
                legend.into_any_element(),
            )
        } else {
            let bar_color = if is_green {
                self.theme.viz_green()
            } else {
                self.theme.viz_blue()
            };
            let (bars, axis_labels, total_sum) =
                self.build_period_bars(gran, metric, has_jwt, bar_color);
            let bar_chart = InteractiveBarChart::new(
                "board-period-bars",
                bars,
                px(126.),
                self.theme,
            )
            .gap(6.0)
            .show_track(true);

            let mut axis_row = div()
                .w_full()
                .flex()
                .flex_row()
                .justify_between()
                .gap(px(4.));
            for lbl in axis_labels {
                axis_row = axis_row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_center()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(px(10.))
                        .text_color(self.theme.muted())
                        .child(lbl),
                );
            }

            (
                String::new(),
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(bar_chart)
                    .child(axis_row)
                    .into_any_element(),
                div()
                    .text_size(px(11.))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(self.tf(
                        "board.period_total",
                        &[("value", &fmt_metric(total_sum))],
                    )))
                    .into_any_element(),
            )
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
            .justify_between()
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
                                    .child(crate::selectable::label(title)),
                            )
                            .when(!subtitle.is_empty(), |row| {
                                row.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(self.theme.muted())
                                        .child(crate::selectable::label(
                                            subtitle,
                                        )),
                                )
                            }),
                    )
                    .child(metric_seg),
            )
            .child(chart_body)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(theme::h_divider(&self.theme))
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
                                    .text_size(px(11.))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(
                                        self.t("board.heatmap_hover_hint"),
                                    )),
                            )
                            .child(footer_right),
                    ),
            )
            .into_any_element()
    }

    fn render_hm_stat_box(&self, label: String, val: String) -> AnyElement {
        div()
            .flex_1()
            .min_w_0()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(self.theme.muted())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(crate::selectable::label(label)),
            )
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(self.theme.ink())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(crate::selectable::label(val)),
            )
            .into_any_element()
    }

    fn build_period_bars(
        &self,
        gran: BoardGranularity,
        metric: ActivityMetric,
        has_jwt: bool,
        bar_color: Rgba,
    ) -> (Vec<BarDatum>, Vec<String>, u64) {
        if has_jwt
            && matches!(metric, ActivityMetric::Credits)
            && let Some(series) = self
                .board_credits
                .consumption_for(gran.to_consumption_dim())
                .data()
            && !series.points.is_empty()
        {
            let mut total = 0_u64;
            let mut bars = Vec::with_capacity(series.points.len());
            let mut labels = Vec::with_capacity(series.points.len());
            for pt in &series.points {
                let v = pt.consumed.max(0) as u64;
                total += v;
                let short = pt.bucket.chars().take(7).collect::<String>();
                labels.push(short);
                bars.push(BarDatum {
                    x_label: pt.bucket.clone(),
                    y_label: self.tf(
                        "board.tip_credits_consumed",
                        &[("count", &grouped(v))],
                    ),
                    value: v as f32,
                    color: bar_color,
                });
            }
            return (bars, labels, total);
        }

        let periods = match gran {
            BoardGranularity::Week => &self.board_snapshot.weekly_12w,
            BoardGranularity::Month | BoardGranularity::Day => {
                &self.board_snapshot.monthly_12m
            }
        };
        let mut total = 0_u64;
        let mut bars = Vec::with_capacity(periods.len());
        let mut labels = Vec::with_capacity(periods.len());
        for period in periods {
            let v = match metric {
                ActivityMetric::Credits => 0,
                ActivityMetric::Tasks => period.tasks as u64,
                ActivityMetric::Deliverables => period.deliverables as u64,
            };
            total += v;
            let short = if gran == BoardGranularity::Month {
                period
                    .label
                    .split('-')
                    .nth(1)
                    .map_or_else(|| period.label.clone(), str::to_owned)
            } else {
                period.label.clone()
            };
            labels.push(short);
            let x_label = if period.range.is_empty() {
                period.label.clone()
            } else {
                format!("{} ({})", period.label, period.range)
            };
            let y_label = match metric {
                ActivityMetric::Credits => self.tf(
                    "board.tip_credits_consumed",
                    &[("count", &grouped(v))],
                ),
                ActivityMetric::Tasks => self
                    .tf("board.tip_active_tasks", &[("count", &v.to_string())]),
                ActivityMetric::Deliverables => self
                    .tf("board.tip_deliverables", &[("count", &v.to_string())]),
            };
            bars.push(BarDatum {
                x_label,
                y_label,
                value: v as f32,
                color: bar_color,
            });
        }
        (bars, labels, total)
    }

    fn render_checkin_calendar_card(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        match &self.board_credits.billing_mode {
            BillingMode::FlowyApiKey => {
                let bal = self.board_credits.balance.label(&self.i18n);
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

        let mut day_records: HashMap<u32, &crate::CheckinDayEntry> =
            HashMap::new();
        if let Some(entries) = self.board_credits.checkin_days.data() {
            for entry in entries {
                if entry.day > 0 {
                    day_records.insert(entry.day, entry);
                }
            }
        }

        let checked_in_month = day_records.len();
        let total_days_label = match self.board_credits.total_checkin_days {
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
        };

        let banner: AnyElement = match &self.board_credits.checkin_state {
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
                                    .child(crate::selectable::label(text)),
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
                        .child(crate::selectable::label(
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
                    .render(
                        &self.theme,
                        cx.listener(|_, _, _, cx| {
                            cx.emit(StudioEvent::RetryDailyCheckin);
                        }),
                    ),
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
                        .child(crate::selectable::label(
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
                    .child(crate::selectable::label(self.t(key))),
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
                    move |panel, _, _, cx| {
                        panel.board_state.cal_selected_day = Some(day_num);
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
        let detail_text = if let Some(rec) = day_records.get(&selected_day) {
            let pts = grouped(rec.granted_points.max(0) as u64);
            self.tf(
                "board.checkin_day_detail_ok",
                &[
                    ("month", &cal_m.to_string()),
                    ("day", &selected_day.to_string()),
                    ("points", &pts),
                ],
            )
        } else if is_current_month && selected_day > today_num {
            self.tf(
                "board.checkin_day_detail_future",
                &[
                    ("month", &cal_m.to_string()),
                    ("day", &selected_day.to_string()),
                ],
            )
        } else {
            self.tf(
                "board.checkin_day_detail_none",
                &[
                    ("month", &cal_m.to_string()),
                    ("day", &selected_day.to_string()),
                ],
            )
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
            .justify_between()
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
                                    .child(crate::selectable::label(self.t("board.checkin_title"))),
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
                            ),
                    )
                    .child(
                        div()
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
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        if let Some(ym) = panel
                                            .board_state
                                            .shift_calendar_month(
                                                -1, cur_y, cur_m,
                                            )
                                        {
                                            let dim = panel
                                                .board_state
                                                .granularity
                                                .to_consumption_dim();
                                            cx.emit(
                                                StudioEvent::RefreshBoardCredits {
                                                    dim,
                                                    month: ym,
                                                },
                                            );
                                            cx.notify();
                                        }
                                    }),
                                ),
                            )
                            .child(
                                div()
                                    .min_w(px(68.))
                                    .text_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::label(format!("{cal_y}-{cal_m:02}"))),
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
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        if let Some(ym) = panel
                                            .board_state
                                            .shift_calendar_month(
                                                1, cur_y, cur_m,
                                            )
                                        {
                                            let dim = panel
                                                .board_state
                                                .granularity
                                                .to_consumption_dim();
                                            cx.emit(
                                                StudioEvent::RefreshBoardCredits {
                                                    dim,
                                                    month: ym,
                                                },
                                            );
                                            cx.notify();
                                        }
                                    }),
                                ),
                            ),
                    ),
            )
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
                    .child(crate::selectable::label(detail_text)),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 2: 1:1:1 Equal-Height Visualization Trio (Model + Credits + 24h Rhythm)
    // -----------------------------------------------------------------------

    fn render_global_charts_trio_band(&self, wide: bool) -> AnyElement {
        let model_card = self.render_model_or_work_mix_card();
        let credits_card = self.render_credits_mix_card();
        let rhythm_card = self.render_rhythm_24h_card();

        if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(self.theme.space(14.))
                .child(div().flex_1().min_w_0().child(model_card))
                .child(div().flex_1().min_w_0().child(credits_card))
                .child(div().flex_1().min_w_0().child(rhythm_card))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(14.))
                .child(model_card)
                .child(credits_card)
                .child(rhythm_card)
                .into_any_element()
        }
    }

    fn render_model_or_work_mix_card(&self) -> AnyElement {
        if !self.board_credits.billing_mode.supports_full_billing() {
            let ro = self.board_snapshot.readonly_works;
            let rw = self.board_snapshot.readwrite_works;
            let total = ro + rw;
            let body: AnyElement =
                if let Some(ro_pct) = (ro * 100).checked_div(total) {
                    let rw_pct = 100_usize.saturating_sub(ro_pct);
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(proportional_hbar_row(
                            self.t("board.work_access_readonly"),
                            self.tf(
                                "board.work_access_count_pct",
                                &[
                                    ("count", &ro.to_string()),
                                    ("pct", &ro_pct.to_string()),
                                ],
                            ),
                            (ro as f32) / (total as f32),
                            self.theme.viz_blue(),
                            self.theme,
                        ))
                        .child(proportional_hbar_row(
                            self.t("board.work_access_readwrite"),
                            self.tf(
                                "board.work_access_count_pct",
                                &[
                                    ("count", &rw.to_string()),
                                    ("pct", &rw_pct.to_string()),
                                ],
                            ),
                            (rw as f32) / (total as f32),
                            self.theme.viz_teal(),
                            self.theme,
                        ))
                        .into_any_element()
                } else {
                    div()
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("board.work_access_empty"),
                        ))
                        .into_any_element()
                };
            return div()
                .w_full()
                .h_full()
                .p(self.theme.space(14.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.card())
                .flex()
                .flex_col()
                .gap(self.theme.space(12.))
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
                                .child(crate::selectable::label(
                                    self.t("board.work_access_title"),
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(self.theme.muted())
                                .child(crate::selectable::label(
                                    self.t("board.local_stats_tag"),
                                )),
                        ),
                )
                .child(body)
                .into_any_element();
        }

        let palette = [
            self.theme.viz_blue(),
            self.theme.viz_teal(),
            self.theme.viz_purple(),
            self.theme.viz_green(),
            self.theme.viz_warn(),
        ];

        let mut agg: BTreeMap<String, (usize, u64)> = BTreeMap::new();
        if let Some(calls) = self.board_credits.model_calls.data() {
            for entry in &calls.entries {
                let name = if entry.model_name.trim().is_empty() {
                    "model".to_owned()
                } else {
                    entry.model_name.clone()
                };
                let bucket = agg.entry(name).or_default();
                bucket.0 += 1;
                bucket.1 += entry.credit_consumed.max(0) as u64;
            }
        }
        let mut ranked: Vec<(String, usize, u64)> = agg
            .into_iter()
            .map(|(name, (calls, creds))| (name, calls, creds))
            .collect();
        ranked.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)));
        ranked.truncate(5);

        let total_calls: usize = ranked.iter().map(|r| r.1).sum();
        let total_credits: u64 = ranked.iter().map(|r| r.2).sum();
        let subtitle = if self.board_credits.model_calls.is_loading() {
            self.t("credits.loading")
        } else if total_calls == 0 {
            self.t("board.model_calls_empty_tag")
        } else {
            self.tf(
                "board.model_calls_total",
                &[("count", &total_calls.to_string())],
            )
        };

        let body: AnyElement = if ranked.is_empty() {
            div()
                .text_size(px(11.5))
                .text_color(self.theme.muted())
                .child(crate::selectable::label(
                    self.t("board.model_calls_empty_desc"),
                ))
                .into_any_element()
        } else {
            let denom_credits = total_credits.max(1);
            let denom_calls = total_calls.max(1);
            let slices: Vec<DonutSlice> = ranked
                .iter()
                .enumerate()
                .map(|(i, (name, calls, creds))| {
                    let share = ((*creds * 100) / denom_credits).min(100);
                    let weight = if *creds > 0 {
                        *creds as f32
                    } else {
                        *calls as f32
                    };
                    DonutSlice {
                        label: format!("{name} ({calls})"),
                        detail: self.tf(
                            "board.tip_model_share",
                            &[
                                ("credits", &grouped(*creds)),
                                ("pct", &share.to_string()),
                            ],
                        ),
                        value: weight,
                        color: palette[i % palette.len()],
                    }
                })
                .collect();

            let donut = InteractiveDonut::new(
                "board-model-dist-donut",
                slices,
                88.0,
                7.5,
                total_calls.to_string(),
                self.t("board.model_calls_center"),
                self.theme,
            );

            let mut legend =
                div().flex_1().min_w_0().flex().flex_col().gap(px(5.));
            for (i, (name, _, creds)) in ranked.iter().enumerate() {
                let col = palette[i % palette.len()];
                legend = legend.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .text_size(px(11.5))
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
                                        .rounded(px(2.))
                                        .bg(col),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(self.theme.muted())
                                        .child(crate::selectable::label(
                                            name.clone(),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(self.theme.ink())
                                .child(grouped(*creds)),
                        ),
                );
            }

            let mut bars = div().w_full().flex().flex_col().gap(px(7.));
            for (i, (name, calls, _)) in ranked.iter().enumerate() {
                let pct = (*calls * 100) / denom_calls;
                bars = bars.child(proportional_hbar_row(
                    name.clone(),
                    self.tf(
                        "board.model_calls_pct",
                        &[
                            ("count", &calls.to_string()),
                            ("pct", &pct.to_string()),
                        ],
                    ),
                    (*calls as f32) / (denom_calls as f32),
                    palette[i % palette.len()],
                    self.theme,
                ));
            }

            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(donut)
                        .child(legend),
                )
                .child(bars)
                .into_any_element()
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
                            .min_w_0()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.model_dist_title"),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(subtitle)),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    fn render_deliverables_and_skills_card(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let sub = self.board_state.deliverable_sub_tab;
        let title = match sub {
            DeliverableSubTab::Formats => {
                self.t("board.deliverable_formats_title")
            }
            DeliverableSubTab::Skills => self.t("board.top_skills_title"),
        };

        let seg = self.render_segmented_control(
            "board-deliv-sub-seg",
            vec![
                (
                    "deliv-sub-formats",
                    self.t("board.tab_formats"),
                    sub == DeliverableSubTab::Formats,
                    false,
                    DeliverableSubTab::Formats,
                ),
                (
                    "deliv-sub-skills",
                    self.t("board.tab_skills_mcp"),
                    sub == DeliverableSubTab::Skills,
                    false,
                    DeliverableSubTab::Skills,
                ),
            ],
            |panel, next, cx| {
                panel.board_state.deliverable_sub_tab = next;
                cx.notify();
            },
            cx,
        );

        let body: AnyElement = match sub {
            DeliverableSubTab::Formats => {
                let kpi = &self.board_snapshot.kpi;
                let mut rows: Vec<(String, usize)> = [
                    (DeliverableFormat::Slides, kpi.slides_count),
                    (DeliverableFormat::Sheet, kpi.sheet_count),
                    (DeliverableFormat::Markdown, kpi.markdown_count),
                    (DeliverableFormat::Pdf, kpi.pdf_count),
                    (DeliverableFormat::Doc, kpi.doc_count),
                    (DeliverableFormat::CodeWeb, kpi.code_count),
                    (DeliverableFormat::Other, kpi.other_count),
                ]
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(fmt, count)| (self.format_tag_label(fmt), count))
                .collect();
                rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                rows.truncate(5);

                if rows.is_empty() {
                    div()
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("board.deliverables_skills_empty"),
                        ))
                        .into_any_element()
                } else {
                    let total: usize = rows.iter().map(|r| r.1).sum();
                    let denom = total.max(1) as f32;
                    let mut list = div().w_full().flex().flex_col().gap(px(8.));
                    for (rank, (label, count)) in rows.into_iter().enumerate() {
                        list = list.child(proportional_hbar_row(
                            label,
                            self.tf(
                                "board.deliverable_count_unit",
                                &[("count", &count.to_string())],
                            ),
                            (count as f32) / denom,
                            self.theme.viz_neutral_ramp(rank),
                            self.theme,
                        ));
                    }
                    list.into_any_element()
                }
            }
            DeliverableSubTab::Skills => {
                let rows = &self.board_snapshot.skill_usage;
                if rows.is_empty() {
                    div()
                        .text_size(px(11.5))
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("board.deliverables_skills_empty"),
                        ))
                        .into_any_element()
                } else {
                    let max_c =
                        rows.first().map_or(1, |(_, c)| (*c).max(1)) as f32;
                    let mut list = div().w_full().flex().flex_col().gap(px(8.));
                    for (rank, (name, count)) in rows.iter().take(5).enumerate()
                    {
                        list = list.child(proportional_hbar_row(
                            name.clone(),
                            self.tf(
                                "board.skill_calls_unit",
                                &[("count", &count.to_string())],
                            ),
                            (*count as f32) / max_c,
                            self.theme.viz_neutral_ramp(rank),
                            self.theme,
                        ));
                    }
                    list.into_any_element()
                }
            }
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
            .gap(self.theme.space(12.))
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
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(title)),
                    )
                    .child(seg),
            )
            .child(body)
            .into_any_element()
    }

    fn render_credits_mix_card(&self) -> AnyElement {
        match &self.board_credits.billing_mode {
            BillingMode::FlowyApiKey => {
                return self.render_degraded_card(
                    self.t("board.credits_mix_title"),
                    self.t("board.billing_login_required"),
                    String::new(),
                    self.t("board.credits_mix_degrade_flowy_key"),
                );
            }
            BillingMode::CustomThirdPartyKey { .. } => {
                return self.render_degraded_card(
                    self.t("board.credits_mix_title"),
                    self.t("board.billing_byok_disabled"),
                    String::new(),
                    self.t("board.credits_mix_degrade_byok"),
                );
            }
            BillingMode::SignedOut => {
                return self.render_degraded_card(
                    self.t("board.credits_mix_title"),
                    self.t("board.billing_signed_out"),
                    String::new(),
                    self.t("board.credits_mix_degrade_signed_out"),
                );
            }
            BillingMode::FlowyCloudJwt => {}
        }

        let palette = [
            self.theme.viz_blue(),
            self.theme.viz_teal(),
            self.theme.viz_green(),
            self.theme.viz_purple(),
            self.theme.viz_warn(),
        ];

        let (sub_label, body): (String, AnyElement) = match &self
            .board_credits
            .usage_by_type
        {
            RemoteLoadState::Ready(snap) => {
                let sub = if snap.expired_bucket_count > 0 {
                    self.tf(
                        "board.credits_expired_filtered",
                        &[("count", &snap.expired_bucket_count.to_string())],
                    )
                } else {
                    String::new()
                };
                let total_spendable: u64 = snap
                    .spendable
                    .iter()
                    .map(|s| s.remaining.max(0) as u64)
                    .sum();
                let denom = total_spendable.max(1);
                let locale = self.i18n.locale();

                let slices: Vec<DonutSlice> = snap
                    .spendable
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let rem = item.remaining.max(0) as u64;
                        let pct = ((rem * 100) / denom).min(100);
                        let name = localized_usage_title(item, locale);
                        DonutSlice {
                            label: format!("{name} ({pct}%)"),
                            detail: grouped(rem),
                            value: rem as f32,
                            color: palette[i % palette.len()],
                        }
                    })
                    .collect();

                let center_val = if total_spendable >= 1_000 {
                    format!("{}k", total_spendable / 1_000)
                } else {
                    total_spendable.to_string()
                };

                let donut = InteractiveDonut::new(
                    "board-credits-mix-donut",
                    slices,
                    88.0,
                    7.5,
                    center_val,
                    self.t("board.credits_available_short"),
                    self.theme,
                );

                let mut legend =
                    div().flex_1().min_w_0().flex().flex_col().gap(px(5.));
                for (i, item) in snap.spendable.iter().enumerate() {
                    let col = palette[i % palette.len()];
                    let name = localized_usage_title(item, locale);
                    let rem = item.remaining.max(0) as u64;
                    legend = legend.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .text_size(px(11.5))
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
                                            .rounded(px(2.))
                                            .bg(col),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .text_color(self.theme.muted())
                                            .child(crate::selectable::label(
                                                name,
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(self.theme.ink())
                                    .child(grouped(rem)),
                            ),
                    );
                }

                let audit_footer = div()
                    .w_full()
                    .pt(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(theme::h_divider(&self.theme))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .text_size(px(11.))
                            .child(div().text_color(self.theme.muted()).child(
                                self.t("board.credits_expired_audit_label"),
                            ))
                            .child(
                                div().text_color(self.theme.muted()).child(
                                    self.tf(
                                        "board.credits_expired_audit_value",
                                        &[
                                            (
                                                "used",
                                                &grouped(
                                                    snap.expired_used_total
                                                        .max(0)
                                                        as u64,
                                                ),
                                            ),
                                            (
                                                "forfeited",
                                                &grouped(
                                                    snap.expired_forfeited_total
                                                        .max(0)
                                                        as u64,
                                                ),
                                            ),
                                        ],
                                    ),
                                ),
                            ),
                    );

                (
                    sub,
                    div()
                        .w_full()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(donut)
                                .child(legend),
                        )
                        .child(audit_footer)
                        .into_any_element(),
                )
            }
            RemoteLoadState::Loading | RemoteLoadState::Idle => (
                self.t("credits.loading"),
                div()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(self.t("credits.loading")))
                    .into_any_element(),
            ),
            RemoteLoadState::Error | RemoteLoadState::Unavailable => (
                self.t("credits.unavailable"),
                div()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("board.billing_load_failed"),
                    ))
                    .into_any_element(),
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
                            .min_w_0()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.credits_mix_title"),
                            )),
                    )
                    .when(!sub_label.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(self.theme.muted())
                                .child(sub_label),
                        )
                    }),
            )
            .child(body)
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 4: 1:1 Equal-Height Local Insights Duo (Workspace + Deliverables)
    // -----------------------------------------------------------------------

    fn render_global_local_insights_duo_band(
        &self,
        sessions: &[&SessionBoardGroup],
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let ws_card = self.render_workspace_health_card(sessions);
        let deliv_card = self.render_deliverables_and_skills_card(cx);

        if wide {
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_stretch()
                .gap(self.theme.space(14.))
                .child(div().flex_1().min_w_0().child(ws_card))
                .child(div().flex_1().min_w_0().child(deliv_card))
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(14.))
                .child(ws_card)
                .child(deliv_card)
                .into_any_element()
        }
    }

    // -----------------------------------------------------------------------
    // Band 5: Dedicated Full-Width Multi-Task Status Card
    // -----------------------------------------------------------------------

    fn render_multi_task_status_card(
        &self,
        sessions: &[&SessionBoardGroup],
        now_ms: u64,
        tz_offset_secs: i32,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let attn_cnt = sessions
            .iter()
            .filter(|s| matches_task_filter(s, TaskFilter::Attention))
            .count();
        let run_cnt = sessions
            .iter()
            .filter(|s| matches_task_filter(s, TaskFilter::Running))
            .count();
        let done_cnt = sessions
            .iter()
            .filter(|s| matches_task_filter(s, TaskFilter::Done))
            .count();

        let active_filter = self.board_state.task_filter;
        let filtered: Vec<&SessionBoardGroup> = sessions
            .iter()
            .copied()
            .filter(|s| matches_task_filter(s, active_filter))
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
                    active_filter == TaskFilter::All,
                    false,
                    TaskFilter::All,
                ),
                (
                    "task-f-attn",
                    self.tf(
                        "board.task_filter_attention",
                        &[("count", &attn_cnt.to_string())],
                    ),
                    active_filter == TaskFilter::Attention,
                    false,
                    TaskFilter::Attention,
                ),
                (
                    "task-f-run",
                    self.tf(
                        "board.task_filter_running",
                        &[("count", &run_cnt.to_string())],
                    ),
                    active_filter == TaskFilter::Running,
                    false,
                    TaskFilter::Running,
                ),
                (
                    "task-f-done",
                    self.tf(
                        "board.task_filter_done",
                        &[("count", &done_cnt.to_string())],
                    ),
                    active_filter == TaskFilter::Done,
                    false,
                    TaskFilter::Done,
                ),
            ],
            |panel, next, cx| {
                panel.board_state.task_filter = next;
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

    fn render_workspace_health_card(
        &self,
        sessions: &[&SessionBoardGroup],
    ) -> AnyElement {
        let mut by_ws: BTreeMap<String, (usize, usize, usize, usize)> =
            BTreeMap::new();
        for s in sessions {
            let key = s
                .workspace_name
                .clone()
                .unwrap_or_else(|| s.workspace_display.clone());
            let entry = by_ws.entry(key).or_default();
            entry.0 += 1;
            if s.has_blocker || s.has_error {
                entry.1 += 1;
            } else if s.is_running {
                entry.2 += 1;
            } else {
                entry.3 += 1;
            }
        }
        let mut rows: Vec<(String, usize, usize, usize, usize)> = by_ws
            .into_iter()
            .map(|(ws, (t, a, r, d))| (ws, t, a, r, d))
            .collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        rows.truncate(6);

        let mut list = div().w_full().flex().flex_col().gap(px(9.));
        if rows.is_empty() {
            list = list.child(
                div()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("board.workspace_empty"),
                    )),
            );
        } else {
            for (ws, total, attn, run, done) in rows {
                let denom = total.max(1) as f32;
                list = list.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(self.theme.ink())
                                        .child(ws),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(self.theme.muted())
                                        .child(crate::selectable::label(
                                            self.tf(
                                                "board.workspace_task_count",
                                                &[(
                                                    "count",
                                                    &total.to_string(),
                                                )],
                                            ),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(6.))
                                .rounded(self.theme.radius_pill())
                                .bg(self.theme.canvas())
                                .overflow_hidden()
                                .flex()
                                .flex_row()
                                .gap(px(1.))
                                .when(attn > 0, |bar| {
                                    bar.child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(
                                                (attn as f32) / denom,
                                            ))
                                            .bg(self.theme.viz_warn()),
                                    )
                                })
                                .when(run > 0, |bar| {
                                    bar.child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(
                                                (run as f32) / denom,
                                            ))
                                            .bg(self.theme.viz_blue()),
                                    )
                                })
                                .when(done > 0, |bar| {
                                    bar.child(
                                        div()
                                            .h_full()
                                            .w(gpui::relative(
                                                (done as f32) / denom,
                                            ))
                                            .bg(self.theme.viz_green()),
                                    )
                                }),
                        ),
                );
            }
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
                            .min_w_0()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.workspace_dist_title"),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
                                self.t("board.workspace_dist_sub"),
                            )),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    fn render_rhythm_24h_card(&self) -> AnyElement {
        let rhythm = self.board_snapshot.rhythm_24h;
        let max_v = rhythm.iter().copied().max().unwrap_or(0);
        let peak_label = if max_v == 0 {
            self.t("board.rhythm_empty")
        } else {
            let peak_h = rhythm
                .iter()
                .enumerate()
                .max_by_key(|(_, v)| **v)
                .map_or(0, |(h, _)| h);
            let next_h = (peak_h + 1) % 24;
            self.tf(
                "board.rhythm_peak",
                &[
                    ("start", &format!("{peak_h:02}:00")),
                    ("end", &format!("{next_h:02}:00")),
                ],
            )
        };

        let bars: Vec<BarDatum> = rhythm
            .iter()
            .enumerate()
            .map(|(h, &count)| {
                let next_h = (h + 1) % 24;
                BarDatum {
                    x_label: format!("{h:02}:00 - {next_h:02}:00"),
                    y_label: self.tf(
                        "board.tip_rhythm_events",
                        &[("count", &count.to_string())],
                    ),
                    value: count as f32,
                    color: self.theme.viz_blue(),
                }
            })
            .collect();

        let chart = InteractiveBarChart::new(
            "board-rhythm-24h",
            bars,
            px(88.),
            self.theme,
        )
        .gap(2.5)
        .show_track(false);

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
            .justify_between()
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
                            .min_w_0()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(
                                self.t("board.rhythm_24h_title"),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(peak_label),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(chart)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(10.))
                            .text_color(self.theme.muted())
                            .child("00:00")
                            .child("06:00")
                            .child("12:00")
                            .child("18:00")
                            .child("23:00"),
                    ),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Band 6: Dedicated Full-Width Recent Credits Ledger (Fixed 224px Height)
    // -----------------------------------------------------------------------

    fn render_global_dedicated_ledger_band(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let all_entries: &[LedgerEntry] = self
            .board_credits
            .ledger
            .data()
            .map_or(&[], |snap| snap.entries.as_slice());
        let consume_cnt =
            all_entries.iter().filter(|e| is_ledger_consume(e)).count();
        let grant_cnt =
            all_entries.iter().filter(|e| is_ledger_grant(e)).count();

        let filter = self.board_state.ledger_filter;
        let visible: Vec<&LedgerEntry> = all_entries
            .iter()
            .filter(|entry| match filter {
                LedgerFilter::All => true,
                LedgerFilter::Consume => is_ledger_consume(entry),
                LedgerFilter::Grant => is_ledger_grant(entry),
            })
            .collect();

        let seg = self.render_segmented_control(
            "board-ledger-filter-seg",
            vec![
                (
                    "ledger-f-all",
                    self.tf(
                        "board.ledger_filter_all",
                        &[("count", &all_entries.len().to_string())],
                    ),
                    filter == LedgerFilter::All,
                    false,
                    LedgerFilter::All,
                ),
                (
                    "ledger-f-consume",
                    self.tf(
                        "board.ledger_filter_consume",
                        &[("count", &consume_cnt.to_string())],
                    ),
                    filter == LedgerFilter::Consume,
                    false,
                    LedgerFilter::Consume,
                ),
                (
                    "ledger-f-grant",
                    self.tf(
                        "board.ledger_filter_grant",
                        &[("count", &grant_cnt.to_string())],
                    ),
                    filter == LedgerFilter::Grant,
                    false,
                    LedgerFilter::Grant,
                ),
            ],
            |panel, next, cx| {
                if panel.board_state.ledger_filter != next {
                    panel.board_state.ledger_filter = next;
                    panel
                        .board_state
                        .ledger_scroll_handle
                        .set_offset(gpui::point(px(0.), px(0.)));
                }
                cx.notify();
            },
            cx,
        );

        let locale = self.i18n.locale();
        let scroll_content: AnyElement = if self
            .board_credits
            .ledger
            .is_loading()
            && all_entries.is_empty()
        {
            div()
                .w_full()
                .h(px(LEDGER_FIXED_HEIGHT_PX - 2.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(self.theme.muted())
                .child(crate::selectable::label(self.t("credits.loading")))
                .into_any_element()
        } else if visible.is_empty() {
            div()
                .w_full()
                .h(px(LEDGER_FIXED_HEIGHT_PX - 2.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(self.theme.muted())
                .child(crate::selectable::label(self.t("board.ledger_empty")))
                .into_any_element()
        } else {
            let mut rows = div().w_full().flex().flex_col();
            // Table header row
            rows = rows.child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(7.))
                    .rounded_t(self.theme.radius_tile())
                    .bg(self.theme.soft())
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.muted())
                    .child(div().w(px(136.)).flex_none().child(
                        crate::selectable::label(
                            self.t("board.ledger_col_time"),
                        ),
                    ))
                    .child(div().flex_1().min_w_0().child(
                        crate::selectable::label(
                            self.t("board.ledger_col_detail"),
                        ),
                    ))
                    .child(div().w(px(120.)).flex_none().child(
                        crate::selectable::label(
                            self.t("board.ledger_col_reason"),
                        ),
                    ))
                    .child(div().w(px(116.)).flex_none().child(
                        crate::selectable::label(
                            self.t("board.ledger_col_expire"),
                        ),
                    ))
                    .child(div().w(px(88.)).flex_none().text_right().child(
                        crate::selectable::label(
                            self.t("board.ledger_col_delta"),
                        ),
                    )),
            );
            rows = rows.child(theme::h_divider(&self.theme));

            let current_year = Local::now().year();
            for (row_idx, entry) in visible.iter().enumerate() {
                if row_idx > 0 {
                    rows = rows.child(theme::h_divider(&self.theme));
                }
                let time_str = entry.occurred_at.as_deref().map_or_else(
                    || "—".to_owned(),
                    |raw| format_ledger_local_time(raw, current_year),
                );
                let desc = localized_ledger_explanation(entry, locale);
                let reason_str = ledger_reason_i18n_key(&entry.reason)
                    .map_or_else(|| entry.reason.clone(), |k| self.t(k));
                let expire_str = format_ledger_expire_time(
                    entry.expire_at.as_deref(),
                    current_year,
                );
                let delta_color = if entry.delta > 0 {
                    self.theme.status_verified()
                } else {
                    self.theme.ink()
                };

                rows = rows.child(
                    div()
                        .id(("board-ledger-row", row_idx as u64))
                        .w_full()
                        .px(px(12.))
                        .py(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(12.))
                        .child(
                            div()
                                .w(px(136.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_color(self.theme.muted())
                                .child(time_str),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .child(desc),
                        )
                        .child(
                            div()
                                .w(px(120.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_color(self.theme.muted())
                                .child(crate::selectable::label(reason_str)),
                        )
                        .child(
                            div()
                                .w(px(116.))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(self.theme.muted())
                                .child(expire_str),
                        )
                        .child(
                            div()
                                .w(px(88.))
                                .flex_none()
                                .text_right()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(delta_color)
                                .child(format_signed_credits(entry.delta)),
                        ),
                );
            }
            rows.into_any_element()
        };

        let fixed_scroll = div()
            .w_full()
            .h(px(LEDGER_FIXED_HEIGHT_PX))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .overflow_hidden()
            .child(
                theme::scroll_area("board-ledger-scroll", &self.theme)
                    .track_scroll(&self.board_state.ledger_scroll_handle)
                    .a11y_label(self.t("a11y.scroll_board_ledger"))
                    .w_full()
                    .h_full()
                    .scrollbar_inset(self.theme.radius_tile())
                    .contain_scroll()
                    .child(scroll_content),
            );

        div()
            .id("board-ledger-band")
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
                                        self.t("board.ledger_title"),
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(
                                        self.t("board.ledger_subtitle"),
                                    )),
                            ),
                    )
                    .child(seg),
            )
            .child(fixed_scroll)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(self.tf(
                        "board.ledger_footer_count",
                        &[
                            ("shown", &visible.len().to_string()),
                            ("total", &all_entries.len().to_string()),
                        ],
                    ))),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Shared visual helpers for Global & Session views
    // -----------------------------------------------------------------------

    fn render_degraded_card(
        &self,
        title: String,
        pill_text: String,
        box_title: String,
        box_desc: String,
    ) -> AnyElement {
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
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(title)),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(self.theme.radius_pill())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .bg(self.theme.soft())
                            .text_size(px(10.5))
                            .text_color(self.theme.muted())
                            .child(pill_text),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .p(self.theme.space(14.))
                    .rounded(self.theme.radius_tile())
                    .border_1()
                    .border_color(self.theme.control_border())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(6.))
                    .when(!box_title.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(self.theme.ink())
                                .child(box_title),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(17.))
                            .text_color(self.theme.muted())
                            .child(box_desc),
                    ),
            )
            .into_any_element()
    }

    /// Reusable segmented control wired to `flowy_ui::SegmentedControl` with
    /// critically damped GPU sliding-pill transitions.
    pub(crate) fn render_segmented_control<T, F>(
        &self,
        control_id: &'static str,
        items: Vec<(&'static str, String, bool, bool, T)>,
        on_select: F,
        cx: &Context<'_, Self>,
    ) -> AnyElement
    where
        T: Copy + 'static,
        F: Fn(&mut Self, T, &mut Context<'_, Self>) + Copy + 'static,
    {
        let mut control = theme::SegmentedControl::new(control_id, &self.theme);
        for (id, label, active, disabled, value) in items {
            let mut option = theme::SegmentedOption::new(id, label)
                .selected(active)
                .disabled(disabled);
            if !disabled {
                option =
                    option.on_click(cx.listener(move |panel, _, _, cx| {
                        on_select(panel, value, cx);
                    }));
            }
            control = control.option(option);
        }
        control.into_any_element()
    }

    /// Resolves `(dot_color, pill_bg, pill_fg, pill_label)` for a session group
    /// from the single-source [`AgentVisualState`] table (WCAG AA >= 4.5:1 on
    /// both `card()` and `canvas()` in Light & Dark themes).
    pub(crate) fn session_state_visual(
        &self,
        group: &SessionBoardGroup,
    ) -> (Rgba, Rgba, Rgba, String) {
        let st = AgentVisualState::from_session(group);
        (
            st.dot_color(self.theme),
            st.soft_bg(self.theme),
            st.pill_fg(self.theme),
            self.t(st.label_key()),
        )
    }
}
