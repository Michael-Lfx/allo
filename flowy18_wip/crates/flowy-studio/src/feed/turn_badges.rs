//! Per-turn origin attention pills and question status badges rendered under
//! user bubbles. Owns badge presentation only; does not mutate turn state.

use crate::motion;
use flowy_agent::QuestionTurnPhase;
use flowy_ui::icons;
use gpui::{Context, SharedString, div, prelude::*, px};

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
                        .text_size(self.theme.caption_size())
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

    pub(super) fn phase_color(&self, phase: QuestionTurnPhase) -> gpui::Rgba {
        match phase {
            QuestionTurnPhase::Running
            | QuestionTurnPhase::Processing
            | QuestionTurnPhase::Retrying => self.theme.task_branch(),
            QuestionTurnPhase::Completed => self.theme.status_verified(),
            QuestionTurnPhase::Failed => self.theme.danger(),
            QuestionTurnPhase::NeedsVerification
            | QuestionTurnPhase::WaitingForUser => {
                self.theme.status_attention()
            }
            _ => self.theme.muted(),
        }
    }

    pub(in crate::feed) fn question_status_badge(
        &self,
        index: usize,
        row_id: u64,
        question: &str,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let turn = self.user_turn_ordinals.get(&index)?;
        let statuses = self.turn_question_statuses.get(turn)?;
        let branches: Vec<_> = statuses
            .iter()
            .filter_map(|qs| {
                self.child_badge(index, row_id, qs, cx)
                    .map(|node| (qs.phase, node))
            })
            .collect();
        if branches.is_empty() {
            return None;
        }
        let t = self.theme;
        let running = branches
            .iter()
            .filter(|(p, _)| {
                matches!(
                    p,
                    QuestionTurnPhase::Running | QuestionTurnPhase::Retrying
                )
            })
            .count();
        let total = branches.len();
        let title = if question.trim().is_empty() {
            self.t("drawer.section_works")
        } else {
            question.trim().lines().next()?.chars().take(140).collect()
        };
        let count =
            self.tf("board.branch_count", &[("count", &total.to_string())]);
        let subtitle = format!("{} · {count}", self.t("drawer.section_works"));
        let all_done = branches
            .iter()
            .all(|(p, _)| *p == QuestionTurnPhase::Completed);
        let meter = if all_done {
            self.t("studio.status_completed")
        } else {
            self.tf("dock.chief_working", &[("count", &running.to_string())])
        };
        let header = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(13.))
            .child(
                div()
                    .size(px(9.))
                    .mx(px(3.))
                    .rounded_full()
                    .flex_none()
                    .bg(t.ink()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(t.ink())
                    .child(title),
            );
        let split = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(13.))
            .text_size(t.caption_size())
            .text_color(t.muted())
            .child(icons::workflow().size(px(15.)).flex_none())
            .child(div().flex_1().min_w_0().truncate().child(subtitle))
            .when(running > 0 || all_done, |el| {
                el.child(
                    div()
                        .flex_none()
                        .rounded(t.radius_pill())
                        .px(px(9.))
                        .py(px(2.))
                        .text_color(if all_done {
                            t.status_verified()
                        } else {
                            t.viz_blue_ink()
                        })
                        .bg(if all_done {
                            t.status_verified_bg()
                        } else {
                            t.viz_blue_bg()
                        })
                        .child(motion::counter_roll_reveal(
                            SharedString::from(format!(
                                "run-{row_id}-{running}"
                            )),
                            self.effective_motion_policy(cx),
                            meter,
                        )),
                )
            });
        let tree = div().w_full().min_w_0().pl(px(7.)).child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(t.hairline())
                .children(branches.into_iter().map(|(_, node)| node)),
        );
        let card = div()
            .w_full()
            .max_w(px(610.))
            .min_w_0()
            .p(px(16.))
            .border_1()
            .border_color(t.hairline())
            .rounded(t.radius_card())
            .bg(t.canvas())
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .ml(px(7.))
                    .my(px(3.))
                    .h(px(12.))
                    .w(px(1.))
                    .bg(t.hairline()),
            )
            .child(split)
            .child(div().pt(px(6.)).child(tree));
        Some(div().w_full().child(card).into_any_element())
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
        let policy = self.effective_motion_policy(cx);
        let target = qs.work_id.as_ref().filter(|s| !s.is_empty());
        let key =
            format!("work-{row_id}-{}", target.map_or("", String::as_str));
        let id = SharedString::from(key.clone());
        let color = self.phase_color(qs.phase);
        let leading = match qs.phase {
            QuestionTurnPhase::Running => {
                icons::loader_circle().spinning(policy)
            }
            QuestionTurnPhase::Completed => icons::check(),
            QuestionTurnPhase::Failed
            | QuestionTurnPhase::NeedsVerification => icons::circle_alert(),
            QuestionTurnPhase::Retrying => icons::refresh_cw(),
            _ => icons::clock(),
        }
        .size(px(14.))
        .flex_none()
        .text_color(color);
        let plain_title =
            qs.goal.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let title = if matches!(
            qs.phase,
            QuestionTurnPhase::Running
                | QuestionTurnPhase::Completed
                | QuestionTurnPhase::Retrying
        ) {
            plain_title.unwrap_or(&status_label).to_owned()
        } else {
            status_label.clone()
        };
        let elapsed = target.and_then(|id| self.child_time(id, cx));
        let content = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(11.))
            .py(px(5.))
            .child(leading)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(self.theme.caption_size())
                    .font_weight(gpui::FontWeight::NORMAL)
                    .text_color(
                        if matches!(qs.phase, QuestionTurnPhase::Failed) {
                            color
                        } else {
                            self.theme.ink()
                        },
                    )
                    .child(title),
            )
            .when(
                qs.phase == QuestionTurnPhase::Retrying
                    && plain_title.is_some(),
                |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.danger())
                            .child(self.t("chat.question_retrying")),
                    )
                },
            )
            .when_some(elapsed, |el, time| {
                el.child(
                    div()
                        .flex_none()
                        .w(px(70.))
                        .flex()
                        .justify_end()
                        .child(time),
                )
            });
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
                .w_full()
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|s| s.bg(self.theme.hover_bg()))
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
                .w_full()
                .rounded(self.theme.radius_control())
                .child(content)
                .into_any_element()
        };
        let elbow = div()
            .flex_none()
            .ml(px(-1.))
            .w(px(19.))
            .h(px(16.))
            .mt(px(-16.))
            .border_l_1()
            .border_b_1()
            .border_color(color)
            .rounded_bl(px(9.));
        let header = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(elbow)
            .child(badge);
        Some(
            div()
                .w_full()
                .min_w_0()
                .pt(px(13.))
                .pb(px(3.))
                .flex()
                .flex_col()
                .items_start()
                .child(motion::settled_collapse_reveal(
                    SharedString::from(format!("{key}-header")),
                    policy,
                    header,
                ))
                .when_some(
                    target.and_then(|id| {
                        self.child_timeline(index, row_id, id, cx)
                    }),
                    gpui::ParentElement::child,
                )
                .when_some(
                    target.and_then(|id| {
                        self.child_conclusion_without_steps(id, cx)
                    }),
                    gpui::ParentElement::child,
                )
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
            feed.sync_history(Some("root".into()), history.clone(), cx);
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

        let rows:std::sync::Arc<[ChatLine]>=vec![
            ChatLine::ToolCall{name:"web_search".into(),call_id:"s".into(),running:false,target:String::new()},
            ChatLine::ToolResult{call_id:"s".into(),text:r#"{"status":"parsed","results":[{"url":"https://example.org"}]}"#.into(),is_error:false}
        ].into();
        let activity = std::collections::HashMap::from([(
            "second".to_owned(),
            flowy_agent::ChildActivitySnapshot {
                rows,
                ..Default::default()
            },
        )]);
        for open in [false, true] {
            feed.update(cx, |feed, cx| {
                feed.sync_history_inner(
                    Some("root".into()),
                    history.clone(),
                    activity.clone(),
                    false,
                    cx,
                );
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(cx.debug_bounds("chat-progress-source").is_some(), open);
            let toggle = cx.debug_bounds("chat-child-toggle").unwrap();
            cx.simulate_click(toggle.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(events.borrow().is_empty());
        }
    }
}
