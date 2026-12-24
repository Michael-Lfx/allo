//! Individual queued-receipt and child-work row rendering for background
//! popovers and inspector lists.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use flowy_agent::{
    AcceptedMessage, AttentionItem, ChildWorkState, ChildWorkSummary,
    ReceiptState, StopTarget,
};
use flowy_i18n::I18n;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, App, FontWeight, SharedString, Window, div, prelude::*, px,
};

use super::snapshot::{attention_for_work_card, clean_public_task_title};
use super::{is_work_row_cancellable, work_row_badge_key};

/// Action emitted when the user interacts with a background work row, queued
/// receipt row, or composer Stop chooser.
#[derive(Clone, Debug)]
pub enum RouterWorkAction {
    OpenReceiptInspector(Box<AcceptedMessage>),
    CancelReceipt {
        receipt_id: String,
    },
    OpenAttentionTarget(crate::AttentionNavTarget),
    OpenChildWorkInParent {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    BeginWorkRevision {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    DismissAttention {
        root_session_id: String,
        event_key: String,
    },
    StopSessionTurn {
        session_id: String,
    },
    CancelChildWork {
        root_session_id: String,
        work_id: String,
    },
    RetryDeadReceipt {
        receipt_id: String,
    },
    StopAllConversationTasks,
    StopSingleTarget(StopTarget),
}

/// Callback invoked for actions emitted by background-task popovers and work rows.
pub type RouterWorkActionHandler =
    Arc<dyn Fn(RouterWorkAction, &mut Window, &mut App) + 'static>;

/// Shared read-only rendering context for queued-receipt and child-work rows.
pub struct WorkRowContext<'a> {
    pub all_attentions_map: &'a HashMap<String, Vec<AttentionItem>>,
    pub i18n: &'a I18n,
    pub theme: theme::ResolvedTheme,
    pub on_action: &'a RouterWorkActionHandler,
    /// Root sessions whose effective mode is full access.
    pub full_access_roots: &'a HashSet<String>,
    pub full_access_label: &'a str,
}

pub(super) fn render_receipt_row(
    id: (&'static str, u64),
    receipt: &AcceptedMessage,
    state: ReceiptState,
    owner_raw: &str,
    a11y_action_label: Option<String>,
    ctx: &WorkRowContext<'_>,
) -> AnyElement {
    let theme = ctx.theme;
    let i18n = ctx.i18n;
    let cleaned = clean_public_task_title(
        i18n,
        &receipt.text,
        "chat.queued_message_fallback",
    );
    let heading: String = cleaned.chars().take(40).collect();
    let owner = crate::ports::redact_trace_text(owner_raw);
    let (state_fg, state_label, _) =
        flowy_board::receipt_state_visual(theme, i18n, state);
    let can_cancel = matches!(
        state,
        ReceiptState::Queued
            | ReceiptState::Running
            | ReceiptState::Retrying
            | ReceiptState::Quarantined
    );
    let action_text =
        if matches!(state, ReceiptState::Queued | ReceiptState::Retrying) {
            i18n.t("chat.bg_work_cancel_queue")
        } else {
            i18n.t("chat.bg_work_stop")
        };
    let action_a11y = a11y_action_label.unwrap_or_else(|| {
        i18n.tf(
            "a11y.task_action_titled",
            &[
                ("action", action_text.as_str()),
                ("title", heading.as_str()),
            ],
        )
    });
    let inspect_receipt = receipt.clone();
    let cancel_receipt_id = receipt.id.clone();
    let open_id = SharedString::from(format!("{}-open-{}", id.0, id.1));
    let stop_id = SharedString::from(format!("{}-cancel-{}", id.0, id.1));
    let full_access = receipt
        .session_hint
        .as_deref()
        .is_some_and(|session_id| ctx.full_access_roots.contains(session_id));
    let interactive_label = {
        let base = if owner.trim().is_empty() {
            heading.clone()
        } else {
            format!("{heading} \u{00b7} {owner}")
        };
        if full_access {
            format!("{base} \u{00b7} {}", ctx.full_access_label)
        } else {
            base
        }
    };
    let open_a11y = i18n.tf(
        "a11y.queue_attention_target_titled",
        &[("title", interactive_label.as_str())],
    );
    let on_open = Arc::clone(ctx.on_action);
    div()
        .id(id)
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(theme.space(4.))
        .child(
            theme::interactive(open_id, open_a11y, &theme)
                .flex_1()
                .min_w_0()
                .px(theme.space(8.))
                .py(theme.space(6.))
                .rounded(theme.radius_control())
                .bg(theme.soft().opacity(0.45))
                .cursor_pointer()
                .hover(move |style| style.bg(theme.hover_bg()))
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(theme.caption_size())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.ink())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(crate::selectable::label(
                                            heading,
                                        )),
                                )
                                .when(full_access, |title_row| {
                                    title_row.child(
                                        crate::permission_marker::full_access_chip(
                                            SharedString::from(format!(
                                                "{}-full-access-{}",
                                                id.0, id.1
                                            )),
                                            ctx.full_access_label.to_owned(),
                                            theme,
                                        ),
                                    )
                                }),
                        )
                        .when(!owner.trim().is_empty(), |col| {
                            col.child(
                                div()
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(owner)),
                            )
                        }),
                )
                .child(
                    theme::StatusPill::new(state_label)
                        .colors(theme.soft(), state_fg),
                )
                .on_click(move |_, window, cx| {
                    on_open(
                        RouterWorkAction::OpenReceiptInspector(Box::new(
                            inspect_receipt.clone(),
                        )),
                        window,
                        cx,
                    );
                }),
        )
        .when(can_cancel, |row| {
            let on_cancel = Arc::clone(ctx.on_action);
            row.child(
                theme::Button::new(stop_id, action_text)
                    .a11y_label(action_a11y)
                    .variant(theme::ControlVariant::Ghost)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        on_cancel(
                            RouterWorkAction::CancelReceipt {
                                receipt_id: cancel_receipt_id.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
            )
        })
        .into_any_element()
}

/// Renders one unified child-work or folded-session row with status pill and
/// contextual action buttons (`Inspect reason`, `Revise`, `Dismiss`, `Stop`,
/// `Retry`).
#[must_use]
pub fn render_child_work_row(
    id: (&'static str, u64),
    work: &ChildWorkSummary,
    parent_label: Option<&str>,
    a11y_action_label: Option<String>,
    ctx: &WorkRowContext<'_>,
) -> AnyElement {
    let theme = ctx.theme;
    let i18n = ctx.i18n;
    let is_waiting_card = work.state == ChildWorkState::AwaitingApproval;
    let card_open = work.pending_cards.first().map(|c| c.card_id().to_owned());
    let attn = attention_for_work_card(
        ctx.all_attentions_map,
        &work.root_session_id,
        &work.work_id,
        card_open.as_deref(),
    );
    let raw_title = attn
        .filter(|item| {
            is_waiting_card
                || item.kind == flowy_agent::AttentionKind::PendingCard
        })
        .map_or(work.title.as_str(), |item| item.title.as_str());
    let title =
        clean_public_task_title(i18n, raw_title, "chat.bg_task_running");
    let heartbeat_detail = super::work_row_progress_subtitle(work, i18n);
    let safe_parent = parent_label
        .map(|p| {
            crate::ports::redact_trace_text(
                flowy_agent::sanitize_user_facing_text(p).trim(),
            )
        })
        .filter(|p| !p.is_empty() && p != &title);
    let subtitle = match (safe_parent.as_deref(), heartbeat_detail) {
        (Some(parent), Some(hb)) if !parent.is_empty() => {
            Some(format!("{parent} \u{00b7} {hb}"))
        }
        (Some(parent), None) if !parent.is_empty() => Some(parent.to_owned()),
        (_, hb) => hb,
    };
    let badge_key = work_row_badge_key(work);
    let state_text = i18n.t(badge_key);
    let (dot_color, pill_tone) = if badge_key == "verify.card.passed" {
        (theme.status_verified(), theme::PillTone::Success)
    } else {
        match work.state {
            ChildWorkState::AwaitingApproval
            | ChildWorkState::NeedsVerification
            | ChildWorkState::Retrying => {
                (theme.status_attention(), theme::PillTone::Warning)
            }
            ChildWorkState::Stopped
            | ChildWorkState::Queued
            | ChildWorkState::Stopping => {
                (theme.muted(), theme::PillTone::Neutral)
            }
            ChildWorkState::Failed | ChildWorkState::Partial => {
                (theme.danger(), theme::PillTone::Danger)
            }
            ChildWorkState::Running
            | ChildWorkState::Verifying
            | ChildWorkState::Delivered
            | ChildWorkState::Completed
            | ChildWorkState::Idle => {
                (theme.status_active(), theme::PillTone::Active)
            }
        }
    };
    // A root's waiting card is resolved through its existing open action;
    // stopping a root turn only applies while that turn is actually running.
    let cancellable = is_work_row_cancellable(work);
    let action_text = if matches!(
        work.state,
        ChildWorkState::Queued | ChildWorkState::Retrying
    ) {
        i18n.t("chat.bg_work_cancel_queue")
    } else {
        i18n.t("chat.bg_work_stop")
    };
    let action_a11y = a11y_action_label.unwrap_or_else(|| {
        i18n.tf(
            "a11y.task_action_titled",
            &[("action", action_text.as_str()), ("title", title.as_str())],
        )
    });
    let root_open = work.root_session_id.clone();
    let wid_open = work.work_id.clone();
    let title_open = title.clone();
    let root_rev = work.root_session_id.clone();
    let wid_rev = work.work_id.clone();
    let title_rev = title.clone();
    let can_revise = match attn {
        Some(item) => item.capabilities.can_revise,
        None => {
            work.work_id != work.root_session_id
                && !matches!(
                    work.state,
                    ChildWorkState::Stopping
                        | ChildWorkState::NeedsVerification
                        | ChildWorkState::AwaitingApproval
                )
        }
    };
    let can_retry_receipt = attn
        .filter(|i| i.capabilities.can_retry_receipt)
        .and_then(|i| i.receipt_id.clone());
    let dismiss_target = attn
        .filter(|i| i.capabilities.can_dismiss)
        .map(|i| (i.root_session_id.clone(), i.event_key.clone()));
    let attention_target = attn.map(crate::AttentionNavTarget::from_item);
    let show_reason = matches!(
        work.state,
        ChildWorkState::NeedsVerification
            | ChildWorkState::Failed
            | ChildWorkState::Partial
    );
    let root_reason = work.root_session_id.clone();
    let wid_reason = work.work_id.clone();
    let title_reason = title.clone();
    let reason_text = i18n.t("chat.attention_inspect_reason");
    let reason_a11y =
        i18n.tf("a11y.attention_reason_titled", &[("title", title.as_str())]);
    let reason_btn_id = SharedString::from(format!("{}-reason-{}", id.0, id.1));
    let retry_text = i18n.t("board.retry_dead_receipt");
    let retry_btn_id = SharedString::from(format!("{}-retry-{}", id.0, id.1));
    let dismiss_text = i18n.t("chat.attention_dismiss");
    let dismiss_a11y = i18n.tf(
        "a11y.attention_dismiss_titled",
        &[("title", title.as_str())],
    );
    let dismiss_btn_id =
        SharedString::from(format!("{}-dismiss-{}", id.0, id.1));
    let revise_text = i18n.t("chat.bg_work_revise");
    let revise_a11y = i18n.tf(
        "a11y.task_action_titled",
        &[("action", revise_text.as_str()), ("title", title.as_str())],
    );
    let revise_btn_id = SharedString::from(format!("{}-revise-{}", id.0, id.1));
    let root_stop = work.root_session_id.clone();
    let wid_stop = work.work_id.clone();
    let stop_btn_id = SharedString::from(format!("{}-stop-{}", id.0, id.1));

    let full_access = ctx.full_access_roots.contains(&work.root_session_id);
    let open_a11y = {
        let titled = i18n.tf(
            "a11y.queue_attention_target_titled",
            &[("title", title.as_str())],
        );
        if full_access {
            format!("{titled} \u{00b7} {}", ctx.full_access_label)
        } else {
            titled
        }
    };
    let on_open = Arc::clone(ctx.on_action);
    div()
        .id((id.0, id.1))
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(theme.space(4.))
        .child(
            theme::interactive(
                SharedString::from(format!("{}-open-{}", id.0, id.1)),
                open_a11y,
                &theme,
            )
            .flex_1()
            .min_w_0()
            .px(theme.space(8.))
            .py(theme.space(6.))
            .rounded(theme.radius_control())
            .flex()
            .items_center()
            .gap(theme.space(8.))
            .cursor_pointer()
            .hover(move |style| style.bg(theme.hover_bg()))
            .child(div().size(px(6.)).flex_none().rounded_full().bg(dot_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(theme.caption_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(title)),
                            )
                            .when(full_access, |title_row| {
                                title_row.child(
                                    crate::permission_marker::full_access_chip(
                                        SharedString::from(format!(
                                            "{}-full-access-{}",
                                            id.0, id.1
                                        )),
                                        ctx.full_access_label.to_owned(),
                                        theme,
                                    ),
                                )
                            }),
                    )
                    .when_some(subtitle, |col, text| {
                        col.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(text)),
                        )
                    }),
            )
            .child(theme::StatusPill::new(state_text).tone(pill_tone))
            .on_click(move |_, window, cx| {
                if is_waiting_card {
                    on_open(
                        RouterWorkAction::OpenAttentionTarget(
                            crate::AttentionNavTarget {
                                root_session_id: root_open.clone(),
                                owner_session_id: Some(wid_open.clone()),
                                card_id: card_open.clone(),
                                receipt_id: None,
                                event_key: None,
                                fallback_title: Some(title_open.clone()),
                            },
                        ),
                        window,
                        cx,
                    );
                } else {
                    on_open(
                        RouterWorkAction::OpenChildWorkInParent {
                            root_session_id: root_open.clone(),
                            work_id: wid_open.clone(),
                            title: title_open.clone(),
                        },
                        window,
                        cx,
                    );
                }
            }),
        )
        .when(show_reason, |row| {
            let on_reason = Arc::clone(ctx.on_action);
            row.child(
                theme::Button::new(reason_btn_id, reason_text)
                    .a11y_label(reason_a11y)
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        if let Some(target) = &attention_target {
                            on_reason(
                                RouterWorkAction::OpenAttentionTarget(
                                    target.clone(),
                                ),
                                window,
                                cx,
                            );
                        } else {
                            on_reason(
                                RouterWorkAction::OpenChildWorkInParent {
                                    root_session_id: root_reason.clone(),
                                    work_id: wid_reason.clone(),
                                    title: title_reason.clone(),
                                },
                                window,
                                cx,
                            );
                        }
                    }),
            )
        })
        .when(can_revise, |row| {
            let on_revise = Arc::clone(ctx.on_action);
            row.child(
                theme::Button::new(revise_btn_id, revise_text)
                    .a11y_label(revise_a11y)
                    .variant(theme::ControlVariant::Ghost)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        on_revise(
                            RouterWorkAction::BeginWorkRevision {
                                root_session_id: root_rev.clone(),
                                work_id: wid_rev.clone(),
                                title: title_rev.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
            )
        })
        .when_some(dismiss_target, |row, (sid, key)| {
            let on_dismiss = Arc::clone(ctx.on_action);
            row.child(
                theme::Button::new(dismiss_btn_id, dismiss_text)
                    .a11y_label(dismiss_a11y)
                    .variant(theme::ControlVariant::Ghost)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        on_dismiss(
                            RouterWorkAction::DismissAttention {
                                root_session_id: sid.clone(),
                                event_key: key.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
            )
        })
        .when(cancellable, |row| {
            let stop_selector = stop_btn_id.to_string();
            let on_stop = Arc::clone(ctx.on_action);
            row.child(
                div()
                    .flex_none()
                    .debug_selector(move || stop_selector)
                    .child(
                        theme::Button::new(stop_btn_id, action_text)
                            .a11y_label(action_a11y)
                            .variant(theme::ControlVariant::Ghost)
                            .size(theme::ControlSize::Small)
                            .on_click(move |_, window, cx| {
                                if root_stop == wid_stop {
                                    on_stop(
                                        RouterWorkAction::StopSessionTurn {
                                            session_id: wid_stop.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                } else {
                                    on_stop(
                                        RouterWorkAction::CancelChildWork {
                                            root_session_id: root_stop.clone(),
                                            work_id: wid_stop.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            }),
                    ),
            )
        })
        .when_some(can_retry_receipt, |row, rid| {
            let on_retry = Arc::clone(ctx.on_action);
            row.child(
                theme::Button::new(retry_btn_id, retry_text)
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Small)
                    .on_click(move |_, window, cx| {
                        on_retry(
                            RouterWorkAction::RetryDeadReceipt {
                                receipt_id: rid.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
            )
        })
        .into_any_element()
}
