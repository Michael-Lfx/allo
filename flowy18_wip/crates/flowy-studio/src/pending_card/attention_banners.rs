//! Stale attention target banner and cardless attention stack above the composer.

use std::sync::Arc;

use flowy_agent::{AttentionItem, AttentionKind, AttentionSeverity};
use flowy_i18n::I18n;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, FontWeight, div, prelude::*, px};

use super::{
    PendingCardAction, PendingCardActionHandler, PendingCardsSlotProps,
    stable_card_hash,
};

pub(super) fn render_stale_attention_banner(
    stale: &crate::StaleAttentionNotice,
    i18n: &I18n,
    theme: theme::ResolvedTheme,
    on_action: &PendingCardActionHandler,
) -> AnyElement {
    let heading = i18n.t(stale.detail_key);
    let detail = i18n.t("notice.target_card_resolved_hint");
    let title = crate::ports::redact_trace_text(stale.title.trim());
    let banner_title = if title.is_empty() {
        heading.clone()
    } else {
        format!("{heading} · {title}")
    };
    let on_close = Arc::clone(on_action);
    let actions = h_flex()
        .gap(px(4.))
        .when_some(stale.owner_session_id.clone(), |row, sid| {
            let owner_title = title;
            let on_inspect = Arc::clone(on_action);
            row.child(
                theme::Button::new(
                    "stale-target-inspect",
                    i18n.t("chat.attention_inspect_reason"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .on_click(move |_, window, cx| {
                    on_inspect(
                        PendingCardAction::OpenWorkInspector {
                            session_id: sid.clone(),
                            title: owner_title.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
        })
        .child(
            theme::IconButton::new(
                "stale-target-close",
                i18n.t("a11y.stale_notice_close"),
                theme::icons::x(),
            )
            .size(theme::ControlSize::Small)
            .on_click(move |_, window, cx| {
                on_close(
                    PendingCardAction::ClearStaleAttentionNotice,
                    window,
                    cx,
                );
            }),
        );
    div()
        .w_full()
        .flex()
        .justify_center()
        .child(
            theme::Notice::new("chat-stale-target-banner", detail)
                .title(banner_title)
                .role(gpui::Role::Alert)
                .aria_label(heading)
                .bordered()
                .debug_selector("chat-stale-target-banner")
                .icon(
                    theme::icons::circle_alert()
                        .size(px(14.))
                        .text_color(theme.muted()),
                )
                .trailing(actions)
                .flex_1()
                .min_w_0()
                .max_w(px(crate::STAGE_MAX_W))
                .mx(theme.space(32.))
                .bg(theme.soft().opacity(0.65))
                .text_size(theme.caption_size()),
        )
        .into_any_element()
}

fn resolve_attention_copy(i18n: &I18n, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix("verify.card.failed: ") {
        format!(
            "{}: {}",
            i18n.t("verify.card.failed"),
            crate::ports::redact_trace_text(rest)
        )
    } else if trimmed.starts_with("notice.")
        || trimmed.starts_with("chat.")
        || trimmed.starts_with("verify.")
    {
        i18n.t(trimmed)
    } else {
        crate::ports::redact_trace_text(trimmed)
    }
}

const fn attention_badge_spec(kind: AttentionKind) -> &'static str {
    match kind {
        AttentionKind::PendingCard => "board.state_needs_approval",
        AttentionKind::NeedsVerification => "chat.status_needs_verification",
        AttentionKind::DeliveryFailed => "chat.status_delivery_failed",
        AttentionKind::Partial => "chat.status_partial",
        AttentionKind::LegacyCardlessWaiting => "notice.legacy_waiting_no_card",
        AttentionKind::Failed | AttentionKind::VerificationFailed => {
            "chat.status_error"
        }
    }
}

pub(super) fn render_cardless_attentions_banner(
    items: &[&AttentionItem],
    props: &PendingCardsSlotProps,
    theme: theme::ResolvedTheme,
    on_action: &PendingCardActionHandler,
) -> AnyElement {
    let i18n = &props.i18n;
    let mut stack = div()
        .id("chat-cardless-attention-stack")
        .debug_selector(|| "chat-cardless-attention-stack".to_owned())
        .flex_1()
        .min_w_0()
        .max_w(px(crate::STAGE_MAX_W))
        .mx(theme.space(32.))
        .flex()
        .flex_col()
        .gap(px(6.));
    for item in items {
        let hash = stable_card_hash(&[&item.owner_session_id, &item.event_key]);
        let is_err = item.severity == AttentionSeverity::Error;
        let badge_text = i18n.t(attention_badge_spec(item.kind));
        let (fg, bg, border) = if is_err {
            (
                theme.danger(),
                theme.danger_bg(),
                theme.danger().opacity(0.45),
            )
        } else {
            (
                theme.status_attention(),
                theme.status_attention_bg(),
                theme.status_attention().opacity(0.45),
            )
        };
        let title = crate::ports::redact_trace_text(item.title.trim());
        let heading = if title.is_empty() {
            badge_text.clone()
        } else {
            format!("{badge_text} · {title}")
        };
        let expanded = props.expanded_reason_keys.contains(&item.event_key);
        let reason_key = item.event_key.clone();
        let reason_a11y = i18n.tf(
            "a11y.attention_reason_titled",
            &[("title", heading.as_str())],
        );
        let dismiss_a11y = i18n.tf(
            "a11y.attention_dismiss_titled",
            &[("title", heading.as_str())],
        );
        let on_reason = Arc::clone(on_action);

        let mut card = div()
            .id(("chat-cardless-attn", hash))
            .debug_selector(|| "chat-cardless-attention-card".to_owned())
            .role(gpui::Role::Alert)
            .aria_label(heading)
            .w_full()
            .px(theme.space(12.))
            .py(theme.space(8.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(border)
            .bg(theme.card())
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
                    .gap(theme.space(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme.space(6.))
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
                                    .rounded(theme.radius_pill())
                                    .bg(bg)
                                    .text_size(theme.caption_size())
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
                                        .text_size(theme.caption_size())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.ink())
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
                                    i18n.t("chat.attention_inspect_reason"),
                                )
                                .a11y_label(reason_a11y)
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .on_click(move |_, window, cx| {
                                    on_reason(
                                        PendingCardAction::ToggleAttentionReason {
                                            event_key: reason_key.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .when(item.capabilities.can_dismiss, |row| {
                                let dismiss_sid = item.root_session_id.clone();
                                let dismiss_key = item.event_key.clone();
                                let dismiss_busy = props
                                    .dismissing_attentions
                                    .contains(&item.event_key);
                                let on_dismiss = Arc::clone(on_action);
                                row.child(
                                    theme::Button::new(
                                        ("cardless-attn-dismiss", hash),
                                        i18n.t("chat.attention_dismiss"),
                                    )
                                    .a11y_label(dismiss_a11y)
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .disabled(dismiss_busy)
                                    .on_click(move |_, window, cx| {
                                        on_dismiss(
                                            PendingCardAction::DismissAttention {
                                                root_session_id: dismiss_sid
                                                    .clone(),
                                                event_key: dismiss_key.clone(),
                                            },
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                            }),
                    ),
            );
        if expanded {
            let reason_body = resolve_attention_copy(i18n, &item.reason);
            let policy_hint = match item.kind {
                AttentionKind::NeedsVerification => {
                    Some(i18n.t("chat.attention_blocked_hint"))
                }
                AttentionKind::LegacyCardlessWaiting => {
                    Some(i18n.t("notice.legacy_waiting_detail"))
                }
                _ if item.capabilities.retry_blocked_reason
                    == Some("notice.retry_deterministic_blocked") =>
                {
                    Some(i18n.t("chat.attention_deterministic_hint"))
                }
                _ => None,
            };
            let mut detail = div()
                .w_full()
                .p(theme.space(10.))
                .rounded(theme.radius_control())
                .border_1()
                .border_color(theme.hairline())
                .bg(theme.soft().opacity(0.5))
                .flex()
                .flex_col()
                .gap(px(4.));
            if !reason_body.is_empty() {
                detail = detail.child(
                    div()
                        .text_size(theme.caption_size())
                        .text_color(theme.ink())
                        .whitespace_normal()
                        .child(crate::selectable::label(reason_body)),
                );
            }
            if let Some(hint) = policy_hint {
                detail = detail.child(
                    div()
                        .text_size(theme.caption_size())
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
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::label(format!(
                            "{}: {known}",
                            i18n.t("chat.attention_known_results")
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
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::label(format!(
                            "{}: {missing}",
                            i18n.t("chat.attention_missing_items")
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
                let inspect_sid = item.owner_session_id.clone();
                let inspect_title = title.clone();
                let on_inspect = Arc::clone(on_action);
                actions_row = actions_row.child(
                    theme::Button::new(
                        ("cardless-open-inspector", hash),
                        i18n.t("drawer.reason_title"),
                    )
                    .variant(theme::ControlVariant::Ghost)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        on_inspect(
                            PendingCardAction::OpenWorkInspector {
                                session_id: inspect_sid.clone(),
                                title: inspect_title.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                );
            }
            if item.capabilities.can_revise {
                has_action = true;
                let revise_root = item.root_session_id.clone();
                let revise_wid = item.owner_session_id.clone();
                let revise_title = title;
                let on_revise = Arc::clone(on_action);
                actions_row = actions_row.child(
                    theme::Button::new(
                        ("cardless-revise", hash),
                        i18n.t("chat.bg_work_revise"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        on_revise(
                            PendingCardAction::BeginWorkRevision {
                                root_session_id: revise_root.clone(),
                                work_id: revise_wid.clone(),
                                title: revise_title.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                );
            }
            if item.capabilities.can_retry_receipt
                && let Some(rid) = item.receipt_id.clone()
            {
                has_action = true;
                let variant = if item.capabilities.can_retry_delivery {
                    theme::ControlVariant::Secondary
                } else {
                    theme::ControlVariant::Primary
                };
                let on_retry_rcpt = Arc::clone(on_action);
                actions_row = actions_row.child(
                    theme::Button::new(
                        ("cardless-retry-rcpt", hash),
                        i18n.t("board.retry_dead_receipt"),
                    )
                    .variant(variant)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        on_retry_rcpt(
                            PendingCardAction::RetryDeadReceipt {
                                receipt_id: rid.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                );
            }
            if item.capabilities.can_retry_delivery {
                has_action = true;
                let receipt = item.receipt_id.clone();
                let retry_deliv_sid = item.owner_session_id.clone();
                let retry_submission_id = item.submission_id.clone();
                let on_retry_deliv = Arc::clone(on_action);
                actions_row = actions_row.child(
                    theme::Button::new(
                        ("cardless-retry-deliv", hash),
                        i18n.t("chat.attention_retry_delivery"),
                    )
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        if let Some(receipt_id) = receipt.as_deref() {
                            on_retry_deliv(
                                PendingCardAction::RetryDeadReceipt {
                                    receipt_id: receipt_id.to_owned(),
                                },
                                window,
                                cx,
                            );
                        } else {
                            on_retry_deliv(
                                PendingCardAction::RetryDelivery {
                                    session_id: retry_deliv_sid.clone(),
                                    submission_id: retry_submission_id.clone(),
                                },
                                window,
                                cx,
                            );
                        }
                    }),
                );
            }
            if !has_action {
                actions_row = actions_row.child(
                    div()
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::label(
                            i18n.t("chat.attention_none_action"),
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
