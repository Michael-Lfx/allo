//! Collapsible scheduled automation result cards inside the chat feed.

use flowy_agent::{AutomationResultMetadata, AutomationRunOutcome};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{Context, FontWeight, SharedString, div, prelude::*, px};

use super::{ChatFeed, RetryAutomation, sanitize_user_facing_bubble};
use crate::markdown;

/// Maximum Unicode scalar chars shown inline inside the read-only task prompt
/// section before appending an ellipsis.
const MAX_DISPLAY_PROMPT_CHARS: usize = 600;

fn format_local_start_time(started_at_ms: Option<i64>) -> Option<String> {
    let ts = started_at_ms?;
    let dt = chrono::DateTime::from_timestamp_millis(ts)?;
    Some(
        dt.with_timezone(&chrono::Local)
            .format("%m-%d %H:%M")
            .to_string(),
    )
}

pub(super) fn resolve_card_body(
    text: &str,
    meta: &AutomationResultMetadata,
    t: &dyn Fn(&str) -> String,
) -> String {
    let raw_body = text.trim();
    match meta.outcome {
        AutomationRunOutcome::Partial if raw_body.is_empty() => {
            t("chat.status_partial")
        }
        AutomationRunOutcome::Succeeded
        | AutomationRunOutcome::Partial
        | AutomationRunOutcome::ScheduleExpired => {
            if raw_body.is_empty() {
                String::new()
            } else {
                sanitize_user_facing_bubble(raw_body, t)
            }
        }
        AutomationRunOutcome::Failed => {
            crate::pending_card::sanitize_public_error_summary(raw_body, t)
        }
        AutomationRunOutcome::Interrupted => {
            if raw_body.is_empty() {
                t("notifications.automation_interrupted")
            } else {
                crate::pending_card::sanitize_public_error_summary(raw_body, t)
            }
        }
    }
}

fn truncate_prompt_display(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(MAX_DISPLAY_PROMPT_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}\u{2026}")
    } else {
        head
    }
}

impl ChatFeed {
    pub(super) fn automation_result_card(
        &self,
        index: usize,
        text: &str,
        meta: &AutomationResultMetadata,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let row_id = self.row_ids[index];
        let expanded = self.expanded_rows.contains(&row_id);
        let is_failed = matches!(
            meta.outcome,
            AutomationRunOutcome::Failed | AutomationRunOutcome::Interrupted
        );
        let (status_key, badge_fg, badge_bg) = match meta.outcome {
            AutomationRunOutcome::Partial => (
                "chat.status_partial",
                self.theme.status_attention(),
                self.theme.status_attention_bg(),
            ),
            AutomationRunOutcome::ScheduleExpired => (
                "auto.state_paused",
                self.theme.status_attention(),
                self.theme.status_attention_bg(),
            ),
            AutomationRunOutcome::Succeeded => (
                "auto.succeeded",
                self.theme.status_verified(),
                self.theme.status_verified_bg(),
            ),
            AutomationRunOutcome::Failed => {
                ("auto.failed", self.theme.danger(), self.theme.danger_bg())
            }
            AutomationRunOutcome::Interrupted => (
                "auto.interrupted",
                self.theme.danger(),
                self.theme.danger_bg(),
            ),
        };
        let status_label = self.t(status_key);
        let title = if meta.title.trim().is_empty() {
            self.t("auto.conv_title")
        } else {
            meta.title.trim().to_owned()
        };
        let time_label = format_local_start_time(meta.started_at_ms);
        let duration_label = meta.duration_secs.map(|secs| {
            self.tf("auto.duration_secs", &[("secs", &secs.to_string())])
        });
        let toggle_verb = self.t(if expanded {
            "auto.result_collapse"
        } else {
            "auto.result_expand"
        });
        let toggle_a11y = format!("{title} ({status_label}, {toggle_verb})");

        let card_border = if is_failed {
            self.theme.danger().opacity(0.35)
        } else {
            self.theme.hairline()
        };
        let card_bg = if is_failed {
            self.theme.danger().opacity(0.06)
        } else {
            self.theme.card()
        };
        let icon_color = if is_failed {
            self.theme.danger()
        } else {
            self.theme.muted()
        };

        let automation_id = meta.automation_id.clone();
        let run_id = meta.run_id.clone();
        let retry_label = self.t("auto.result_retry");

        let toggle_trigger = theme::interactive(
            ("chat-auto-toggle", row_id),
            SharedString::from(toggle_a11y),
            &self.theme,
        )
        .debug_selector(|| "chat-auto-toggle".to_owned())
        .flex_1()
        .min_w_0()
        .min_h(self.theme.control_height(theme::ControlSize::Small))
        .px(self.theme.space(8.))
        .py(self.theme.space(6.))
        .rounded(self.theme.radius_control())
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.hover_bg()))
        .child(
            theme::icons::clock()
                .size(px(14.))
                .flex_none()
                .text_color(icon_color),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(self.theme.ink())
                .child(title),
        )
        .child(
            div()
                .flex_none()
                .px(px(6.))
                .py(px(2.))
                .rounded(self.theme.radius_pill())
                .bg(badge_bg)
                .text_size(self.theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(badge_fg)
                .child(status_label),
        )
        .when_some(time_label, |row, time| {
            row.child(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(time),
            )
        })
        .when_some(duration_label, |row, duration| {
            row.child(
                div()
                    .flex_none()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(duration),
            )
        })
        .child(div().flex_none().text_color(self.theme.muted()).child(
            if expanded {
                theme::icons::chevron_down().size(px(12.))
            } else {
                theme::icons::chevron_right().size(px(12.))
            },
        ))
        .on_click(cx.listener(move |feed, _, _, cx| {
            feed.toggle_detail(row_id, cx);
        }));

        let header_row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(toggle_trigger)
            .when(is_failed, |row| {
                row.child(
                    div()
                        .flex_none()
                        .debug_selector(|| "chat-auto-retry".to_owned())
                        .child(
                            theme::Button::new(
                                ("chat-auto-retry", row_id),
                                retry_label,
                            )
                            .size(theme::ControlSize::Small)
                            .variant(theme::ControlVariant::Secondary)
                            .icon(theme::icons::refresh_cw().size(px(12.)))
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(RetryAutomation {
                                        automation_id: automation_id.clone(),
                                        run_id: run_id.clone(),
                                    });
                                },
                            )),
                        ),
                )
            });

        let mut card = div()
            .id(("chat-auto-card", row_id))
            .debug_selector(|| {
                if is_failed {
                    "chat-auto-card-failed".to_owned()
                } else {
                    "chat-auto-card".to_owned()
                }
            })
            .w_full()
            .min_w_0()
            .px(self.theme.space(8.))
            .py(self.theme.space(6.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(card_border)
            .bg(card_bg)
            .flex()
            .flex_col()
            .gap(self.theme.space(6.))
            .child(header_row)
            .when(
                meta.outcome == AutomationRunOutcome::ScheduleExpired,
                |card| {
                    card.child(
                        div()
                            .whitespace_normal()
                            .text_sm()
                            .text_color(self.theme.status_attention())
                            .child(self.t("auto.schedule_expired")),
                    )
                },
            );

        if expanded {
            let display_body = resolve_card_body(text, meta, &|k| self.t(k));
            let is_copied = self.copied_row.is_some_and(|(id, _)| id == row_id);
            let copy_payload = if display_body.trim().is_empty() {
                self.t("auto.result_unchanged")
            } else {
                display_body.clone()
            };
            let copy_label = self.t(if is_copied {
                "chat.copied"
            } else {
                "chat.copy_reply"
            });
            let copy_icon = if is_copied {
                theme::icons::check().size(px(12.))
            } else {
                theme::icons::copy().size(px(12.))
            };
            let prompt_display = truncate_prompt_display(&meta.prompt);
            let has_prompt = !prompt_display.is_empty();

            let body_view = if display_body.trim().is_empty() {
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .text_color(self.theme.muted())
                    .child(crate::selectable::text(
                        ("chat-auto-unchanged", row_id),
                        self.t("auto.result_unchanged"),
                    ))
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .min_w_0()
                    .text_sm()
                    .whitespace_normal()
                    .child(markdown::render(
                        &display_body,
                        self.theme,
                        &self.i18n,
                    ))
                    .into_any_element()
            };

            let expanded_panel = div()
                .debug_selector(|| "chat-auto-expanded".to_owned())
                .w_full()
                .min_w_0()
                .px(self.theme.space(8.))
                .pb(self.theme.space(6.))
                .flex()
                .flex_col()
                .gap(self.theme.space(10.))
                .child(theme::h_divider())
                .child(body_view)
                .child(
                    div().w_full().flex().items_center().justify_end().child(
                        div()
                            .flex_none()
                            .debug_selector(|| "chat-auto-copy".to_owned())
                            .child(
                                theme::Button::new(
                                    ("chat-auto-copy", row_id),
                                    copy_label,
                                )
                                .size(theme::ControlSize::Small)
                                .variant(theme::ControlVariant::Ghost)
                                .icon(copy_icon)
                                .on_click(
                                    cx.listener(move |feed, _, _, cx| {
                                        feed.copy_row(
                                            row_id,
                                            copy_payload.clone(),
                                            cx,
                                        );
                                    }),
                                ),
                            ),
                    ),
                )
                .when(has_prompt, |col| {
                    col.child(
                        div()
                            .debug_selector(|| "chat-auto-prompt".to_owned())
                            .w_full()
                            .min_w_0()
                            .px(self.theme.space(10.))
                            .py(self.theme.space(8.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.output_soft())
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(self.theme.caption_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.muted())
                                    .child(self.t("auto.result_prompt_label")),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_size(self.theme.caption_size())
                                    .text_color(self.theme.muted())
                                    .whitespace_normal()
                                    .child(crate::selectable::text(
                                        ("chat-auto-prompt", row_id),
                                        prompt_display,
                                    )),
                            ),
                    )
                });

            card = card.child(self.reveal_collapsible(
                ("chat-auto-reveal", row_id),
                row_id,
                expanded_panel,
                cx,
            ));
        }

        div()
            .w_full()
            .min_w_0()
            .py(self.theme.space(4.))
            .child(card)
            .into_any_element()
    }
}
