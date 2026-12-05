//! Compact background-task pill summary, queued follow-up badge,
//! two-section background popover, and composer Stop chooser.

use flowy_agent::{
    AcceptedMessage, ChildWorkState, ChildWorkSummary, ReceiptState,
    SessionRole,
};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, div,
    prelude::*, px,
};

use super::{BgPillSummary, BgPillTone};
use crate::panel::StudioPanel;

impl StudioPanel {
    fn summarize_works_slice(
        &self,
        works: &[&ChildWorkSummary],
        receipts: &[(AcceptedMessage, ReceiptState)],
        total_count: usize,
        include_detail: bool,
        this_chat: bool,
    ) -> BgPillSummary {
        let mut receipt_nv_count = 0_usize;
        let mut receipt_failed_count = 0_usize;
        for (receipt, rstate) in receipts {
            if *rstate == ReceiptState::Dead {
                if receipt.needs_verification {
                    receipt_nv_count += 1;
                } else {
                    receipt_failed_count += 1;
                }
            }
        }
        let approval_count: usize = works
            .iter()
            .filter(|w| w.state == ChildWorkState::AwaitingApproval)
            .map(|w| w.pending_cards.len().max(1))
            .sum();
        let needs_verification_count = works
            .iter()
            .filter(|w| w.state == ChildWorkState::NeedsVerification)
            .count()
            + receipt_nv_count;
        let failed_count = works
            .iter()
            .filter(|w| {
                matches!(
                    w.state,
                    ChildWorkState::Failed | ChildWorkState::Partial
                )
            })
            .count()
            + receipt_failed_count;
        let detail = include_detail
            .then(|| {
                works.first().and_then(|top| {
                    top.heartbeat.as_ref().and_then(|hb| {
                        crate::pending_card::format_heartbeat_line_localized(
                            hb,
                            &|key| self.t(key),
                        )
                    })
                })
            })
            .flatten();
        if approval_count > 0 {
            return BgPillSummary {
                label: self.tf(
                    "chat.bg_tasks_needs_approval",
                    &[("count", &approval_count.to_string())],
                ),
                tone: BgPillTone::Attention,
                count: total_count,
                detail,
            };
        }
        if needs_verification_count > 0 {
            return BgPillSummary {
                label: self.tf(
                    "chat.bg_tasks_needs_verification",
                    &[("count", &needs_verification_count.to_string())],
                ),
                tone: BgPillTone::Attention,
                count: total_count,
                detail,
            };
        }
        if failed_count > 0 {
            return BgPillSummary {
                label: self.tf(
                    "chat.bg_tasks_failed",
                    &[("count", &failed_count.to_string())],
                ),
                tone: BgPillTone::Attention,
                count: total_count,
                detail,
            };
        }
        let pill_key = if this_chat {
            "chat.bg_tasks_this_chat_pill"
        } else {
            "chat.bg_tasks_other_chats_pill"
        };
        BgPillSummary {
            label: self.tf(pill_key, &[("count", &total_count.to_string())]),
            tone: BgPillTone::Active,
            count: total_count,
            detail,
        }
    }

    /// O(1) read of the priority-ordered `bg-tasks-slot` / Home pill summary (Q2):
    /// shows the current conversation's unified count (`本会话 N 项`) derived from
    /// the exact same host snapshot as the popover, falling back to other-chat
    /// works (`其他会话 M 项`, preserving urgent attention tone on Home).
    #[must_use]
    pub(crate) fn router_bg_pill_summary(&self) -> Option<BgPillSummary> {
        let snap = &self.popover_works;
        let current_count = snap.current_count();
        if current_count > 0 {
            let refs: Vec<&ChildWorkSummary> =
                snap.current_works.iter().collect();
            return Some(self.summarize_works_slice(
                &refs,
                &snap.current_receipts,
                current_count,
                true,
                true,
            ));
        }

        let total = self.popover_total_count();
        if total == 0 {
            return None;
        }
        if !snap.other_works.is_empty() || !snap.other_receipts.is_empty() {
            let refs: Vec<&ChildWorkSummary> =
                snap.other_works.iter().map(|(_, w)| w).collect();
            return Some(self.summarize_works_slice(
                &refs,
                &snap.other_receipts,
                total,
                false,
                false,
            ));
        }
        Some(BgPillSummary {
            label: self.tf(
                "chat.bg_tasks_other_chats_pill",
                &[("count", &total.to_string())],
            ),
            tone: BgPillTone::Active,
            count: total,
            detail: None,
        })
    }

    /// Calm indicator for persisted `pending_router_followups` waiting behind an
    /// active Router reply (Q5).
    pub(crate) fn router_followup_badge(&self) -> Option<AnyElement> {
        let active_id = self.agent.active_session_id()?;
        if self.agent.session_role(&active_id) != SessionRole::Router {
            return None;
        }
        let followups = self.agent.pending_router_followups(&active_id);
        if followups.is_empty() {
            return None;
        }
        let label = self.tf(
            "chat.router_followup_queued",
            &[("count", &followups.len().to_string())],
        );
        let preview = followups.first().map(|item| {
            let safe = crate::ports::redact_trace_text(&item.text);
            crate::ports::clip_label(&safe, 24)
        });
        let display = match preview.as_deref() {
            Some(text) if !text.is_empty() => {
                format!("{label} \u{00b7} {text}")
            }
            _ => label.clone(),
        };
        Some(
            div()
                .id("router-followup-pill")
                .role(gpui::Role::Status)
                .aria_label(label)
                .px(self.theme.space(8.))
                .py(px(3.))
                .rounded(self.theme.radius_pill())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.soft())
                .font(theme::ui_font())
                .text_size(self.theme.helper_size())
                .text_color(self.theme.muted())
                .max_w(px(260.))
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(crate::selectable::label(display))
                .into_any_element(),
        )
    }

    /// Two-section background works popover: `This conversation` + `Other
    /// conversations`, deduplicated by `work_id`, reading cached `popover_works`
    /// in O(1) with click-to-inspect in parent Router and per-work Stop (Q2 & Q6).
    pub(crate) fn router_bg_tasks_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let snap = &self.popover_works;
        let show_anonymous_active = self.show_anonymous_active_work();
        let total = self.popover_total_count();

        let pad = self.theme.space(10.);
        let gap = self.theme.space(6.);
        let mut panel = theme::scroll_area("bg-tasks-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_background_tasks"))
            .debug_selector(|| "bg-tasks-scroll".to_owned())
            .w_full()
            .max_h_viewport(px(380.))
            .scrollbar_inset(px(6.))
            .viewport_style(move |s| s.p(pad).flex().flex_col().gap(gap))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(4.))
                    .child(
                        div()
                            .w_full()
                            .px(self.theme.space(4.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::label(
                                        self.t("chat.bg_tasks_title"),
                                    )),
                            )
                            .child(
                                div()
                                    .px(self.theme.space(8.))
                                    .py(px(1.))
                                    .rounded(self.theme.radius_pill())
                                    .bg(self.theme.soft())
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .text_color(self.theme.muted())
                                    .child(total.to_string()),
                            ),
                    )
                    .child(theme::h_divider(&self.theme)),
            );

        let cur_count = snap.current_count();
        let other_count = snap.other_count();
        let stop_verb = self.t("chat.bg_work_stop");
        let cancel_queue_verb = self.t("chat.bg_work_cancel_queue");

        let work_title = |w: &ChildWorkSummary| -> String {
            self.clean_public_task_title(&w.title, "chat.bg_task_running")
        };
        let receipt_title = |r: &AcceptedMessage| -> String {
            self.clean_public_task_title(
                &r.text,
                "chat.queued_message_fallback",
            )
        };
        let work_verb = |w: &ChildWorkSummary| -> &str {
            if matches!(
                w.state,
                ChildWorkState::Queued | ChildWorkState::Retrying
            ) {
                cancel_queue_verb.as_str()
            } else {
                stop_verb.as_str()
            }
        };
        let receipt_verb = |state: ReceiptState| -> &str {
            if matches!(state, ReceiptState::Queued | ReceiptState::Retrying) {
                cancel_queue_verb.as_str()
            } else {
                stop_verb.as_str()
            }
        };

        let mut row_action_pairs: Vec<(String, String)> = Vec::new();
        for w in &snap.current_works {
            row_action_pairs.push((work_verb(w).to_owned(), work_title(w)));
        }
        for (r, s) in &snap.current_receipts {
            row_action_pairs
                .push((receipt_verb(*s).to_owned(), receipt_title(r)));
        }
        for (_, w) in &snap.other_works {
            row_action_pairs.push((work_verb(w).to_owned(), work_title(w)));
        }
        for (r, s) in &snap.other_receipts {
            row_action_pairs
                .push((receipt_verb(*s).to_owned(), receipt_title(r)));
        }
        let pair_refs: Vec<(&str, &str)> = row_action_pairs
            .iter()
            .map(|(a, t)| (a.as_str(), t.as_str()))
            .collect();
        let a11y_labels = self.disambiguated_action_labels(&pair_refs);
        let mut a11y_iter = a11y_labels.into_iter();

        if cur_count > 0 {
            panel = panel.child(self.bg_section_heading(self.tf(
                "chat.bg_tasks_this_chat_count",
                &[("count", &cur_count.to_string())],
            )));
            for (ix, work) in snap.current_works.iter().enumerate() {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_child_work_row(
                    ("bg-cur-work", ix as u64),
                    work,
                    None,
                    a11y,
                    cx,
                ));
            }
            for (ix, (receipt, state)) in
                snap.current_receipts.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_receipt_row(
                    ("bg-cur-receipt", ix as u64),
                    receipt,
                    *state,
                    a11y,
                    cx,
                ));
            }
        }

        if other_count > 0 {
            panel = panel.child(self.bg_section_heading(self.tf(
                "chat.bg_tasks_other_chats_count",
                &[("count", &other_count.to_string())],
            )));
            for (ix, (parent_title, work)) in
                snap.other_works.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_child_work_row(
                    ("bg-other-work", ix as u64),
                    work,
                    Some(parent_title.as_str()),
                    a11y,
                    cx,
                ));
            }
            for (ix, (receipt, state)) in snap.other_receipts.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_receipt_row(
                    ("pending-receipt", ix as u64),
                    receipt,
                    *state,
                    a11y,
                    cx,
                ));
            }
        }

        if show_anonymous_active {
            let status_text = self.t("chat.status_running");
            panel = panel.child(
                div()
                    .id("bg-task-active-status")
                    .role(gpui::Role::Status)
                    .aria_label(status_text.clone())
                    .w_full()
                    .min_w_0()
                    .px(self.theme.space(8.))
                    .py(self.theme.space(6.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.45))
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(self.theme.status_active()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(crate::selectable::label(status_text)),
                    )
                    .child(theme::status_pill(
                        self.theme.status_active_bg(),
                        self.theme.status_active(),
                        self.t("chat.bg_task_running"),
                        None,
                    )),
            );
        }

        if total == 0 {
            panel = panel.child(
                div()
                    .py(self.theme.space(12.))
                    .text_xs()
                    .text_color(self.theme.muted())
                    .text_center()
                    .child(crate::selectable::label(
                        self.t("chat.bg_tasks_empty"),
                    )),
            );
        }

        div()
            .id("bg-tasks-panel")
            .occlude()
            .w(px(380.))
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.modal_border())
            .rounded(self.theme.radius_card())
            .shadow_md()
            .overflow_hidden()
            .child(panel)
    }

    fn bg_section_heading(
        &self,
        label: impl Into<SharedString>,
    ) -> impl IntoElement {
        div()
            .px(self.theme.space(4.))
            .pt(px(2.))
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.theme.muted())
            .child(crate::selectable::label(label.into()))
    }

    /// Anchored chooser rendered above composer Stop when >= 2 active tasks exist
    /// in the active conversation (`Stop individual` vs explicit `Stop all`).
    pub(crate) fn composer_stop_tasks_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let targets = self.conversation_stop_targets();
        let pad = self.theme.space(10.);
        let gap = self.theme.space(6.);
        let mut list = theme::scroll_area("stop-tasks-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_stop_tasks"))
            .debug_selector(|| "stop-tasks-scroll".to_owned())
            .w_full()
            .max_h_viewport(px(280.))
            .scrollbar_inset(px(6.))
            .viewport_style(move |s| s.p(pad).flex().flex_col().gap(gap))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(4.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::label(
                                        self.t("chat.stop_tasks_title"),
                                    )),
                            )
                            .child(
                                theme::Button::new(
                                    "stop-tasks-all",
                                    self.t("chat.stop_all"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(|panel, _, _, cx| {
                                        panel.stop_all_conversation_tasks(cx);
                                    }),
                                ),
                            ),
                    )
                    .child(theme::h_divider(&self.theme)),
            );

        let prepared: Vec<(String, String, String, flowy_agent::StopTarget)> =
            targets
                .into_iter()
                .map(|target| {
                    let clean_title = self.clean_public_task_title(
                        &target.label,
                        target.status_key,
                    );
                    let state_label = self.t(target.status_key);
                    let action_text = if matches!(
                        target.status_key,
                        "chat.bg_work_queued" | "board.receipt_retrying"
                    ) {
                        self.t("chat.bg_work_cancel_queue")
                    } else {
                        self.t("chat.stop_task_item")
                    };
                    (clean_title, state_label, action_text, target)
                })
                .collect();
        let pairs: Vec<(&str, &str)> = prepared
            .iter()
            .map(|(title, _, action, _)| (action.as_str(), title.as_str()))
            .collect();
        let action_a11ys = self.disambiguated_action_labels(&pairs);

        for (ix, ((label, state_label, action_text, target_stop), a11y)) in
            prepared.into_iter().zip(action_a11ys).enumerate()
        {
            let stop_id = SharedString::from(format!("stop-task-btn-{ix}"));
            list = list.child(
                div()
                    .id(("stop-task-row", ix as u64))
                    .w_full()
                    .min_w_0()
                    .px(self.theme.space(6.))
                    .py(self.theme.space(4.))
                    .rounded(self.theme.radius_control())
                    .flex()
                    .items_center()
                    .justify_between()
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
                                    .child(crate::selectable::label(label)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(
                                        state_label,
                                    )),
                            ),
                    )
                    .child(
                        theme::Button::new(stop_id, action_text)
                            .a11y_label(a11y)
                            .variant(theme::ControlVariant::Ghost)
                            .size(theme::ControlSize::Small)
                            .disabled(target_stop.stopping)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.stop_single_target(&target_stop, cx);
                                }),
                            ),
                    ),
            );
        }

        div()
            .id("stop-tasks-popover")
            .occlude()
            .w(px(300.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.modal_border())
            .bg(self.theme.card())
            .shadow_md()
            .overflow_hidden()
            .child(list)
    }
}
