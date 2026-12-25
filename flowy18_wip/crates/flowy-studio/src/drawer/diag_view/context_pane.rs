//! Diagnostics context breakdown sub-view with agent switcher and categories.

use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use crate::board::context_report::{
    AgentContextReport, cache_hit_pct, context_category_color,
    context_pressure_color, format_tokens_with_accuracy, format_window_k,
};
use crate::drawer::shell_view::{
    DrawerCollapsibleReveal, effective_motion_policy,
};
use crate::drawer::workbench::WorkbenchDrawer;
use crate::ports::ContextAccuracy;

impl WorkbenchDrawer {
    /// Context breakdown sub-view sharing `flowy_board::context_report` categories,
    /// agent switcher tabs, honest `估算` accuracy tag, and borderless groups.
    pub(super) fn render_diagnostics_context_pane(
        &self,
        session_id: &str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let reports: &[AgentContextReport] = self
            .host
            .cached_active_context_reports
            .as_ref()
            .filter(|(sid, _)| sid == session_id || session_id.is_empty())
            .map_or(&[], |(_, list)| list.as_slice());

        let Some(report) = reports
            .iter()
            .find(|r| r.agent_id == self.diagnostics_drawer.context_agent)
            .or_else(|| reports.first())
        else {
            return div()
                .debug_selector(|| "drawer-diag-ctx-empty".to_owned())
                .w_full()
                .px(self.theme.space(12.))
                .py(self.theme.space(20.))
                .text_size(self.theme.caption_size())
                .text_color(self.theme.muted())
                .text_center()
                .child(crate::selectable::label(self.t("diag.hub_ctx_empty")))
                .into_any_element();
        };

        let accuracy = report.accuracy;
        let accuracy_label = match accuracy {
            ContextAccuracy::Estimated => self.t("diag.ctx_estimated"),
            ContextAccuracy::ProviderReported => self.t("diag.ctx_reported"),
        };
        let accuracy_color = match accuracy {
            ContextAccuracy::Estimated => self.theme.status_attention(),
            ContextAccuracy::ProviderReported => self.theme.status_verified(),
        };

        let mut root = div()
            .debug_selector(|| "drawer-diag-ctx-body".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(12.));

        // Inline agent switcher + honest accuracy label.
        let mut agent_tabs = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(self.theme.space(10.));
        for candidate in reports {
            let active = candidate.agent_id == report.agent_id;
            let target_id = candidate.agent_id.clone();
            let label =
                format!("{} ({}%)", candidate.short_label, candidate.usage_pct);
            agent_tabs = agent_tabs.child(
                theme::interactive(
                    SharedString::from(format!(
                        "drawer-diag-ctx-agent-{}",
                        candidate.agent_id
                    )),
                    SharedString::from(label.clone()),
                    &self.theme,
                )
                .px(px(4.))
                .pb(px(3.))
                .border_b_2()
                .border_color(if active {
                    self.theme.selected_ink()
                } else {
                    self.theme.ink().opacity(0.0)
                })
                .cursor_pointer()
                .text_size(self.theme.caption_size())
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    self.theme.selected_ink()
                } else {
                    self.theme.muted()
                })
                .child(label)
                .on_click(cx.listener(
                    move |drawer, _, _, cx| {
                        drawer
                            .diagnostics_drawer
                            .context_agent
                            .clone_from(&target_id);
                        cx.notify();
                    },
                )),
            );
        }

        root = root.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(agent_tabs)
                .child(
                    div()
                        .flex_none()
                        .text_size(self.theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(accuracy_color)
                        .child(accuracy_label),
                ),
        );

        // Hero usage summary + 5-segment stacked bar.
        let pressure_color =
            context_pressure_color(report.usage_pct, self.theme);
        let window_k = format_window_k(report.context_window_tokens);
        let used_compact =
            format_tokens_with_accuracy(report.used_tokens, report.accuracy);
        let free_tokens = report
            .context_window_tokens
            .saturating_sub(report.used_tokens);
        let usage_summary = self.tf(
            "board.ctx_usage_summary",
            &[
                ("used", &used_compact),
                (
                    "free",
                    &format_tokens_with_accuracy(free_tokens, report.accuracy),
                ),
                ("window", &window_k),
            ],
        );
        let cache_hit_line = report
            .cache_read_tokens
            .filter(|&cached| cached > 0)
            .map(|cached| {
                let pct = cache_hit_pct(report.used_tokens, cached);
                self.tf(
                    "diag.ctx_cache_hit",
                    &[
                        ("pct", &pct.to_string()),
                        (
                            "tokens",
                            &format_tokens_with_accuracy(
                                cached,
                                ContextAccuracy::ProviderReported,
                            ),
                        ),
                    ],
                )
            });

        let bar_total = report.context_window_tokens.max(1) as f32;
        let visible_cats: Vec<_> = report
            .categories
            .iter()
            .filter(|cat| cat.tokens > 0)
            .collect();
        let last_ix = visible_cats.len().saturating_sub(1);
        let pill_radius = self.theme.radius_pill();
        let mut stacked_bar = div()
            .w_full()
            .h(px(6.))
            .rounded(pill_radius)
            .bg(self.theme.soft())
            .overflow_hidden()
            .flex()
            .gap(px(1.));
        for (ix, cat) in visible_cats.iter().enumerate() {
            let frac = ((cat.tokens as f32) / bar_total).clamp(0.01, 1.0);
            stacked_bar = stacked_bar.child(
                div()
                    .h_full()
                    .w(gpui::relative(frac))
                    .bg(context_category_color(cat.kind, self.theme))
                    .when(ix == 0, |seg| seg.rounded_l(pill_radius))
                    .when(ix == last_ix, |seg| seg.rounded_r(pill_radius)),
            );
        }

        root = root.child(
            div()
                .w_full()
                .px(px(4.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_baseline()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pressure_color)
                                .child(crate::selectable::label(format!(
                                    "{}%",
                                    report.usage_pct
                                ))),
                        )
                        .child(
                            div()
                                .text_size(self.theme.caption_size())
                                .text_color(self.theme.muted())
                                .child(crate::selectable::label(usage_summary)),
                        ),
                )
                .child(stacked_bar)
                .when_some(cache_hit_line, |col, hit_text| {
                    col.child(
                        div()
                            .debug_selector(|| {
                                "drawer-diag-ctx-cache-hit".to_owned()
                            })
                            .w_full()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(hit_text)),
                    )
                }),
        );

        // Borderless collapsible 5-category list.
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let mut cat_list = div().w_full().flex().flex_col().gap(px(2.));
        for cat in &report.categories {
            let cat_key = cat.kind.key().to_owned();
            let expanded =
                self.diagnostics_drawer.expanded_ctx_cats.contains(&cat_key);
            let cat_label = self.t(cat.kind.label_key());
            let cat_color = context_category_color(cat.kind, self.theme);
            let toggle_key = cat_key.clone();

            let head = theme::interactive(
                SharedString::from(format!("drawer-diag-ctx-cat-{cat_key}")),
                SharedString::from(format!(
                    "{cat_label} {}",
                    format_tokens_with_accuracy(
                        cat.tokens,
                        ContextAccuracy::Estimated
                    )
                )),
                &self.theme,
            )
            .w_full()
            .px(px(6.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|s| s.bg(self.theme.hover_bg()))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_none().text_color(self.theme.muted()).child(
                crate::motion::rotating_chevron(
                    SharedString::from(format!(
                        "drawer-diag-ctx-chev-{cat_key}"
                    )),
                    expanded,
                    px(11.),
                    policy,
                ),
            ))
            .child(div().size(px(7.)).flex_none().rounded(px(2.)).bg(cat_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(self.theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(cat_label),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(format_tokens_with_accuracy(
                        cat.tokens,
                        ContextAccuracy::Estimated,
                    )),
            )
            .on_click(cx.listener(move |drawer, _, _, cx| {
                if !drawer
                    .diagnostics_drawer
                    .expanded_ctx_cats
                    .remove(&toggle_key)
                {
                    drawer
                        .diagnostics_drawer
                        .expanded_ctx_cats
                        .insert(toggle_key.clone());
                }
                cx.notify();
            }));

            let mut items_col = div()
                .w_full()
                .pl(px(24.))
                .pr(px(8.))
                .pb(px(6.))
                .pt(px(2.))
                .flex()
                .flex_col()
                .gap(px(4.));
            if cat.items.is_empty() {
                items_col = items_col.child(
                    div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(crate::selectable::text(
                            SharedString::from(format!(
                                "diag-ctx-empty-{}-{cat_key}",
                                report.agent_id
                            )),
                            self.t("board.ctx_category_empty"),
                        )),
                );
            } else {
                for (item_ix, (item_name, item_tokens)) in
                    cat.items.iter().enumerate()
                {
                    items_col = items_col.child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .text_size(self.theme.caption_size())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::text(
                                        SharedString::from(format!(
                                            "diag-ctx-item-{}-{cat_key}-{item_ix}",
                                            report.agent_id
                                        )),
                                        item_name.clone(),
                                    )),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::text(
                                        SharedString::from(format!(
                                            "diag-ctx-tok-{}-{cat_key}-{item_ix}",
                                            report.agent_id
                                        )),
                                        format_tokens_with_accuracy(
                                            *item_tokens,
                                            ContextAccuracy::Estimated,
                                        ),
                                    )),
                            ),
                    );
                }
            }

            let estimated_h = (cat.items.len().max(1) as f32)
                .mul_add(22.0, 12.0)
                .min(180.0);
            cat_list = cat_list.child(
                div().w_full().flex().flex_col().child(head).child(
                    DrawerCollapsibleReveal {
                        state_key: SharedString::from(format!(
                            "drawer-diag-ctx-h-{}-{cat_key}",
                            report.agent_id
                        ))
                        .into(),
                        reveal_id: SharedString::from(format!(
                            "drawer-diag-ctx-body-{}-{cat_key}",
                            report.agent_id
                        ))
                        .into(),
                        expanded,
                        estimated_height: estimated_h,
                        policy,
                        content: if expanded {
                            items_col.into_any_element()
                        } else {
                            div().into_any_element()
                        },
                    },
                ),
            );
        }

        root.child(cat_list).into_any_element()
    }
}
