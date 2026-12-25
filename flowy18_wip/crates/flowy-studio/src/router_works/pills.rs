//! Compact background-task pill summary, two-section background popover,
//! and composer Stop chooser.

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
    App, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
};

use super::rows::{
    RouterWorkAction, RouterWorkActionHandler, WorkRowContext,
    render_child_work_row, render_receipt_row,
};
use super::snapshot::{clean_public_task_title, disambiguated_action_labels};
use super::{BgPillSummary, BgPillTone, PopoverWorksSnapshot};

fn summarize_works_slice(
    works: &[&ChildWorkSummary],
    receipts: &[(AcceptedMessage, ReceiptState)],
    total_count: usize,
    include_detail: bool,
    this_chat: bool,
    i18n: &I18n,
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
            matches!(w.state, ChildWorkState::Failed | ChildWorkState::Partial)
        })
        .count()
        + receipt_failed_count;
    let detail = include_detail
        .then(|| {
            works
                .first()
                .and_then(|top| super::work_row_progress_subtitle(top, i18n))
        })
        .flatten();
    if approval_count > 0 {
        return BgPillSummary {
            label: i18n.tf(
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
            label: i18n.tf(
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
            label: i18n.tf(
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
        label: i18n.tf(pill_key, &[("count", &total_count.to_string())]),
        tone: BgPillTone::Active,
        count: total_count,
        detail,
    }
}

impl PopoverWorksSnapshot {
    /// O(1) read of the priority-ordered `bg-tasks-slot` / Home pill summary (Q2):
    /// shows the current conversation's unified count (`本会话 N 项`) derived from
    /// the exact same host snapshot as the popover, falling back to other-chat
    /// works (`其他会话 M 项`, preserving urgent attention tone on Home).
    #[must_use]
    pub fn pill_summary(
        &self,
        show_anonymous_active: bool,
        i18n: &I18n,
    ) -> Option<BgPillSummary> {
        let current_count = self.current_count();
        if current_count > 0 {
            let refs: Vec<&ChildWorkSummary> =
                self.current_works.iter().collect();
            return Some(summarize_works_slice(
                &refs,
                &self.current_receipts,
                current_count,
                true,
                true,
                i18n,
            ));
        }

        let total = self.total_count_with_anonymous(show_anonymous_active);
        if total == 0 {
            return None;
        }
        if !self.other_works.is_empty() || !self.other_receipts.is_empty() {
            let refs: Vec<&ChildWorkSummary> =
                self.other_works.iter().map(|(_, w)| w).collect();
            return Some(summarize_works_slice(
                &refs,
                &self.other_receipts,
                total,
                false,
                false,
                i18n,
            ));
        }
        Some(BgPillSummary {
            label: i18n.tf(
                "chat.bg_tasks_other_chats_pill",
                &[("count", &total.to_string())],
            ),
            tone: BgPillTone::Active,
            count: total,
            detail: None,
        })
    }
}

fn bg_section_heading(
    label: impl Into<SharedString>,
    theme: theme::ResolvedTheme,
) -> impl IntoElement {
    div()
        .px(theme.space(4.))
        .pt(px(2.))
        .text_size(theme.caption_size())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted())
        .child(crate::selectable::label(label.into()))
}

/// Two-section background works popover: `This conversation` + `Other
/// conversations`, deduplicated by `work_id`, reading cached `snapshot`
/// in O(1) with click-to-inspect in parent Router and per-work Stop (Q2 & Q6).
#[derive(IntoElement)]
pub struct BgTasksPopoverView {
    pub snapshot: PopoverWorksSnapshot,
    pub all_attentions_map: HashMap<String, Vec<AttentionItem>>,
    pub receipt_owners: HashMap<String, String>,
    pub show_anonymous_active: bool,
    pub i18n: I18n,
    /// Root sessions whose effective mode is full access.
    pub full_access_roots: HashSet<String>,
    pub on_action: RouterWorkActionHandler,
}

impl RenderOnce for BgTasksPopoverView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let snap = &self.snapshot;
        let show_anonymous_active = self.show_anonymous_active;
        let total = snap.total_count_with_anonymous(show_anonymous_active);
        let full_access_label = self.i18n.t("chat.full_access");
        let row_ctx = WorkRowContext {
            all_attentions_map: &self.all_attentions_map,
            i18n: &self.i18n,
            theme,
            on_action: &self.on_action,
            full_access_roots: &self.full_access_roots,
            full_access_label: full_access_label.as_str(),
        };

        let pad = theme.space(10.);
        let gap = theme.space(6.);
        let mut panel = theme::scroll_area("bg-tasks-scroll", &theme)
            .a11y_label(self.i18n.t("a11y.scroll_background_tasks"))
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
                    .gap(theme.space(4.))
                    .child(
                        div()
                            .w_full()
                            .px(theme.space(4.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme.space(8.))
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(theme.helper_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(crate::selectable::label(
                                        self.i18n.t("chat.bg_tasks_title"),
                                    )),
                            )
                            .child(
                                div()
                                    .px(theme.space(8.))
                                    .py(px(1.))
                                    .rounded(theme.radius_pill())
                                    .bg(theme.soft())
                                    .font(theme::ui_font())
                                    .text_size(theme.helper_size())
                                    .text_color(theme.muted())
                                    .child(total.to_string()),
                            ),
                    )
                    .child(theme::h_divider()),
            );

        let cur_count = snap.current_count();
        let other_count = snap.other_count();
        let stop_verb = self.i18n.t("chat.bg_work_stop");
        let cancel_queue_verb = self.i18n.t("chat.bg_work_cancel_queue");

        let work_title = |w: &ChildWorkSummary| -> String {
            clean_public_task_title(
                &self.i18n,
                &w.title,
                "chat.bg_task_running",
            )
        };
        let receipt_title = |r: &AcceptedMessage| -> String {
            clean_public_task_title(
                &self.i18n,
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
        let a11y_labels = disambiguated_action_labels(&self.i18n, &pair_refs);
        let mut a11y_iter = a11y_labels.into_iter();

        if cur_count > 0 {
            panel = panel.child(bg_section_heading(
                self.i18n.tf(
                    "chat.bg_tasks_this_chat_count",
                    &[("count", &cur_count.to_string())],
                ),
                theme,
            ));
            for (ix, work) in snap.current_works.iter().enumerate() {
                let a11y = a11y_iter.next();
                panel = panel.child(render_child_work_row(
                    ("bg-cur-work", ix as u64),
                    work,
                    None,
                    a11y,
                    &row_ctx,
                ));
            }
            for (ix, (receipt, state)) in
                snap.current_receipts.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                let owner = self
                    .receipt_owners
                    .get(&receipt.id)
                    .map_or("", String::as_str);
                panel = panel.child(render_receipt_row(
                    ("bg-cur-receipt", ix as u64),
                    receipt,
                    *state,
                    owner,
                    a11y,
                    &row_ctx,
                ));
            }
        }

        if other_count > 0 {
            panel = panel.child(bg_section_heading(
                self.i18n.tf(
                    "chat.bg_tasks_other_chats_count",
                    &[("count", &other_count.to_string())],
                ),
                theme,
            ));
            for (ix, (parent_title, work)) in
                snap.other_works.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                panel = panel.child(render_child_work_row(
                    ("bg-other-work", ix as u64),
                    work,
                    Some(parent_title.as_str()),
                    a11y,
                    &row_ctx,
                ));
            }
            for (ix, (receipt, state)) in snap.other_receipts.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                let owner = self
                    .receipt_owners
                    .get(&receipt.id)
                    .map_or("", String::as_str);
                panel = panel.child(render_receipt_row(
                    ("pending-receipt", ix as u64),
                    receipt,
                    *state,
                    owner,
                    a11y,
                    &row_ctx,
                ));
            }
        }

        if show_anonymous_active {
            let status_text = self.i18n.t("chat.status_running");
            panel = panel.child(
                div()
                    .id("bg-task-active-status")
                    .role(gpui::Role::Status)
                    .aria_label(status_text.clone())
                    .w_full()
                    .min_w_0()
                    .px(theme.space(8.))
                    .py(theme.space(6.))
                    .rounded(theme.radius_control())
                    .bg(theme.soft().opacity(0.45))
                    .flex()
                    .items_center()
                    .gap(theme.space(8.))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(theme.status_active()),
                    )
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
                            .child(crate::selectable::label(status_text)),
                    )
                    .child(
                        theme::StatusPill::new(
                            self.i18n.t("chat.bg_task_running"),
                        )
                        .active(),
                    ),
            );
        }

        if total == 0 {
            panel = panel.child(
                div()
                    .py(theme.space(12.))
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .text_center()
                    .child(crate::selectable::label(
                        self.i18n.t("chat.bg_tasks_empty"),
                    )),
            );
        }

        div()
            .id("bg-tasks-panel")
            .occlude()
            .w(px(380.))
            .bg(theme.card())
            .border_1()
            .border_color(theme.modal_border())
            .rounded(theme.radius_card())
            .shadow_md()
            .overflow_hidden()
            .child(panel)
    }
}

/// Anchored chooser rendered above composer Stop when >= 2 active tasks exist
/// in the active conversation (`Stop individual` vs explicit `Stop all`).
#[derive(IntoElement)]
pub struct StopTasksPopoverView {
    pub targets: Vec<StopTarget>,
    pub i18n: I18n,
    pub on_action: RouterWorkActionHandler,
}

impl RenderOnce for StopTasksPopoverView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let pad = theme.space(10.);
        let gap = theme.space(6.);
        let on_stop_all = Arc::clone(&self.on_action);
        let mut list = theme::scroll_area("stop-tasks-scroll", &theme)
            .a11y_label(self.i18n.t("a11y.scroll_stop_tasks"))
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
                    .gap(theme.space(4.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(theme.space(8.))
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(theme.helper_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(crate::selectable::label(
                                        self.i18n.t("chat.stop_tasks_title"),
                                    )),
                            )
                            .child(
                                theme::Button::new(
                                    "stop-tasks-all",
                                    self.i18n.t("chat.stop_all"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .on_click(move |_, window, cx| {
                                    on_stop_all(
                                        RouterWorkAction::StopAllConversationTasks,
                                        window,
                                        cx,
                                    );
                                }),
                            ),
                    )
                    .child(theme::h_divider()),
            );

        let prepared: Vec<(String, String, String, StopTarget)> = self
            .targets
            .into_iter()
            .map(|target| {
                let clean_title = clean_public_task_title(
                    &self.i18n,
                    &target.label,
                    target.status_key,
                );
                let state_label = self.i18n.t(target.status_key);
                let action_text = if matches!(
                    target.status_key,
                    "chat.bg_work_queued" | "board.receipt_retrying"
                ) {
                    self.i18n.t("chat.bg_work_cancel_queue")
                } else {
                    self.i18n.t("chat.stop_task_item")
                };
                (clean_title, state_label, action_text, target)
            })
            .collect();
        let pairs: Vec<(&str, &str)> = prepared
            .iter()
            .map(|(title, _, action, _)| (action.as_str(), title.as_str()))
            .collect();
        let action_a11ys = disambiguated_action_labels(&self.i18n, &pairs);

        for (ix, ((label, state_label, action_text, target_stop), a11y)) in
            prepared.into_iter().zip(action_a11ys).enumerate()
        {
            let stop_id = SharedString::from(format!("stop-task-btn-{ix}"));
            let on_stop_single = Arc::clone(&self.on_action);
            list = list.child(
                div()
                    .id(("stop-task-row", ix as u64))
                    .w_full()
                    .min_w_0()
                    .px(theme.space(6.))
                    .py(theme.space(4.))
                    .rounded(theme.radius_control())
                    .flex()
                    .items_center()
                    .justify_between()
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
                                    .text_size(theme.caption_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(label)),
                            )
                            .child(
                                div()
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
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
                            .on_click(move |_, window, cx| {
                                on_stop_single(
                                    RouterWorkAction::StopSingleTarget(
                                        target_stop.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            }),
                    ),
            );
        }

        div()
            .id("stop-tasks-popover")
            .occlude()
            .w(px(300.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.modal_border())
            .bg(theme.card())
            .shadow_md()
            .overflow_hidden()
            .child(list)
    }
}
