//! Band 3 (left) of Global Progress Board: Activity Heatmap, 4-stat summary,
//! and period bar breakdowns.

use std::collections::HashMap;

use chrono::{Datelike, Local, NaiveDate};
use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, Rgba, div, prelude::*, px};

use crate::board::charts::{
    BarDatum, HeatmapCell, InteractiveBarChart, InteractiveHeatmapGrid,
    compute_heatmap_layout,
};
use crate::board::state::{ActivityMetric, BoardGranularity};
use crate::credits::grouped;
use crate::panel::StudioPanel;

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

impl StudioPanel {
    pub(super) fn render_activity_heatmap_card(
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
}
