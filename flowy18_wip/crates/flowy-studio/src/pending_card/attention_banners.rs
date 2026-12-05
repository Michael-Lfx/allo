//! Stale attention target banner and cardless attention stack above the composer.

use flowy_agent::{AttentionItem, AttentionKind, AttentionSeverity};
use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::stable_card_hash;
use crate::panel::StudioPanel;

impl StudioPanel {
    pub(super) fn render_stale_attention_banner(
        &self,
        stale: &crate::work_actions::StaleAttentionNotice,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let heading = self.t(stale.detail_key);
        let detail = self.t("notice.target_card_resolved_hint");
        let title = crate::ports::redact_trace_text(stale.title.trim());
        let owner_sid = stale.owner_session_id.clone();
        let owner_title = title.clone();
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("chat-stale-target-banner")
                    .debug_selector(|| "chat-stale-target-banner".to_owned())
                    .role(gpui::Role::Alert)
                    .aria_label(heading.clone())
                    .flex_1()
                    .min_w_0()
                    .max_w(px(crate::STAGE_MAX_W))
                    .mx(self.theme.space(32.))
                    .px(self.theme.space(12.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.soft().opacity(0.65))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(self.theme.space(6.))
                                    .min_w_0()
                                    .child(
                                        theme::icons::circle_alert()
                                            .size(px(14.))
                                            .flex_none()
                                            .text_color(self.theme.muted()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(self.theme.ink())
                                            .whitespace_normal()
                                            .child(if title.is_empty() {
                                                heading
                                            } else {
                                                format!("{heading} · {title}")
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .when_some(owner_sid, |row, sid| {
                                        row.child(
                                            theme::Button::new(
                                                "stale-target-inspect",
                                                self.t(
                                                    "chat.attention_inspect_reason",
                                                ),
                                            )
                                            .variant(
                                                theme::ControlVariant::Secondary,
                                            )
                                            .size(theme::ControlSize::Small)
                                            .render(
                                                &self.theme,
                                                cx.listener(
                                                    move |panel, _, _, cx| {
                                                        panel.open_work_inspector(
                                                            crate::drawer::InspectedWork::Session {
                                                                id: sid.clone(),
                                                                title: owner_title.clone(),
                                                            },
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            ),
                                        )
                                    })
                                    .child(
                                        theme::IconButton::new(
                                            "stale-target-close",
                                            self.t("a11y.stale_notice_close"),
                                            theme::icons::x(),
                                        )
                                        .size(theme::ControlSize::Small)
                                        .render(
                                            &self.theme,
                                            cx.listener(|panel, _, _, cx| {
                                                panel.clear_stale_attention_notice(
                                                    cx,
                                                );
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(detail)),
                    ),
            )
            .into_any_element()
    }

    fn resolve_attention_copy(&self, raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        if trimmed.starts_with("notice.")
            || trimmed.starts_with("chat.")
            || trimmed.starts_with("verify.")
        {
            self.t(trimmed)
        } else if let Some(rest) = trimmed.strip_prefix("verify.card.failed: ")
        {
            format!(
                "{}: {}",
                self.t("verify.card.failed"),
                crate::ports::redact_trace_text(rest)
            )
        } else {
            crate::ports::redact_trace_text(trimmed)
        }
    }

    const fn attention_badge_spec(kind: AttentionKind) -> &'static str {
        match kind {
            AttentionKind::PendingCard => "board.state_needs_approval",
            AttentionKind::NeedsVerification => {
                "chat.status_needs_verification"
            }
            AttentionKind::DeliveryFailed => "chat.status_delivery_failed",
            AttentionKind::Partial => "chat.status_partial",
            AttentionKind::LegacyCardlessWaiting => {
                "notice.legacy_waiting_no_card"
            }
            AttentionKind::Failed | AttentionKind::VerificationFailed => {
                "chat.status_error"
            }
        }
    }

    pub(super) fn render_cardless_attentions_banner(
        &self,
        items: &[&AttentionItem],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut stack = div()
            .id("chat-cardless-attention-stack")
            .debug_selector(|| "chat-cardless-attention-stack".to_owned())
            .flex_1()
            .min_w_0()
            .max_w(px(crate::STAGE_MAX_W))
            .mx(self.theme.space(32.))
            .flex()
            .flex_col()
            .gap(px(6.));
        for item in items {
            let hash =
                stable_card_hash(&[&item.owner_session_id, &item.event_key]);
            let is_err = item.severity == AttentionSeverity::Error;
            let badge_text = self.t(Self::attention_badge_spec(item.kind));
            let (fg, bg, border) = if is_err {
                (
                    self.theme.danger(),
                    self.theme.danger_bg(),
                    self.theme.danger().opacity(0.45),
                )
            } else {
                (
                    self.theme.status_attention(),
                    self.theme.status_attention_bg(),
                    self.theme.status_attention().opacity(0.45),
                )
            };
            let title = crate::ports::redact_trace_text(item.title.trim());
            let heading = if title.is_empty() {
                badge_text.clone()
            } else {
                format!("{badge_text} · {title}")
            };
            let expanded = self.expanded_reason_keys.contains(&item.event_key);
            let reason_key = item.event_key.clone();
            let dismiss_sid = item.root_session_id.clone();
            let dismiss_key = item.event_key.clone();
            let dismiss_busy =
                self.dismissing_attentions.contains(&item.event_key);
            let inspect_sid = item.owner_session_id.clone();
            let inspect_title = title.clone();
            let retry_receipt_id = item.receipt_id.clone();
            let retry_deliv_sid = item.owner_session_id.clone();
            let retry_submission_id = item.submission_id.clone();
            let revise_root = item.root_session_id.clone();
            let revise_wid = item.owner_session_id.clone();
            let revise_title = title.clone();
            let reason_a11y = self.tf(
                "a11y.attention_reason_titled",
                &[("title", heading.as_str())],
            );
            let dismiss_a11y = self.tf(
                "a11y.attention_dismiss_titled",
                &[("title", heading.as_str())],
            );

            let reason_body = self.resolve_attention_copy(&item.reason);
            let policy_hint = match item.kind {
                AttentionKind::NeedsVerification => {
                    Some(self.t("chat.attention_blocked_hint"))
                }
                AttentionKind::LegacyCardlessWaiting => {
                    Some(self.t("notice.legacy_waiting_detail"))
                }
                _ if item.capabilities.retry_blocked_reason
                    == Some("notice.retry_deterministic_blocked") =>
                {
                    Some(self.t("chat.attention_deterministic_hint"))
                }
                _ => None,
            };

            let mut card = div()
                .id(("chat-cardless-attn", hash))
                .debug_selector(|| "chat-cardless-attention-card".to_owned())
                .role(gpui::Role::Alert)
                .aria_label(heading)
                .w_full()
                .px(self.theme.space(12.))
                .py(self.theme.space(8.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(border)
                .bg(self.theme.card())
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(self.theme.space(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(self.theme.space(6.))
                                .min_w_0()
                                .child(
                                    div()
                                        .size(px(7.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(fg),
                                )
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(self.theme.radius_pill())
                                        .bg(bg)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(fg)
                                        .child(crate::selectable::label(
                                            badge_text,
                                        )),
                                )
                                .when(!title.is_empty(), |row| {
                                    row.child(
                                        div()
                                            .min_w_0()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(self.theme.ink())
                                            .whitespace_normal()
                                            .child(crate::selectable::label(
                                                title.clone(),
                                            )),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    theme::Button::new(
                                        ("cardless-attn-reason", hash),
                                        self.t("chat.attention_inspect_reason"),
                                    )
                                    .a11y_label(reason_a11y)
                                    .variant(theme::ControlVariant::Secondary)
                                    .size(theme::ControlSize::Small)
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.toggle_attention_reason(
                                                reason_key.clone(),
                                                cx,
                                            );
                                        }),
                                    ),
                                )
                                .when(item.capabilities.can_dismiss, |row| {
                                    row.child(
                                        theme::Button::new(
                                            ("cardless-attn-dismiss", hash),
                                            self.t("chat.attention_dismiss"),
                                        )
                                        .a11y_label(dismiss_a11y)
                                        .variant(theme::ControlVariant::Ghost)
                                        .size(theme::ControlSize::Small)
                                        .disabled(dismiss_busy)
                                        .render(
                                            &self.theme,
                                            cx.listener(
                                                move |panel, _, _, cx| {
                                                    panel.dismiss_attention(
                                                        dismiss_sid.clone(),
                                                        dismiss_key.clone(),
                                                        cx,
                                                    );
                                                },
                                            ),
                                        ),
                                    )
                                }),
                        ),
                );
            if expanded {
                let mut detail = div()
                    .w_full()
                    .p(self.theme.space(10.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.soft().opacity(0.5))
                    .flex()
                    .flex_col()
                    .gap(px(4.));
                if !reason_body.is_empty() {
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::label(reason_body)),
                    );
                }
                if let Some(hint) = policy_hint {
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(fg)
                            .whitespace_normal()
                            .child(crate::selectable::label(hint)),
                    );
                }
                if !item.known_results.is_empty() {
                    let known = item
                        .known_results
                        .iter()
                        .map(|s| crate::ports::redact_trace_text(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(format!(
                                "{}: {known}",
                                self.t("chat.attention_known_results")
                            ))),
                    );
                }
                if !item.missing_items.is_empty() {
                    let missing = item
                        .missing_items
                        .iter()
                        .map(|s| crate::ports::redact_trace_text(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    detail = detail.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(format!(
                                "{}: {missing}",
                                self.t("chat.attention_missing_items")
                            ))),
                    );
                }
                // Alternative actions precede the single Primary action in reading order.
                let mut actions_row = div()
                    .w_full()
                    .pt(px(2.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.));
                let mut has_action = false;
                if item.owner_role == flowy_agent::SessionRole::Worker {
                    has_action = true;
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-open-inspector", hash),
                            self.t("drawer.reason_title"),
                        )
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.open_work_inspector(
                                    crate::drawer::InspectedWork::Session {
                                        id: inspect_sid.clone(),
                                        title: inspect_title.clone(),
                                    },
                                    cx,
                                );
                            }),
                        ),
                    );
                }
                if item.capabilities.can_revise {
                    has_action = true;
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-revise", hash),
                            self.t("chat.bg_work_revise"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.begin_work_revision(
                                    &revise_root,
                                    &revise_wid,
                                    revise_title.clone(),
                                    cx,
                                );
                            }),
                        ),
                    );
                }
                if item.capabilities.can_retry_receipt
                    && let Some(rid) = retry_receipt_id.clone()
                {
                    has_action = true;
                    let variant = if item.capabilities.can_retry_delivery {
                        theme::ControlVariant::Secondary
                    } else {
                        theme::ControlVariant::Primary
                    };
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-retry-rcpt", hash),
                            self.t("board.retry_dead_receipt"),
                        )
                        .variant(variant)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.retry_dead_receipt(&rid, cx);
                            }),
                        ),
                    );
                }
                if item.capabilities.can_retry_delivery {
                    has_action = true;
                    let receipt = retry_receipt_id;
                    actions_row = actions_row.child(
                        theme::Button::new(
                            ("cardless-retry-deliv", hash),
                            self.t("chat.attention_retry_delivery"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                if let Some(receipt) = receipt.as_deref() {
                                    panel.retry_dead_receipt(receipt, cx);
                                } else {
                                    panel.retry_delivery_for_session(
                                        &retry_deliv_sid,
                                        retry_submission_id.clone(),
                                        cx,
                                    );
                                }
                            }),
                        ),
                    );
                }
                if !has_action {
                    actions_row = actions_row.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(
                                self.t("chat.attention_none_action"),
                            )),
                    );
                }
                detail = detail.child(actions_row);
                card = card.child(detail);
            }
            stack = stack.child(card);
        }
        div()
            .w_full()
            .flex()
            .justify_center()
            .child(stack)
            .into_any_element()
    }
}
