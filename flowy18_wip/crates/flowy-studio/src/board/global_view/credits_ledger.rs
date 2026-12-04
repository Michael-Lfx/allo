//! Band 6 of Global Progress Board: Dedicated full-width credits ledger
//! with contained nested scroll, local timestamps, and localized reasons.

use chrono::{Datelike, Local, NaiveDate};
use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::parse_cloud_timestamp_to_local;
use crate::board::state::LedgerFilter;
use crate::credits::{LedgerEntry, grouped};
use crate::panel::StudioPanel;

const LEDGER_FIXED_HEIGHT_PX: f32 = 224.0;

/// Formats a ledger event timestamp into compact local `MM-DD HH:MM` (or
/// `YYYY-MM-DD HH:MM` when from another year).
pub(in crate::board) fn format_ledger_local_time(
    raw: &str,
    current_year: i32,
) -> String {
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
pub(in crate::board) fn format_ledger_expire_time(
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
pub(in crate::board) fn ledger_reason_i18n_key(
    raw: &str,
) -> Option<&'static str> {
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

fn format_signed_credits(delta: i64) -> String {
    if delta >= 0 {
        format!("+{}", grouped(delta.unsigned_abs()))
    } else {
        format!("-{}", grouped(delta.unsigned_abs()))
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
    // -----------------------------------------------------------------------
    // Band 6: Dedicated Full-Width Recent Credits Ledger (Fixed 224px Height)
    // -----------------------------------------------------------------------

    pub(super) fn render_global_dedicated_ledger_band(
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
}
