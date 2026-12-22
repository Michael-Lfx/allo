//! Per-turn origin attention pills and question status badges rendered under
//! user bubbles. Owns badge presentation only; does not mutate turn state.

use flowy_agent::QuestionTurnPhase;
use gpui::{Context, div, prelude::*, px};

use super::{ChatFeed, OpenAttention};

impl ChatFeed {
    pub(in crate::feed) fn origin_attention_pills(
        &self,
        index: usize,
        row_id: u64,
        cx: &Context<'_, Self>,
    ) -> Vec<gpui::AnyElement> {
        self.user_turn_ordinals
            .get(&index)
            .and_then(|turn| self.turn_attentions.get(turn))
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let (fg, bg) =
                    if item.severity == flowy_agent::AttentionSeverity::Error {
                        (self.theme.danger(), self.theme.danger_bg())
                    } else {
                        (
                            self.theme.status_attention(),
                            self.theme.status_attention_bg(),
                        )
                    };
                let state_key = match item.kind {
                    flowy_agent::AttentionKind::PendingCard => {
                        "board.state_needs_approval"
                    }
                    flowy_agent::AttentionKind::NeedsVerification => {
                        "chat.status_needs_verification"
                    }
                    flowy_agent::AttentionKind::DeliveryFailed => {
                        "chat.status_delivery_failed"
                    }
                    flowy_agent::AttentionKind::Partial => {
                        "chat.status_partial"
                    }
                    flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                        "notice.legacy_waiting_no_card"
                    }
                    flowy_agent::AttentionKind::Failed
                    | flowy_agent::AttentionKind::VerificationFailed => {
                        "chat.status_error"
                    }
                };
                let state = self.t(state_key);
                let title = crate::ports::redact_trace_text(item.title.trim());
                let summary = if title.is_empty() {
                    state
                } else {
                    format!("{state} \u{00b7} {title}")
                };
                let a11y = self.i18n.tf(
                    "a11y.origin_attention_target_titled",
                    &[("title", summary.as_str())],
                );
                let nav = crate::AttentionNavTarget::from_item(item);
                flowy_ui::interactive(
                    ("chat-origin-attn", row_id * 31 + ix as u64),
                    a11y,
                    &self.theme,
                )
                .debug_selector(|| "chat-origin-attention-pill".to_owned())
                .max_w(px(560.))
                .px(self.theme.space(10.))
                .py(px(3.))
                .rounded(self.theme.radius_pill())
                .border_1()
                .border_color(fg.opacity(0.45))
                .bg(bg)
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .flex()
                .items_center()
                .gap(self.theme.space(6.))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(fg))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(summary),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(OpenAttention(nav.clone()));
                }))
                .into_any_element()
            })
            .collect()
    }

    pub(in crate::feed) fn question_status_badge(
        &self,
        index: usize,
        row_id: u64,
        cx: &gpui::App,
    ) -> Option<gpui::AnyElement> {
        let turn = self.user_turn_ordinals.get(&index)?;
        let qs = self.turn_question_statuses.get(turn)?;
        if let Some(expected_id) = qs.origin_key.strip_prefix("msg:")
            && let Some(flowy_agent::ChatLine::User {
                message_id: Some(actual_id),
                ..
            }) = self.lines.get(index)
            && actual_id != expected_id
        {
            return None;
        }
        let status_label = {
            let phase_text = match qs.phase {
                QuestionTurnPhase::Processing => {
                    if self.projection.questions_with_steps.contains(&index) {
                        return None;
                    }
                    let label = self.t("chat.question_processing");
                    return Some(
                        div()
                            .w_full()
                            .pt(self.theme.space(8.))
                            .child(
                                div()
                                    .id(("chat-question-status", row_id))
                                    .debug_selector(|| {
                                        "chat-question-status".to_owned()
                                    })
                                    .role(gpui::Role::Status)
                                    .aria_label(label.clone())
                                    .child(self.progress_title(
                                        row_id, label, true, cx,
                                    )),
                            )
                            .into_any_element(),
                    );
                }
                QuestionTurnPhase::Queued => self.t("chat.bg_work_queued"),
                QuestionTurnPhase::Running => qs
                    .stage_hint
                    .as_deref()
                    .and_then(|raw| {
                        crate::pending_card::sanitize_public_progress_segment(
                            raw,
                            &|k| self.t(k),
                        )
                    })
                    .unwrap_or_else(|| self.t("chat.status_running")),
                QuestionTurnPhase::Retrying => self.t("chat.question_retrying"),
                QuestionTurnPhase::WaitingForUser => {
                    self.t("chat.status_waiting_for_user")
                }
                QuestionTurnPhase::Completed => self.t("chat.status_completed"),
                QuestionTurnPhase::Stopped => self.t("chat.status_stopped"),
                QuestionTurnPhase::Failed => self.t("chat.status_error"),
                QuestionTurnPhase::NeedsVerification => {
                    self.t("chat.status_needs_verification")
                }
            };
            if qs.work_id.is_some() || qs.goal.is_some() {
                let clean_goal =
                    qs.goal.as_deref().map(str::trim).filter(|g| !g.is_empty());
                let scheduled = clean_goal.map_or_else(
                    || self.t("chat.question_scheduled"),
                    |goal| {
                        self.i18n.tf(
                            "chat.question_scheduled_titled",
                            &[("goal", goal)],
                        )
                    },
                );
                format!("{scheduled} · {phase_text}")
            } else {
                phase_text
            }
        };
        let policy = self.theme.motion_policy();
        let (leading, qs_fg, qs_border, qs_bg) = match qs.phase {
            QuestionTurnPhase::Processing
            | QuestionTurnPhase::Queued
            | QuestionTurnPhase::Running
            | QuestionTurnPhase::Retrying => (
                crate::motion::live_dot(
                    ("chat-question-dot", row_id),
                    self.theme.status_active(),
                    policy,
                ),
                self.theme.ink(),
                self.theme.status_active().opacity(0.35),
                self.theme.status_active_bg(),
            ),
            QuestionTurnPhase::WaitingForUser
            | QuestionTurnPhase::NeedsVerification => (
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(self.theme.status_attention())
                    .into_any_element(),
                self.theme.status_attention(),
                self.theme.status_attention().opacity(0.45),
                self.theme.status_attention_bg(),
            ),
            QuestionTurnPhase::Failed => (
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(self.theme.danger())
                    .into_any_element(),
                self.theme.danger(),
                self.theme.danger().opacity(0.45),
                self.theme.danger_bg(),
            ),
            QuestionTurnPhase::Completed => (
                flowy_ui::icons::check()
                    .size(px(12.))
                    .text_color(self.theme.status_verified())
                    .into_any_element(),
                self.theme.muted(),
                self.theme.hairline(),
                self.theme.output_soft().opacity(0.55),
            ),
            QuestionTurnPhase::Stopped => (
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(self.theme.muted())
                    .into_any_element(),
                self.theme.muted(),
                self.theme.hairline(),
                self.theme.output_soft().opacity(0.55),
            ),
        };
        Some(
            div()
                .w_full()
                .pt(px(2.))
                .flex()
                .justify_start()
                .child(
                    div()
                        .id(("chat-question-status", row_id))
                        .debug_selector(|| "chat-question-status".to_owned())
                        .role(gpui::Role::Status)
                        .aria_label(status_label.clone())
                        .max_w(px(560.))
                        .px(self.theme.space(10.))
                        .py(px(4.))
                        .rounded(self.theme.radius_pill())
                        .border_1()
                        .border_color(qs_border)
                        .bg(qs_bg)
                        .flex()
                        .items_center()
                        .gap(self.theme.space(6.))
                        .child(leading)
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(qs_fg)
                                .child(status_label),
                        ),
                )
                .into_any_element(),
        )
    }
}
