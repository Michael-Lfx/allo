//! Band 2 of Global Progress Board: 1:1:1 equal-height Visualization Trio
//! (Model Call / Work Access Mix, Spendable Credits Mix, and 24-Hour Active Rhythm).

use std::collections::BTreeMap;

use flowy_studio_ports::credits::{
    BillingMode, ModelCallsSnapshot, RemoteLoadState, UsageTypeSummary, grouped,
};
use flowy_ui as theme;
use flowy_ui::selectable;
use gpui::{AnyElement, div, prelude::*, px};

use crate::charts::{
    BarDatum, DonutSlice, InteractiveBarChart, InteractiveDonut,
    proportional_hbar_row,
};
use crate::view::BoardView;

fn localized_usage_title(
    item: &UsageTypeSummary,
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum ModelCallsCardState {
    Loading,
    Unavailable,
    Empty,
    Populated(Vec<(String, usize, u64)>),
}

fn classify_model_calls_state(
    model_calls: &RemoteLoadState<ModelCallsSnapshot>,
) -> ModelCallsCardState {
    match model_calls {
        RemoteLoadState::Loading | RemoteLoadState::Idle => {
            ModelCallsCardState::Loading
        }
        RemoteLoadState::Error | RemoteLoadState::Unavailable => {
            ModelCallsCardState::Unavailable
        }
        RemoteLoadState::Ready(calls) => {
            let mut agg: BTreeMap<String, (usize, u64)> = BTreeMap::new();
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
            let mut ranked: Vec<(String, usize, u64)> = agg
                .into_iter()
                .map(|(name, (calls, creds))| (name, calls, creds))
                .collect();
            ranked.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)));
            ranked.truncate(5);
            if ranked.is_empty() {
                ModelCallsCardState::Empty
            } else {
                ModelCallsCardState::Populated(ranked)
            }
        }
    }
}

impl BoardView {
    // -----------------------------------------------------------------------
    // Band 2: 1:1:1 Equal-Height Visualization Trio (Model + Credits + 24h Rhythm)
    // -----------------------------------------------------------------------

    pub(super) fn render_global_charts_trio_band(
        &self,
        wide: bool,
    ) -> AnyElement {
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
        if !self.board_credits().billing_mode.supports_full_billing() {
            let ro = self.board_snapshot().readonly_works;
            let rw = self.board_snapshot().readwrite_works;
            let total = ro + rw;
            let body: AnyElement = if let Some(ro_pct) =
                (ro * 100).checked_div(total)
            {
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
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(selectable::label(self.t("board.work_access_empty")))
                    .into_any_element()
            };
            return theme::PanelCard::new(self.t("board.work_access_title"))
                .trailing(
                    div()
                        .flex_none()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(
                            self.t("board.local_stats_tag"),
                        )),
                )
                .h_full()
                .gap(self.theme.space(12.))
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

        let (subtitle, body): (String, AnyElement) =
            match classify_model_calls_state(&self.board_credits().model_calls)
            {
                ModelCallsCardState::Loading => (
                    String::new(),
                    div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(self.t("credits.loading")))
                        .into_any_element(),
                ),
                ModelCallsCardState::Unavailable => (
                    self.t("credits.unavailable"),
                    div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(
                            self.t("board.billing_load_failed"),
                        ))
                        .into_any_element(),
                ),
                ModelCallsCardState::Empty => (
                    self.t("board.model_calls_empty_tag"),
                    div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(
                            self.t("board.model_calls_empty_desc"),
                        ))
                        .into_any_element(),
                ),
                ModelCallsCardState::Populated(ranked) => {
                    let total_calls: usize = ranked.iter().map(|r| r.1).sum();
                    let total_credits: u64 = ranked.iter().map(|r| r.2).sum();
                    let denom_credits = total_credits.max(1);
                    let denom_calls = total_calls.max(1);
                    let slices: Vec<DonutSlice> = ranked
                        .iter()
                        .enumerate()
                        .map(|(i, (name, calls, creds))| {
                            let share =
                                ((*creds * 100) / denom_credits).min(100);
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
                                .text_size(self.theme.caption_size())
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
                                                .child(selectable::label(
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

                    (
                        self.tf(
                            "board.model_calls_total",
                            &[("count", &total_calls.to_string())],
                        ),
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
                            .into_any_element(),
                    )
                }
            };

        let mut card = theme::PanelCard::new(self.t("board.model_dist_title"))
            .h_full()
            .child(body);
        if !subtitle.is_empty() {
            card = card.trailing(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(selectable::label(subtitle)),
            );
        }
        card.into_any_element()
    }

    fn render_credits_mix_card(&self) -> AnyElement {
        match &self.board_credits().billing_mode {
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
            .board_credits()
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
                            .text_size(self.theme.caption_size())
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
                                            .child(selectable::label(name)),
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
                    .child(theme::h_divider())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .text_size(self.theme.caption_size())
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
                String::new(),
                div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(selectable::label(self.t("credits.loading")))
                    .into_any_element(),
            ),
            RemoteLoadState::Error | RemoteLoadState::Unavailable => (
                self.t("credits.unavailable"),
                div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(selectable::label(
                        self.t("board.billing_load_failed"),
                    ))
                    .into_any_element(),
            ),
        };

        let mut card = theme::PanelCard::new(self.t("board.credits_mix_title"))
            .h_full()
            .child(body);
        if !sub_label.is_empty() {
            card = card.trailing(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(sub_label),
            );
        }
        card.into_any_element()
    }

    fn render_rhythm_24h_card(&self) -> AnyElement {
        let rhythm = self.board_snapshot().rhythm_24h;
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

        theme::PanelCard::new(self.t("board.rhythm_24h_title"))
            .trailing(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(peak_label),
            )
            .h_full()
            .justify_between()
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
                            .text_size(
                                flowy_ui::ResolvedTheme::MICRO_LABEL_SIZE,
                            )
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
}

#[cfg(test)]
mod charts_trio_tests {
    use flowy_studio_ports::credits::{
        ModelCallEntry, ModelCallsSnapshot, RemoteLoadState,
    };

    use super::{ModelCallsCardState, classify_model_calls_state};

    #[test]
    fn model_calls_loading_and_error_never_collapse_into_empty_state() {
        assert_eq!(
            classify_model_calls_state(&RemoteLoadState::Loading),
            ModelCallsCardState::Loading
        );
        assert_eq!(
            classify_model_calls_state(&RemoteLoadState::Idle),
            ModelCallsCardState::Loading
        );
        assert_eq!(
            classify_model_calls_state(&RemoteLoadState::Error),
            ModelCallsCardState::Unavailable
        );
        assert_eq!(
            classify_model_calls_state(&RemoteLoadState::Unavailable),
            ModelCallsCardState::Unavailable
        );
        assert_eq!(
            classify_model_calls_state(&RemoteLoadState::Ready(
                ModelCallsSnapshot::default()
            )),
            ModelCallsCardState::Empty
        );

        let populated = classify_model_calls_state(&RemoteLoadState::Ready(
            ModelCallsSnapshot {
                total: 2,
                entries: vec![
                    ModelCallEntry {
                        model_name: "model-a".into(),
                        credit_consumed: 20,
                        ..ModelCallEntry::default()
                    },
                    ModelCallEntry {
                        model_name: "model-b".into(),
                        credit_consumed: 80,
                        ..ModelCallEntry::default()
                    },
                ],
            },
        ));
        assert_eq!(
            populated,
            ModelCallsCardState::Populated(vec![
                ("model-b".into(), 1, 80),
                ("model-a".into(), 1, 20),
            ])
        );
    }
}
