//! Attention detail cards and queued receipt inspection views for the single-slot
//! work inspector tab.

use flowy_agent::ReceiptState;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use crate::drawer::workbench::{DrawerEvent, WorkbenchDrawer};

impl WorkbenchDrawer {
    pub(super) fn inspector_attention_detail_card(
        &self,
        id: (&'static str, u64),
        item: &flowy_agent::AttentionItem,
        dismissed: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_err = item.severity == flowy_agent::AttentionSeverity::Error;
        let fg = if is_err {
            self.theme.danger()
        } else {
            self.theme.status_attention()
        };
        let reason_text = if item.reason.trim().starts_with("notice.")
            || item.reason.trim().starts_with("chat.")
            || item.reason.trim().starts_with("verify.")
        {
            self.t(item.reason.trim())
        } else {
            crate::ports::redact_trace_text(item.reason.trim())
        };
        let hint_text = match item.kind {
            flowy_agent::AttentionKind::NeedsVerification => {
                Some(self.t("chat.attention_blocked_hint"))
            }
            flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                Some(self.t("notice.legacy_waiting_detail"))
            }
            _ if item.capabilities.retry_blocked_reason
                == Some("notice.retry_deterministic_blocked") =>
            {
                Some(self.t("chat.attention_deterministic_hint"))
            }
            _ => None,
        };
        let dismiss_sid = item.root_session_id.clone();
        let dismiss_key = item.event_key.clone();
        let dismiss_busy =
            self.host.dismissing_attentions.contains(&item.event_key);
        let retry_rid = item.receipt_id.clone();
        let retry_deliv_receipt = retry_rid.clone();
        let retry_deliv_sid = item.owner_session_id.clone();
        let retry_submission_id = item.submission_id.clone();
        let revise_root = item.root_session_id.clone();
        let revise_wid = item.owner_session_id.clone();
        let revise_title = crate::ports::redact_trace_text(item.title.trim());

        div()
            .id(id)
            .debug_selector(|| "work-inspector-reason-card".to_owned())
            .w_full()
            .p(self.theme.space(12.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(fg.opacity(0.45))
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(crate::selectable::text(
                        ("wi-reason-title", id.1),
                        self.t("drawer.reason_title"),
                    )),
            )
            .when(!reason_text.is_empty(), |card| {
                card.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(crate::selectable::text(
                            ("wi-reason-body", id.1),
                            reason_text,
                        )),
                )
            })
            .when_some(hint_text, |card, hint| {
                card.child(
                    div().text_xs().text_color(fg).whitespace_normal().child(
                        crate::selectable::text(("wi-reason-hint", id.1), hint),
                    ),
                )
            })
            .when(!item.known_results.is_empty(), |card| {
                let text = item
                    .known_results
                    .iter()
                    .map(|s| crate::ports::redact_trace_text(s))
                    .collect::<Vec<_>>()
                    .join(", ");
                card.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::text(
                            ("wi-reason-known", id.1),
                            format!(
                                "{}: {text}",
                                self.t("chat.attention_known_results")
                            ),
                        )),
                )
            })
            .when(!item.missing_items.is_empty(), |card| {
                let text = item
                    .missing_items
                    .iter()
                    .map(|s| crate::ports::redact_trace_text(s))
                    .collect::<Vec<_>>()
                    .join(", ");
                card.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::text(
                            ("wi-reason-missing", id.1),
                            format!(
                                "{}: {text}",
                                self.t("chat.attention_missing_items")
                            ),
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .when(!dismissed && item.capabilities.can_dismiss, |row| {
                        row.child(
                            theme::Button::new(
                                ("wi-dismiss", id.1),
                                self.t("chat.attention_dismiss"),
                            )
                            .variant(theme::ControlVariant::Ghost)
                            .size(theme::ControlSize::Small)
                            .disabled(dismiss_busy)
                            .on_click(cx.listener(
                                move |_drawer, _, _, cx| {
                                    cx.emit(DrawerEvent::DismissAttention {
                                        root_session_id: dismiss_sid.clone(),
                                        event_key: dismiss_key.clone(),
                                    });
                                },
                            )),
                        )
                    })
                    .when(item.capabilities.can_revise, |row| {
                        row.child(
                            theme::Button::new(
                                ("wi-revise", id.1),
                                self.t("chat.bg_work_revise"),
                            )
                            .variant(theme::ControlVariant::Secondary)
                            .size(theme::ControlSize::Small)
                            .on_click(cx.listener(
                                move |_drawer, _, _, cx| {
                                    cx.emit(DrawerEvent::BeginWorkRevision {
                                        root_session_id: revise_root.clone(),
                                        work_id: revise_wid.clone(),
                                        title: revise_title.clone(),
                                    });
                                },
                            )),
                        )
                    })
                    .when(item.capabilities.can_retry_delivery, |row| {
                        row.child(
                            theme::Button::new(
                                ("wi-retry-deliv", id.1),
                                self.t("chat.attention_retry_delivery"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .on_click(cx.listener(
                                move |_drawer, _, _, cx| {
                                    if let Some(receipt) =
                                        retry_deliv_receipt.as_deref()
                                    {
                                        cx.emit(
                                            DrawerEvent::RetryDeadReceipt {
                                                receipt_id: receipt.to_owned(),
                                            },
                                        );
                                    } else {
                                        cx.emit(DrawerEvent::RetryDelivery {
                                            session_id: retry_deliv_sid.clone(),
                                            submission_id: retry_submission_id
                                                .clone(),
                                        });
                                    }
                                },
                            )),
                        )
                    })
                    .when_some(
                        retry_rid
                            .filter(|_| item.capabilities.can_retry_receipt),
                        |row, rid| {
                            let variant =
                                if item.capabilities.can_retry_delivery {
                                    theme::ControlVariant::Secondary
                                } else {
                                    theme::ControlVariant::Primary
                                };
                            row.child(
                                theme::Button::new(
                                    ("wi-retry-rcpt", id.1),
                                    self.t("board.retry_dead_receipt"),
                                )
                                .variant(variant)
                                .size(theme::ControlSize::Small)
                                .on_click(
                                    cx.listener(move |_drawer, _, _, cx| {
                                        cx.emit(
                                            DrawerEvent::RetryDeadReceipt {
                                                receipt_id: rid.clone(),
                                            },
                                        );
                                    }),
                                ),
                            )
                        },
                    ),
            )
            .into_any_element()
    }

    pub(super) fn inspect_receipt_view(
        &self,
        receipt: &flowy_agent::AcceptedMessage,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let owner = self.receipt_owner(receipt);
        let hint = receipt
            .target_session_id
            .clone()
            .or_else(|| receipt.session_hint.clone());
        let state = self
            .host
            .visible_receipts
            .iter()
            .find(|(item, _)| item.id == receipt.id)
            .map_or(ReceiptState::Queued, |(_, state)| *state);
        let (state_fg, state_label, _) =
            flowy_board::receipt_state_visual(self.theme, &self.i18n, state);
        let work_progress = self
            .host
            .board_work_progress
            .by_receipt
            .get(&receipt.id)
            .cloned()
            .or_else(|| {
                self.agent
                    .work_status(&receipt.id)
                    .or_else(|| {
                        hint.as_deref()
                            .and_then(|sid| self.agent.session_work_status(sid))
                    })
                    .as_ref()
                    .and_then(crate::ports::WorkContractProgress::from_status)
            });
        let cancel_id = receipt.id.clone();
        let retry_id = receipt.id.clone();
        let can_cancel = matches!(
            state,
            ReceiptState::Queued
                | ReceiptState::Running
                | ReceiptState::Retrying
                | ReceiptState::Quarantined
        );
        let is_dead = state == ReceiptState::Dead;
        let can_retry_dead = is_dead
            && !receipt.needs_verification
            && receipt.failure_class
                != Some(flowy_agent::FailureClass::Deterministic);
        let retrying =
            self.host.retrying_receipts.contains(receipt.id.as_str());
        let status_pill = if receipt.needs_verification {
            theme::StatusPill::new(self.t("chat.status_needs_verification"))
                .warning()
        } else {
            theme::StatusPill::new(state_label)
                .colors(self.theme.soft(), state_fg)
        };
        div()
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .child(
                div()
                    .w_full()
                    .p(self.theme.space(12.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(owner)),
                            )
                            .child(status_pill),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(self.theme.space(10.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.soft().opacity(0.45))
                            .text_xs()
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::label(
                                crate::ports::redact_trace_text(&receipt.text),
                            )),
                    )
                    .when_some(work_progress.as_ref(), |card, progress| {
                        card.child(flowy_board::contract_progress_checklist(
                            self.theme, &self.i18n, progress,
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(8.))
                            .when(can_cancel, |row| {
                                row.child(
                                    theme::Button::new(
                                        "receipt-inspector-cancel",
                                        self.t("board.cancel_receipt"),
                                    )
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .on_click(cx.listener(
                                        move |_drawer, _, _, cx| {
                                            cx.emit(
                                                DrawerEvent::RouterWorkAction(
                                                    crate::router_works::RouterWorkAction::CancelReceipt {
                                                        receipt_id: cancel_id
                                                            .clone(),
                                                    },
                                                ),
                                            );
                                        },
                                    )),
                                )
                            })
                            .when_some(hint, |row, session_id| {
                                row.child(
                                    theme::Button::new(
                                        "receipt-inspector-open",
                                        self.t("drawer.work_open_session"),
                                    )
                                    .variant(theme::ControlVariant::Secondary)
                                    .size(theme::ControlSize::Small)
                                    .trailing_icon(
                                        theme::icons::arrow_up_right()
                                            .size(px(12.)),
                                    )
                                    .on_click(cx.listener(
                                        move |drawer, _, _, cx| {
                                            cx.emit(DrawerEvent::OpenSession(
                                                session_id.clone(),
                                            ));
                                            drawer.close_drawer(cx);
                                        },
                                    )),
                                )
                            })
                            .when(can_retry_dead, |row| {
                                row.child(
                                    theme::Button::new(
                                        "receipt-inspector-retry",
                                        self.t("board.retry_dead_receipt"),
                                    )
                                    .variant(theme::ControlVariant::Primary)
                                    .size(theme::ControlSize::Small)
                                    .disabled(retrying)
                                    .on_click(cx.listener(
                                        move |_drawer, _, _, cx| {
                                            cx.emit(
                                                DrawerEvent::RetryDeadReceipt {
                                                    receipt_id: retry_id
                                                        .clone(),
                                                },
                                            );
                                        },
                                    )),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}
