//! Compact Hub context summary row, clipboard export summary, and focus category.

use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use crate::board::context_report::{
    ContextCategoryKind, context_pressure_color, format_tokens_with_accuracy,
    format_window_k,
};
use crate::board::state::ROUTER_AGENT_ID;
use crate::panel::StudioPanel;
use crate::ports::{ContextAccuracy, DiagnosticsSubView};

impl StudioPanel {
    /// Quiet 1-line borderless Context summary row mounted on the Hub tab
    /// (reads strictly from dirty-cached `cached_active_context_reports`).
    pub(in crate::drawer) fn hub_context_summary_row(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active_sid = self.agent.active_session_id();
        let router_report = self
            .cached_active_context_reports
            .as_ref()
            .filter(|(sid, _)| active_sid.as_deref() == Some(sid.as_str()))
            .and_then(|(_, reports)| {
                reports
                    .iter()
                    .find(|r| r.agent_id == ROUTER_AGENT_ID)
                    .or_else(|| reports.first())
            });

        let ctx_label = self.t("diag.hub_ctx_label");
        let Some(report) = router_report else {
            return theme::interactive(
                "drawer-hub-context-row",
                SharedString::from(format!(
                    "{ctx_label} {}",
                    self.t("diag.hub_ctx_empty")
                )),
                &self.theme,
            )
            .debug_selector(|| "drawer-hub-context-row".to_owned())
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|s| s.bg(self.theme.soft()))
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .child(ctx_label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(px(11.5))
                    .text_color(self.theme.muted())
                    .child(self.t("diag.hub_ctx_empty")),
            )
            .child(
                theme::icons::chevron_right()
                    .size(px(12.))
                    .flex_none()
                    .text_color(self.theme.muted()),
            )
            .on_click(cx.listener(|panel, _, _, cx| {
                panel.handle_inspect(
                    crate::ports::InspectRequest::Diagnostics {
                        session_id: None,
                        sub_view: DiagnosticsSubView::Context,
                        filter: None,
                        focus: None,
                    },
                    cx,
                );
            }))
            .into_any_element();
        };

        let pressure_color =
            context_pressure_color(report.usage_pct, self.theme);
        let pct_label = format!("{}%", report.usage_pct);
        let accuracy_label = match report.accuracy {
            ContextAccuracy::Estimated => self.t("diag.ctx_estimated"),
            ContextAccuracy::ProviderReported => self.t("diag.ctx_reported"),
        };
        let meta_label = format!(
            "{} / {} ({accuracy_label})",
            format_tokens_with_accuracy(report.used_tokens, report.accuracy),
            format_window_k(report.context_window_tokens),
        );

        let bar_total = report.context_window_tokens.max(1) as f32;
        let visible_cats: Vec<_> = report
            .categories
            .iter()
            .filter(|cat| cat.tokens > 0)
            .collect();
        let last_ix = visible_cats.len().saturating_sub(1);
        let pill_radius = self.theme.radius_pill();
        let mut mini_bar = div()
            .w(px(44.))
            .h(px(4.))
            .flex_none()
            .rounded(pill_radius)
            .bg(self.theme.soft())
            .overflow_hidden()
            .flex();
        for (ix, cat) in visible_cats.iter().enumerate() {
            let frac = ((cat.tokens as f32) / bar_total).clamp(0.02, 1.0);
            mini_bar = mini_bar.child(
                div()
                    .h_full()
                    .w(gpui::relative(frac))
                    .bg(cat.kind.color(self.theme))
                    .when(ix == 0, |seg| seg.rounded_l(pill_radius))
                    .when(ix == last_ix, |seg| seg.rounded_r(pill_radius)),
            );
        }

        theme::interactive(
            "drawer-hub-context-row",
            SharedString::from(format!("{ctx_label} {pct_label} {meta_label}")),
            &self.theme,
        )
        .debug_selector(|| "drawer-hub-context-row".to_owned())
        .w_full()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|s| s.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(self.theme.muted())
                .child(ctx_label),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pressure_color)
                .child(pct_label),
        )
        .child(mini_bar)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(px(11.))
                .text_color(self.theme.muted())
                .child(meta_label),
        )
        .child(
            theme::icons::chevron_right()
                .size(px(12.))
                .flex_none()
                .text_color(self.theme.muted()),
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.handle_inspect(
                crate::ports::InspectRequest::Diagnostics {
                    session_id: None,
                    sub_view: DiagnosticsSubView::Context,
                    filter: None,
                    focus: None,
                },
                cx,
            );
        }))
        .into_any_element()
    }

    /// Formats a compact 1-line context summary for diagnostic clipboard export.
    #[must_use]
    pub(crate) fn active_context_clipboard_summary(
        &self,
        session_id: &str,
    ) -> Option<String> {
        let report = self
            .cached_active_context_reports
            .as_ref()
            .filter(|(sid, _)| sid == session_id)
            .and_then(|(_, list)| {
                list.iter()
                    .find(|r| r.agent_id == self.diagnostics_context_agent)
                    .or_else(|| list.first())
            })?;
        let accuracy_tag = match report.accuracy {
            ContextAccuracy::Estimated => "est.",
            ContextAccuracy::ProviderReported => "measured",
        };
        let mut summary = format!(
            "{} {}% ({} / {} {accuracy_tag})",
            report.label,
            report.usage_pct,
            format_tokens_with_accuracy(report.used_tokens, report.accuracy),
            format_window_k(report.context_window_tokens),
        );
        if let Some(cached) = report.cache_read_tokens.filter(|&n| n > 0) {
            summary = format!(
                "{summary} [cached {}]",
                format_tokens_with_accuracy(
                    cached,
                    ContextAccuracy::ProviderReported
                )
            );
        }
        Some(summary)
    }

    /// Default category used when popping `BoardModal::ContextDetail` from
    /// Diagnostics Context sub-view.
    #[must_use]
    pub(crate) fn primary_context_focus_category(&self) -> ContextCategoryKind {
        for kind in [
            ContextCategoryKind::ConversationHistory,
            ContextCategoryKind::WorkSnapshots,
            ContextCategoryKind::SkillsMcp,
            ContextCategoryKind::ToolDefinitions,
            ContextCategoryKind::SystemPrompt,
        ] {
            if self.diagnostics_expanded_ctx_cats.contains(kind.key()) {
                return kind;
            }
        }
        ContextCategoryKind::ConversationHistory
    }
}
