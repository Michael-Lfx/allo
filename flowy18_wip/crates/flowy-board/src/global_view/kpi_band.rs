//! Band 1 of Global Progress Board: 4 causal KPI cards, credits KPI,
//! and local sparkline series construction.

use flowy_studio_ports::SessionBoardGroup;
use flowy_studio_ports::credits::{
    BillingMode, CreditsViewState, RemoteLoadState, grouped,
};
use flowy_ui::selectable;
use gpui::{AnyElement, FontWeight, div, prelude::*, px};

use crate::charts::{InteractiveSparkline, SparkPoint};
use crate::session_view::AgentVisualState;
use crate::state::BoardGranularity;
use crate::view::BoardView;

struct KpiCard {
    selector: &'static str,
    title: String,
    period_tag: String,
    value: String,
    is_status_value: bool,
    sub_value: String,
    meta: AnyElement,
    sparkline: Option<AnyElement>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TaskKpiCounts {
    running: usize,
    decision: usize,
    error: usize,
}

/// Buckets sessions into strictly mutually exclusive KPI states
/// (`error` > `decision` > `running`) so `running + decision + error <= sessions.len()`.
fn count_task_kpi_buckets(sessions: &[&SessionBoardGroup]) -> TaskKpiCounts {
    let mut counts = TaskKpiCounts::default();
    for session in sessions {
        if session.has_error {
            counts.error += 1;
        } else if session.has_blocker {
            counts.decision += 1;
        } else if session.is_running {
            counts.running += 1;
        }
    }
    counts
}

impl BoardView {
    // -----------------------------------------------------------------------
    // Band 1: 4 Causal Icon-Free KPI Cards with Interactive X/Y Sparklines
    // -----------------------------------------------------------------------

    pub(super) fn render_global_kpi_band(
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

        let task_counts = count_task_kpi_buckets(sessions);
        let running_tasks = task_counts.running;
        let error_tasks = task_counts.error;
        let decision_tasks = task_counts.decision;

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
            self.board_snapshot().kpi.formal_deliverable_count;
        let pending_deliverables = self.board_snapshot().kpi.approval_count;
        let total_deliverables = verified_deliverables + pending_deliverables;
        let pass_rate = (verified_deliverables * 100)
            .checked_div(total_deliverables)
            .unwrap_or(0)
            .min(100);

        let (pts_tasks, pts_works, pts_deliv, local_period_tasks) =
            self.build_local_kpi_spark_series(gran);

        let kpi_tasks = self.render_kpi_card(KpiCard {
            selector: "board-kpi-tasks",
            title: self.t("board.kpi_tasks_title"),
            period_tag: period_tag.clone(),
            value: sessions.len().to_string(),
            is_status_value: false,
            sub_value: self.t(kpi_tasks_sub_key(sessions.len())),
            meta: div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(self.theme.caption_size())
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
                        .child(selectable::label(self.tf(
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
                        .child(selectable::label(self.tf(
                            "board.kpi_error_n",
                            &[("count", &error_tasks.to_string())],
                        ))),
                )
                .into_any_element(),
            sparkline: Some(
                InteractiveSparkline::new(
                    "board-kpi-spark-tasks",
                    pts_tasks,
                    self.theme.viz_blue(),
                    self.theme,
                )
                .into_any_element(),
            ),
        });

        let kpi_works = self.render_kpi_card(KpiCard {
            selector: "board-kpi-works",
            title: self.t("board.kpi_works_title"),
            period_tag: period_tag.clone(),
            value: total_works.to_string(),
            is_status_value: false,
            sub_value: if total_works > 0 {
                self.tf(
                    "board.kpi_done_rate",
                    &[("pct", &work_done_rate.to_string())],
                )
            } else {
                self.t("board.kpi_no_delegations")
            },
            meta: div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(self.theme.caption_size())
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
                        .child(selectable::label(self.tf(
                            "board.kpi_pending_n",
                            &[("count", &blocked_works.to_string())],
                        ))),
                )
                .into_any_element(),
            sparkline: Some(
                InteractiveSparkline::new(
                    "board-kpi-spark-works",
                    pts_works,
                    self.theme.viz_teal(),
                    self.theme,
                )
                .into_any_element(),
            ),
        });

        let kpi_deliv = self.render_kpi_card(KpiCard {
            selector: "board-kpi-deliverables",
            title: self.t("board.kpi_deliverables_title"),
            period_tag: period_tag.clone(),
            value: total_deliverables.to_string(),
            is_status_value: false,
            sub_value: if total_deliverables > 0 {
                self.tf(
                    "board.kpi_pass_rate",
                    &[("pct", &pass_rate.to_string())],
                )
            } else {
                self.t("board.kpi_no_deliverables")
            },
            meta: div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(self.theme.caption_size())
                .text_color(self.theme.muted())
                .child(selectable::label(self.tf(
                    "board.kpi_verified_n",
                    &[("count", &verified_deliverables.to_string())],
                )))
                .child("|")
                .child(selectable::label(self.tf(
                    "board.kpi_awaiting_n",
                    &[("count", &pending_deliverables.to_string())],
                )))
                .into_any_element(),
            sparkline: Some(
                InteractiveSparkline::new(
                    "board-kpi-spark-deliv",
                    pts_deliv,
                    self.theme.viz_green(),
                    self.theme,
                )
                .into_any_element(),
            ),
        });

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

    fn render_kpi_card(&self, card: KpiCard) -> AnyElement {
        let KpiCard {
            selector,
            title,
            period_tag,
            value,
            is_status_value,
            sub_value,
            meta,
            sparkline,
        } = card;
        div()
            .debug_selector(move || format!("{selector}-card"))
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
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(selectable::label(title)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(period_tag),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_nowrap()
                    .items_baseline()
                    .gap(if is_status_value { px(10.) } else { px(7.) })
                    .overflow_hidden()
                    .child(
                        div()
                            .debug_selector(move || format!("{selector}-value"))
                            .min_w_0()
                            .flex_shrink(1.)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(if is_status_value {
                                self.theme.body_size()
                            } else {
                                self.theme.page_title_size()
                            })
                            .line_height(px(26.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(selectable::label(value)),
                    )
                    .when(!sub_value.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(self.theme.caption_size())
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
        match &self.board_credits().billing_mode {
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
                let balance_sub = match &self.board_credits().balance {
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
                    .board_credits()
                    .consumption_for(gran.to_consumption_dim());
                let (value_text, is_status_value, meta_text, spark_points) =
                    match series_state {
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
                                false,
                                self.t("board.kpi_hover_spark_hint"),
                                pts,
                            )
                        }
                        RemoteLoadState::Loading | RemoteLoadState::Idle => (
                            self.t("credits.loading"),
                            true,
                            self.t("board.kpi_hover_spark_hint"),
                            Vec::new(),
                        ),
                        RemoteLoadState::Error => (
                            self.t("credits.error"),
                            true,
                            self.t("board.billing_load_failed"),
                            Vec::new(),
                        ),
                        RemoteLoadState::Unavailable => (
                            self.t("credits.unavailable"),
                            true,
                            self.t("board.billing_load_failed"),
                            Vec::new(),
                        ),
                    };
                self.render_kpi_card(KpiCard {
                    selector: "board-kpi-credits",
                    title,
                    period_tag,
                    value: value_text,
                    is_status_value,
                    sub_value: balance_sub,
                    meta: div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(meta_text))
                        .into_any_element(),
                    sparkline: Some(
                        InteractiveSparkline::new(
                            "board-kpi-spark-credits",
                            spark_points,
                            self.theme.viz_blue(),
                            self.theme,
                        )
                        .into_any_element(),
                    ),
                })
            }
            BillingMode::FlowyApiKey => {
                let bal_text = self
                    .board_credits()
                    .balance
                    .format_label(|k| self.i18n.t(k));
                let is_status_value = !matches!(
                    self.board_credits().balance,
                    CreditsViewState::Ready { .. }
                );
                self.render_kpi_card(KpiCard {
                    selector: "board-kpi-credits",
                    title: self.t("board.kpi_balance_only_title"),
                    period_tag: self.t("board.billing_badge_balance_only"),
                    value: bal_text,
                    is_status_value,
                    sub_value: String::new(),
                    meta: div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(
                            self.t("board.kpi_flowy_key_desc"),
                        ))
                        .into_any_element(),
                    sparkline: None,
                })
            }
            BillingMode::CustomThirdPartyKey { provider } => {
                let provider_label = if provider.trim().is_empty() {
                    self.t("board.billing_byok_generic")
                } else {
                    provider.clone()
                };
                self.render_kpi_card(KpiCard {
                    selector: "board-kpi-credits",
                    title: self.t("board.kpi_billing_mode_title"),
                    period_tag: self.t("board.billing_no_credits_source"),
                    value: self.tf(
                        "board.billing_byok_short",
                        &[("provider", &provider_label)],
                    ),
                    is_status_value: true,
                    sub_value: String::new(),
                    meta: div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(selectable::label(self.tf(
                            "board.kpi_byok_desc",
                            &[("count", &local_period_tasks.to_string())],
                        )))
                        .into_any_element(),
                    sparkline: None,
                })
            }
            BillingMode::SignedOut => self.render_kpi_card(KpiCard {
                selector: "board-kpi-credits",
                title: self.t("board.kpi_cloud_credits_title"),
                period_tag: self.t("board.billing_signed_out"),
                value: self.t("board.billing_signed_out_title"),
                is_status_value: true,
                sub_value: String::new(),
                meta: div()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(selectable::label(
                        self.t("board.kpi_signed_out_desc"),
                    ))
                    .into_any_element(),
                sparkline: None,
            }),
        }
    }

    fn build_local_kpi_spark_series(
        &self,
        gran: BoardGranularity,
    ) -> (Vec<SparkPoint>, Vec<SparkPoint>, Vec<SparkPoint>, usize) {
        match gran {
            BoardGranularity::Day => {
                let hist = &self.board_snapshot().daily_history;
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
                let slice = &self.board_snapshot().weekly_12w;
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
                let slice = &self.board_snapshot().monthly_12m;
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
}

const fn kpi_tasks_sub_key(count: usize) -> &'static str {
    if count == 1 {
        "board.kpi_tasks_sub_one"
    } else {
        "board.kpi_tasks_sub"
    }
}

#[cfg(test)]
mod kpi_sub_tests {
    use super::{TaskKpiCounts, count_task_kpi_buckets, kpi_tasks_sub_key};
    use flowy_i18n::{I18n, Locale};
    use flowy_studio_ports::SessionBoardGroup;

    #[test]
    fn kpi_tasks_sub_key_switches_singular_and_plural_across_locales() {
        assert_eq!(kpi_tasks_sub_key(0), "board.kpi_tasks_sub");
        assert_eq!(kpi_tasks_sub_key(1), "board.kpi_tasks_sub_one");
        assert_eq!(kpi_tasks_sub_key(2), "board.kpi_tasks_sub");

        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        assert_eq!(i18n.t(kpi_tasks_sub_key(1)), "active task");
        assert_eq!(i18n.t(kpi_tasks_sub_key(2)), "active tasks");

        for locale in Locale::ALL {
            i18n.set_locale(locale);
            let singular = i18n.t("board.kpi_tasks_sub_one");
            assert!(
                !singular.is_empty() && singular != "board.kpi_tasks_sub_one",
                "missing board.kpi_tasks_sub_one for {locale:?}"
            );
        }
    }

    #[test]
    fn task_kpi_buckets_are_strictly_mutually_exclusive() {
        let running_with_blocker = SessionBoardGroup {
            session_id: "s-run-blocker".into(),
            is_running: true,
            has_blocker: true,
            has_error: false,
            ..SessionBoardGroup::default()
        };
        assert_eq!(
            count_task_kpi_buckets(&[&running_with_blocker]),
            TaskKpiCounts {
                running: 0,
                decision: 1,
                error: 0,
            }
        );

        let running_with_error = SessionBoardGroup {
            session_id: "s-run-err".into(),
            is_running: true,
            has_blocker: true,
            has_error: true,
            ..SessionBoardGroup::default()
        };
        let pure_running = SessionBoardGroup {
            session_id: "s-run".into(),
            is_running: true,
            ..SessionBoardGroup::default()
        };
        let idle = SessionBoardGroup {
            session_id: "s-done".into(),
            has_delivered: true,
            ..SessionBoardGroup::default()
        };
        let batch = [
            &running_with_blocker,
            &running_with_error,
            &pure_running,
            &idle,
        ];
        let counts = count_task_kpi_buckets(&batch);
        assert_eq!(
            counts,
            TaskKpiCounts {
                running: 1,
                decision: 1,
                error: 1,
            }
        );
        assert!(counts.running + counts.decision + counts.error <= batch.len());
    }
}
