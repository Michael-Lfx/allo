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
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let turn = self.user_turn_ordinals.get(&index)?;
        let statuses = self.turn_question_statuses.get(turn)?;
        let badges: Vec<_> = statuses
            .iter()
            .filter_map(|qs| self.child_badge(index, row_id, qs, cx))
            .collect();
        (!badges.is_empty()).then(|| {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.))
                .children(badges)
                .into_any_element()
        })
    }

    fn child_badge(
        &self,
        index: usize,
        row_id: u64,
        qs: &flowy_agent::QuestionTurnStatus,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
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
                // The panel owns foreground feedback, including the first
                // frame before the user row exists. Keep child task badges here.
                QuestionTurnPhase::Processing => return None,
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
        let target = qs.work_id.as_ref().filter(|id| !id.trim().is_empty());
        let status_label =
            if target.is_none() && qs.goal.is_some() && qs.card_id.is_none() {
                format!("{status_label} · {}", self.t("model.unavailable"))
            } else {
                status_label
            };
        let id = gpui::SharedString::from(format!(
            "chat-question-status-{row_id}-{}",
            target.map_or("", String::as_str)
        ));
        let content = div()
            .min_w_0()
            .px(self.theme.space(10.))
            .py(px(4.))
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
                    .child(status_label.clone()),
            );
        #[cfg(test)]
        let content = content.debug_selector({
            let name = format!("child-{}", target.map_or("", String::as_str));
            move || name
        });
        let badge = if let Some(work_id) = target {
            let work_id = work_id.clone();
            flowy_ui::interactive(id, status_label, &self.theme)
                .debug_selector(|| "chat-question-status".to_owned())
                .min_w_0()
                .max_w(px(560.))
                .border_1()
                .border_color(qs_border)
                .bg(qs_bg)
                .rounded(self.theme.radius_pill())
                .hover(|s| s.opacity(0.85))
                .child(content)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(crate::ports::InspectRequest::Work {
                        work_id: work_id.clone(),
                    });
                }))
                .into_any_element()
        } else {
            div()
                .id(id)
                .debug_selector(|| "chat-question-status".to_owned())
                .role(gpui::Role::Status)
                .aria_label(status_label)
                .min_w_0()
                .max_w(px(560.))
                .border_1()
                .border_color(qs_border)
                .bg(qs_bg)
                .rounded(self.theme.radius_pill())
                .child(content)
                .into_any_element()
        };
        Some(
            div()
                .w_full()
                .pt(px(2.))
                .flex()
                .justify_start()
                .child(badge)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent::{ChatHistory, ChatLine, QuestionTurnStatus, TurnStatus};

    #[gpui::test]
    fn question_badge_opens_its_child_work(cx: &mut gpui::TestAppContext) {
        let (feed, cx) = cx.add_window_view(|_, cx| {
            let ui = flowy_ui::UiContext::new(
                flowy_ui::ThemeOptions::default(),
                false,
                cx,
            );
            ChatFeed::new(
                ui,
                flowy_i18n::I18n::embedded("Flowy"),
                Some("root".into()),
                cx,
            )
        });
        let mut history = ChatHistory {
            rows: vec![ChatLine::User {
                text: "Write a story".into(),
                message_id: Some("story".into()),
                submission: None,
            }],
            question_statuses: vec![QuestionTurnStatus {
                origin_key: "msg:story".into(),
                turn_index: 0,
                phase: QuestionTurnPhase::Running,
                goal: Some("Story".into()),
                stage_hint: None,
                work_id: None,
                card_id: None,
            }],
            status: TurnStatus::Running,
            ..ChatHistory::default()
        };
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = events.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(
                &feed,
                move |_, req: &crate::ports::InspectRequest, _| {
                    sink.borrow_mut().push(req.clone());
                },
            )
        });
        feed.update(cx, |feed, cx| {
            feed.sync_history(Some("root".into()), history.clone(), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let badge = cx.debug_bounds("chat-question-status").unwrap();
        cx.simulate_click(badge.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert!(events.borrow().is_empty());

        history.question_statuses[0].work_id = Some("child-story".into());
        for phase in [
            QuestionTurnPhase::Running,
            QuestionTurnPhase::Completed,
            QuestionTurnPhase::Failed,
        ] {
            history.question_statuses[0].phase = phase;
            feed.update(cx, |feed, cx| {
                feed.sync_history(Some("root".into()), history.clone(), cx);
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.debug_bounds("chat-question-inspect").is_none());
            let badge = cx.debug_bounds("chat-question-status").unwrap();
            cx.simulate_click(badge.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(matches!(
                events.take().as_slice(),
                [crate::ports::InspectRequest::Work { work_id }] if work_id == "child-story"
            ));
        }
        history.question_statuses[0].phase = QuestionTurnPhase::Failed;
        let mut sibling = history.question_statuses[0].clone();
        sibling.work_id = Some("second".into());
        sibling.phase = QuestionTurnPhase::Completed;
        history.question_statuses.push(sibling);
        feed.update(cx, |feed, cx| {
            feed.sync_history(Some("root".into()), history, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for (expected, selector) in [
            ("child-story", "child-child-story"),
            ("second", "child-second"),
        ] {
            let badge = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(badge.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(
                matches!(events.take().as_slice(),[crate::ports::InspectRequest::Work{work_id}] if work_id==expected)
            );
        }
    }
}
