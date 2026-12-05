//! Individual queued-receipt and child-work row rendering for background
//! popovers and inspector lists.

use flowy_agent::{
    AcceptedMessage, ChildWorkState, ChildWorkSummary, ReceiptState,
};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use super::{is_work_row_cancellable, work_row_badge_key};
use crate::panel::StudioPanel;

impl StudioPanel {
    pub(super) fn render_receipt_row(
        &self,
        id: (&'static str, u64),
        receipt: &AcceptedMessage,
        state: ReceiptState,
        a11y_action_label: Option<String>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let cleaned = self.clean_public_task_title(
            &receipt.text,
            "chat.queued_message_fallback",
        );
        let heading: String = cleaned.chars().take(40).collect();
        let owner =
            crate::ports::redact_trace_text(&self.receipt_owner(receipt));
        let (state_fg, state_label, _) = self.receipt_state_visual(state);
        let can_cancel = matches!(
            state,
            ReceiptState::Queued
                | ReceiptState::Running
                | ReceiptState::Retrying
                | ReceiptState::Quarantined
        );
        let action_text =
            if matches!(state, ReceiptState::Queued | ReceiptState::Retrying) {
                self.t("chat.bg_work_cancel_queue")
            } else {
                self.t("chat.bg_work_stop")
            };
        let action_a11y = a11y_action_label.unwrap_or_else(|| {
            self.tf(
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
        let interactive_label = if owner.trim().is_empty() {
            heading.clone()
        } else {
            format!("{heading} \u{00b7} {owner}")
        };
        let open_a11y = self.tf(
            "a11y.queue_attention_target_titled",
            &[("title", interactive_label.as_str())],
        );
        div()
            .id(id)
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(self.theme.space(4.))
            .child(
                theme::interactive(open_id, open_a11y, &self.theme)
                    .flex_1()
                    .min_w_0()
                    .px(self.theme.space(8.))
                    .py(self.theme.space(6.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.45))
                    .cursor_pointer()
                    .hover(|style| style.bg(self.theme.soft()))
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(heading)),
                            )
                            .when(!owner.trim().is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(self.theme.muted())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(crate::selectable::label(owner)),
                                )
                            }),
                    )
                    .child(theme::status_pill(
                        self.theme.soft(),
                        state_fg,
                        state_label,
                        None,
                    ))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.open_work_inspector(
                            crate::drawer::InspectedWork::Receipt(Box::new(
                                inspect_receipt.clone(),
                            )),
                            cx,
                        );
                    })),
            )
            .when(can_cancel, |row| {
                row.child(
                    theme::Button::new(stop_id, action_text)
                        .a11y_label(action_a11y)
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.cancel_receipt(&cancel_receipt_id, cx);
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    pub(crate) fn render_child_work_row(
        &self,
        id: (&'static str, u64),
        work: &ChildWorkSummary,
        parent_label: Option<&str>,
        a11y_action_label: Option<String>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_waiting_card = work.state == ChildWorkState::AwaitingApproval;
        let card_open =
            work.pending_cards.first().map(|c| c.card_id().to_owned());
        let attn = self.attention_for_work_card(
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
            self.clean_public_task_title(raw_title, "chat.bg_task_running");
        let heartbeat_detail = work.heartbeat.as_ref().and_then(|hb| {
            crate::pending_card::format_heartbeat_line_localized(hb, &|key| {
                self.t(key)
            })
        });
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
            (Some(parent), None) if !parent.is_empty() => {
                Some(parent.to_owned())
            }
            (_, hb) => hb,
        };
        let badge_key = work_row_badge_key(work);
        let state_text = self.t(badge_key);
        let (dot_color, pill_bg, pill_fg) = if badge_key == "verify.card.passed"
        {
            (
                self.theme.status_verified(),
                self.theme.status_verified_bg(),
                self.theme.status_verified(),
            )
        } else {
            match work.state {
                ChildWorkState::AwaitingApproval
                | ChildWorkState::NeedsVerification
                | ChildWorkState::Retrying => (
                    self.theme.status_attention(),
                    self.theme.status_attention_bg(),
                    self.theme.status_attention(),
                ),
                ChildWorkState::Stopped
                | ChildWorkState::Queued
                | ChildWorkState::Stopping => {
                    (self.theme.muted(), self.theme.soft(), self.theme.muted())
                }
                ChildWorkState::Failed | ChildWorkState::Partial => (
                    self.theme.danger(),
                    self.theme.danger_bg(),
                    self.theme.danger(),
                ),
                ChildWorkState::Running
                | ChildWorkState::Verifying
                | ChildWorkState::Delivered
                | ChildWorkState::Completed
                | ChildWorkState::Idle => (
                    self.theme.status_active(),
                    self.theme.status_active_bg(),
                    self.theme.status_active(),
                ),
            }
        };
        // A root's waiting card is resolved through its existing open action;
        // stopping a root turn only applies while that turn is actually running.
        let cancellable = is_work_row_cancellable(work);
        let action_text = if matches!(
            work.state,
            ChildWorkState::Queued | ChildWorkState::Retrying
        ) {
            self.t("chat.bg_work_cancel_queue")
        } else {
            self.t("chat.bg_work_stop")
        };
        let action_a11y = a11y_action_label.unwrap_or_else(|| {
            self.tf(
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
        let attention_target =
            attn.map(crate::work_actions::AttentionNavTarget::from_item);
        let show_reason = matches!(
            work.state,
            ChildWorkState::NeedsVerification
                | ChildWorkState::Failed
                | ChildWorkState::Partial
        );
        let root_reason = work.root_session_id.clone();
        let wid_reason = work.work_id.clone();
        let title_reason = title.clone();
        let reason_text = self.t("chat.attention_inspect_reason");
        let reason_a11y = self
            .tf("a11y.attention_reason_titled", &[("title", title.as_str())]);
        let reason_btn_id =
            SharedString::from(format!("{}-reason-{}", id.0, id.1));
        let retry_text = self.t("board.retry_dead_receipt");
        let retry_btn_id =
            SharedString::from(format!("{}-retry-{}", id.0, id.1));
        let dismiss_text = self.t("chat.attention_dismiss");
        let dismiss_a11y = self.tf(
            "a11y.attention_dismiss_titled",
            &[("title", title.as_str())],
        );
        let dismiss_btn_id =
            SharedString::from(format!("{}-dismiss-{}", id.0, id.1));
        let revise_text = self.t("chat.bg_work_revise");
        let revise_a11y = self.tf(
            "a11y.task_action_titled",
            &[("action", revise_text.as_str()), ("title", title.as_str())],
        );
        let revise_btn_id =
            SharedString::from(format!("{}-revise-{}", id.0, id.1));
        let root_stop = work.root_session_id.clone();
        let wid_stop = work.work_id.clone();
        let stop_btn_id = SharedString::from(format!("{}-stop-{}", id.0, id.1));

        let open_a11y = self.tf(
            "a11y.queue_attention_target_titled",
            &[("title", title.as_str())],
        );
        div()
            .id((id.0, id.1))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(self.theme.space(4.))
            .child(
                theme::interactive(
                    SharedString::from(format!("{}-open-{}", id.0, id.1)),
                    open_a11y,
                    &self.theme,
                )
                .flex_1()
                .min_w_0()
                .px(self.theme.space(8.))
                .py(self.theme.space(6.))
                .rounded(self.theme.radius_control())
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .child(
                    div().size(px(6.)).flex_none().rounded_full().bg(dot_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(title)),
                        )
                        .when_some(subtitle, |col, text| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(text)),
                            )
                        }),
                )
                .child(theme::status_pill(pill_bg, pill_fg, state_text, None))
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        if is_waiting_card {
                            panel.open_attention_target(
                                crate::work_actions::AttentionNavTarget {
                                    root_session_id: root_open.clone(),
                                    owner_session_id: Some(wid_open.clone()),
                                    card_id: card_open.clone(),
                                    receipt_id: None,
                                    event_key: None,
                                    fallback_title: Some(title_open.clone()),
                                },
                                cx,
                            );
                        } else {
                            panel.open_child_work_in_parent(
                                &root_open,
                                &wid_open,
                                title_open.clone(),
                                cx,
                            );
                        }
                    },
                )),
            )
            .when(show_reason, |row| {
                row.child(
                    theme::Button::new(reason_btn_id, reason_text)
                        .a11y_label(reason_a11y)
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                if let Some(target) = &attention_target {
                                    panel.open_attention_target(
                                        target.clone(),
                                        cx,
                                    );
                                } else {
                                    panel.open_child_work_in_parent(
                                        &root_reason,
                                        &wid_reason,
                                        title_reason.clone(),
                                        cx,
                                    );
                                }
                            }),
                        ),
                )
            })
            .when(can_revise, |row| {
                row.child(
                    theme::Button::new(revise_btn_id, revise_text)
                        .a11y_label(revise_a11y)
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.begin_work_revision(
                                    &root_rev,
                                    &wid_rev,
                                    title_rev.clone(),
                                    cx,
                                );
                            }),
                        ),
                )
            })
            .when_some(dismiss_target, |row, (sid, key)| {
                row.child(
                    theme::Button::new(dismiss_btn_id, dismiss_text)
                        .a11y_label(dismiss_a11y)
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.dismiss_attention(
                                    sid.clone(),
                                    key.clone(),
                                    cx,
                                );
                            }),
                        ),
                )
            })
            .when(cancellable, |row| {
                let stop_selector = stop_btn_id.to_string();
                row.child(
                    div()
                        .flex_none()
                        .debug_selector(move || stop_selector)
                        .child(
                            theme::Button::new(stop_btn_id, action_text)
                                .a11y_label(action_a11y)
                                .variant(theme::ControlVariant::Ghost)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        if root_stop == wid_stop {
                                            panel.stop_session_turn(
                                                &wid_stop, cx,
                                            );
                                        } else {
                                            panel.cancel_child_work(
                                                &root_stop, &wid_stop, cx,
                                            );
                                        }
                                    }),
                                ),
                        ),
                )
            })
            .when_some(can_retry_receipt, |row, rid| {
                row.child(
                    theme::Button::new(retry_btn_id, retry_text)
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.retry_dead_receipt(&rid, cx);
                            }),
                        ),
                )
            })
            .into_any_element()
    }
}
