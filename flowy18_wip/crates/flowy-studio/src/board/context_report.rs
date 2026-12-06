//! GPUI rendering and theme color helpers for the Multi-Agent Context Explorer
//! card on the Single-Session Board. Pure read models and token estimators live
//! in `crate::ports::context_report`.

use flowy_ui as theme;
use gpui::{
    AnimationExt as _, AnyElement, Context, FontWeight, Rgba, div, prelude::*,
    px,
};

use crate::board::charts::{DonutSlice, InteractiveDonut};
use crate::panel::StudioPanel;
pub use crate::ports::context_report::{
    AgentContextReport, ContextCategoryKind, ContextPressureLevel,
    ContextReportLabels, DEFAULT_CONTEXT_WINDOW_TOKENS, cache_hit_pct,
    format_tokens_with_accuracy, format_window_k, peak_session_context_pct,
};
#[cfg(test)]
pub use crate::ports::context_report::{
    estimate_child_work_context, estimate_router_context,
};
use crate::ports::{ContextAccuracy, SessionBoardGroup};

#[must_use]
pub fn context_category_color(
    kind: ContextCategoryKind,
    theme: theme::ResolvedTheme,
) -> Rgba {
    match kind {
        ContextCategoryKind::SystemPrompt => theme.viz_ctx_normal(),
        ContextCategoryKind::ToolDefinitions => theme.viz_purple(),
        ContextCategoryKind::SkillsMcp => theme.viz_teal(),
        ContextCategoryKind::WorkSnapshots => theme.viz_blue(),
        ContextCategoryKind::ConversationHistory => theme.viz_fawn(),
    }
}

/// Selects semantic context pressure color (`< 60%` calm neutral, `60-79%` warn, `>= 80%` danger).
#[must_use]
pub fn context_pressure_color(pct: u8, theme: theme::ResolvedTheme) -> Rgba {
    match ContextPressureLevel::from_pct(pct) {
        ContextPressureLevel::Danger => theme.viz_danger(),
        ContextPressureLevel::Warn => theme.viz_warn(),
        ContextPressureLevel::Normal => theme.viz_ctx_normal(),
    }
}

impl StudioPanel {
    /// Active model context window size from `catalog`, falling back to `256K`.
    #[must_use]
    pub(crate) fn active_context_window_tokens(&self) -> u64 {
        self.catalog
            .selected_model()
            .map(|m| m.context_window)
            .filter(|&w| w > 0)
            .unwrap_or(DEFAULT_CONTEXT_WINDOW_TOKENS)
    }

    /// Builds independent context reports for Router and every Child Work in `group`.
    pub(crate) fn build_session_context_reports(
        &self,
        group: &SessionBoardGroup,
    ) -> Vec<AgentContextReport> {
        let window = self.active_context_window_tokens();
        let labels = ContextReportLabels {
            router_label: self.t("board.router_agent_label"),
            workspace_hint: self.t("board.ctx_item_workspace"),
            builtin_tools: self.t("board.ctx_item_builtin_tools"),
            skills_catalog: self.t("board.ctx_item_skills_catalog"),
            work_snapshots: self.t("board.ctx_item_work_snapshots"),
            contract: self.t("board.ctx_item_contract"),
            history_user: self.t("board.ctx_item_user_msgs"),
            history_assistant: self.t("board.ctx_item_assistant_msgs"),
            history_tools: self.t("board.ctx_item_tool_outputs"),
        };
        crate::ports::context_report::build_session_context_reports(
            group,
            self.installed_skills.len(),
            window,
            &labels,
        )
    }

    /// Renders the Single-Session Band 3 right card: Active Agent Independent Context Report.
    ///
    /// Keeps all 5 category rows permanently single-line (zero inline accordion
    /// jitter); clicking any category opens the window-root `BoardModal::ContextDetail`.
    pub(crate) fn render_agent_context_report_card(
        &self,
        session_id: &str,
        report: &AgentContextReport,
        agent_dot_color: Rgba,
        wide: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let free_tokens = report
            .context_window_tokens
            .saturating_sub(report.used_tokens);
        let free_pct = 100_u8.saturating_sub(report.usage_pct);
        let window_k = format_window_k(report.context_window_tokens);

        let badge_text = if report.is_router {
            self.t("board.router_agent_label")
        } else {
            self.tf("board.work_agent_badge", &[("name", &report.short_label)])
        };
        let accuracy_label = match report.accuracy {
            ContextAccuracy::Estimated => self.t("diag.ctx_estimated"),
            ContextAccuracy::ProviderReported => self.t("diag.ctx_reported"),
        };
        let accuracy_color = match report.accuracy {
            ContextAccuracy::Estimated => self.theme.status_attention(),
            ContextAccuracy::ProviderReported => self.theme.status_verified(),
        };
        let mut header_right = self.tf(
            "board.ctx_usage_summary",
            &[
                (
                    "used",
                    &format_tokens_with_accuracy(
                        report.used_tokens,
                        report.accuracy,
                    ),
                ),
                (
                    "free",
                    &format_tokens_with_accuracy(free_tokens, report.accuracy),
                ),
                ("window", &window_k),
            ],
        );
        if let Some(cached) = report.cache_read_tokens.filter(|&n| n > 0) {
            let hit_pct = cache_hit_pct(report.used_tokens, cached);
            let cache_text = self.tf(
                "diag.ctx_cache_hit",
                &[
                    ("pct", &hit_pct.to_string()),
                    (
                        "tokens",
                        &format_tokens_with_accuracy(
                            cached,
                            ContextAccuracy::ProviderReported,
                        ),
                    ),
                ],
            );
            header_right = format!("{header_right} | {cache_text}");
        }

        let donut_slices: Vec<DonutSlice> = report
            .categories
            .iter()
            .filter(|cat| cat.tokens > 0)
            .map(|cat| {
                let pct = ((cat.tokens as f64
                    / report.context_window_tokens as f64)
                    * 100.0)
                    .round() as u64;
                DonutSlice {
                    label: self.t(cat.kind.label_key()),
                    detail: format!(
                        "{} tokens ({pct}%)",
                        format_tokens_with_accuracy(
                            cat.tokens,
                            ContextAccuracy::Estimated
                        )
                    ),
                    value: cat.tokens as f32,
                    color: context_category_color(cat.kind, self.theme),
                }
            })
            .collect();

        let policy = crate::board::effective_motion_policy(
            self.theme.motion_policy(),
            cx,
        );
        let switch_epoch = self.board_state.agent_switch_epoch;
        let fill_ratio = ((report.used_tokens as f32)
            / (report.context_window_tokens.max(1) as f32))
            .clamp(0.0, 1.0);
        let donut = InteractiveDonut::new(
            "board-ctx-donut",
            donut_slices,
            124.0,
            10.0,
            format!("{}%", report.usage_pct),
            self.tf("board.ctx_free_pct", &[("pct", &free_pct.to_string())]),
            self.theme,
        )
        .fill_ratio(fill_ratio)
        .motion_policy(policy)
        .center_roll_epoch(switch_epoch);

        let left_visual = div()
            .w(px(148.))
            .flex_none()
            .py(px(4.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .child(donut)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(
                        div()
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(self.theme.helper_size())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.ink())
                            .child(report.label.clone()),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(self.tf(
                                "board.ctx_isolated_window",
                                &[("window", &window_k)],
                            ))),
                    ),
            );

        let total_used_f = (report.used_tokens.max(1)) as f32;
        let mut tree = if wide {
            div().flex_1().min_w_0()
        } else {
            div().w_full().min_w_0()
        }
        .flex()
        .flex_col()
        .gap(px(6.));

        for (cat_idx, cat) in report.categories.iter().enumerate() {
            let cat_name = self.t(cat.kind.label_key());
            let cat_color = context_category_color(cat.kind, self.theme);
            let share = ((cat.tokens as f32) / total_used_f).clamp(0.03, 1.0);
            let aid = report.agent_id.clone();
            let sid = session_id.to_owned();
            let kind = cat.kind;
            let hover_bg = self.theme.soft();
            let hover_border = self.theme.control_border_hover();

            let target_fraction = if cat.tokens == 0 { 0.0 } else { share };
            let bar_fill_base = div()
                .h_full()
                .rounded(self.theme.radius_pill())
                .bg(cat_color);
            let bar_fill: AnyElement =
                if crate::motion::travel_scale(policy) <= 0.0 {
                    bar_fill_base
                        .w(gpui::relative(target_fraction))
                        .into_any_element()
                } else {
                    bar_fill_base
                        .with_spring(
                            ("board-ctx-cat-bar", cat_idx as u64),
                            gpui::SpringAnimation::new(
                                crate::motion::spring_crit(),
                            )
                            .to(target_fraction),
                            |el, frac| {
                                el.w(gpui::relative(frac.clamp(0.0, 1.0)))
                            },
                        )
                        .into_any_element()
                };

            let cat_row = theme::interactive(
                ("board-ctx-cat", cat_idx as u64),
                cat_name.clone(),
                &self.theme,
            )
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .hover(move |s| s.bg(hover_bg).border_color(hover_border))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().size(px(8.)).flex_none().rounded(px(2.)).bg(cat_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(self.theme.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(cat_name),
            )
            .child(
                div()
                    .w(px(56.))
                    .h(px(6.))
                    .flex_none()
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.line())
                    .overflow_hidden()
                    .child(bar_fill),
            )
            .child(
                div()
                    .w(px(56.))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_right()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(format_tokens_with_accuracy(
                        cat.tokens,
                        ContextAccuracy::Estimated,
                    )),
            )
            .child(
                theme::icons::chevron_right()
                    .size(px(12.))
                    .flex_none()
                    .text_color(self.theme.muted()),
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.open_board_context_detail(
                    aid.clone(),
                    sid.clone(),
                    kind,
                    cx,
                );
            }));

            tree = tree.child(cat_row);
        }

        let body_layout = if wide {
            div()
                .debug_selector(|| "board-context-report-body".to_owned())
                .w_full()
                .flex()
                .flex_row()
                .items_start()
                .justify_start()
                .gap(self.theme.space(16.))
                .child(left_visual)
                .child(tree)
        } else {
            div()
                .debug_selector(|| "board-context-report-body".to_owned())
                .w_full()
                .flex()
                .flex_col()
                .items_start()
                .justify_start()
                .gap(self.theme.space(12.))
                .child(left_visual)
                .child(tree)
        };

        div()
            .debug_selector(|| "board-context-report-card".to_owned())
            .w_full()
            .h_full()
            .p(self.theme.space(14.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .justify_start()
            .gap(self.theme.space(12.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::label(
                                        self.t("board.ctx_report_title"),
                                    )),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w_full()
                                    .overflow_hidden()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(self.theme.radius_pill())
                                    .border_1()
                                    .border_color(self.theme.hairline())
                                    .bg(self.theme.soft())
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .size(px(6.))
                                            .flex_none()
                                            .rounded(self.theme.radius_pill())
                                            .bg(agent_dot_color),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(self.theme.ink())
                                            .child(crate::selectable::label(
                                                badge_text,
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(accuracy_color)
                                    .child(crate::selectable::label(
                                        accuracy_label,
                                    )),
                            ),
                    )
                    .child({
                        let summary_line = div()
                            .w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .text_size(px(11.5))
                            .line_height(px(16.))
                            .text_color(self.theme.muted())
                            .child(header_right);
                        if switch_epoch > 0
                            && crate::motion::travel_scale(policy) > 0.0
                        {
                            div()
                                .w_full()
                                .overflow_hidden()
                                .child(crate::motion::counter_roll_reveal(
                                    ("board-ctx-usage-roll", switch_epoch),
                                    policy,
                                    summary_line,
                                ))
                                .into_any_element()
                        } else {
                            summary_line.into_any_element()
                        }
                    }),
            )
            .child(body_layout)
            .into_any_element()
    }
}
