//! Assistant message bubbles, shared hover action bar, line dispatch, and
//! public bubble sanitization. User bubbles live in `feed/user_bubble.rs`;
//! turn-fold capsules and tool blocks live in `feed/process_blocks.rs`.

use flowy_agent::ChatLine;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{Context, SharedString, div, prelude::*, px};

use super::process_blocks::tool_result_display_label;
use super::{
    ChatFeed, OpenTask, QuoteMessage, SaveMessageAsMemory, is_known_i18n_key,
    sanitize_user_facing_bubble,
};
use crate::quote::build_quote_from_assistant_line;

impl ChatFeed {
    pub(super) fn contextual_action_label(
        base: String,
        raw_text: &str,
    ) -> String {
        let snippet = crate::quote::truncate_quote_excerpt(raw_text, 28);
        if snippet.is_empty() {
            base
        } else {
            format!("{base} \u{00b7} {snippet}")
        }
    }

    pub(super) fn bubble_action_bar(
        &self,
        row_id: u64,
        hover_group: SharedString,
        copy_payload: String,
        quote_payload: QuoteMessage,
        align_end: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let is_copied = self.copied_row.is_some_and(|(id, _)| id == row_id);
        let visible =
            is_copied || self.hovered_attachment_reply == Some(row_id);
        let (soft, ink, verified, muted) = (
            self.theme.output_soft(),
            self.theme.ink(),
            self.theme.status_verified(),
            self.theme.muted(),
        );
        let preview = if copy_payload.trim().is_empty() {
            quote_payload.text.as_str()
        } else {
            copy_payload.as_str()
        };
        let copy_label = Self::contextual_action_label(
            self.t(if is_copied {
                "chat.copied"
            } else {
                "chat.copy_reply"
            }),
            preview,
        );
        let copy_icon = if is_copied {
            theme::icons::check().size(px(13.))
        } else {
            theme::icons::copy().size(px(13.))
        };
        let quote_label =
            Self::contextual_action_label(self.t("chat.quote_reply"), preview);
        let hover_fg = if is_copied { verified } else { ink };
        let is_user_bubble =
            quote_payload.role == crate::quote::QuoteRole::User;
        let save_mid = quote_payload.source_message_id.clone();
        let save_label = Self::contextual_action_label(
            self.t("chat.save_as_memory"),
            preview,
        );
        let (bar_sel, copy_sel, quote_sel) = match quote_payload.role {
            crate::quote::QuoteRole::User => {
                ("chat-user-action-bar", "chat-user-copy", "chat-user-quote")
            }
            crate::quote::QuoteRole::Assistant => (
                "chat-final-action-bar",
                "chat-copy-reply",
                "chat-quote-reply",
            ),
        };
        let make_btn = |id: (&'static str, u64),
                        sel: &'static str,
                        label: String,
                        fg: gpui::Rgba,
                        hfg: gpui::Rgba| {
            theme::interactive(id, label, &self.theme)
                .debug_selector(move || sel.to_owned())
                .size(px(24.))
                .rounded(self.theme.radius_control())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(fg)
                .hover(move |s| s.bg(soft).text_color(hfg))
        };
        div()
            .debug_selector(move || bar_sel.to_owned())
            .w_full()
            .h(px(26.))
            .flex()
            .items_center()
            .gap(px(4.))
            .when(align_end, |bar| bar.justify_end().pr(px(4.)))
            // Align the visible copy stroke with the text, keeping the 24px hit area.
            .when(!align_end, |bar| bar.justify_start().ml(px(-7.)))
            .opacity(if visible { 1.0 } else { 0.0 })
            .when(!visible, |bar| {
                bar.group_hover(hover_group, |style| style.opacity(1.0))
            })
            .child(
                make_btn(
                    ("chat-copy-reply", row_id),
                    copy_sel,
                    copy_label,
                    if is_copied { verified } else { muted },
                    hover_fg,
                )
                .child(copy_icon)
                .on_click(cx.listener(
                    move |feed, _, _, cx| {
                        feed.copy_row(row_id, copy_payload.clone(), cx);
                    },
                )),
            )
            .child(
                make_btn(
                    ("chat-quote-reply", row_id),
                    quote_sel,
                    quote_label,
                    muted,
                    ink,
                )
                .child(theme::icons::quote().size(px(13.)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(quote_payload.clone());
                })),
            )
            .when(is_user_bubble, |bar| {
                bar.child(
                    make_btn(
                        ("chat-save-memory", row_id),
                        "chat-save-memory",
                        save_label,
                        muted,
                        ink,
                    )
                    .child(theme::icons::layout_grid().size(px(13.)))
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(SaveMessageAsMemory(save_mid.clone()));
                        },
                    )),
                )
            })
    }

    pub(super) fn history_line(
        &self,
        index: usize,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        let line = &self.lines[index];
        if let Some(bar) = self.section_bars.get(&index) {
            let header = super::section_fold::render_section_bar(
                self.row_ids[index],
                bar,
                &self.fold_labels,
                self.theme,
                cx,
            );
            if !bar.expanded {
                return header;
            }
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(self.theme.space(4.))
                .child(header)
                .child(self.history_line_body(index, line, cx))
                .into_any_element();
        }
        self.history_line_body(index, line, cx)
    }

    fn history_line_body(
        &self,
        index: usize,
        line: &ChatLine,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        if let Some(fold) = self.projection.folds.get(&index).copied() {
            return self.turn_fold_capsule(index, fold, cx);
        }
        let is_nested = self.projection.process_rows.contains(&index)
            || matches!(
                line,
                ChatLine::Reasoning { .. }
                    | ChatLine::ToolCall { .. }
                    | ChatLine::Tool { .. }
                    | ChatLine::ToolResult {
                        is_error: false,
                        ..
                    }
            );
        if is_nested {
            div()
                .w_full()
                .ml(px(8.))
                .pl(self.theme.space(12.))
                .border_l_1()
                .border_color(self.theme.hairline())
                .child(self.chat_line(index, line, cx))
                .into_any_element()
        } else {
            self.chat_line(index, line, cx)
        }
    }

    fn assistant_bubble(
        &self,
        row_id: u64,
        content: impl IntoElement,
        max_width: f32,
        (pad_top, pad_bottom): (f32, f32),
        selector: &'static str,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        let body = div()
            .debug_selector(move || selector.to_owned())
            .flex_shrink(1.)
            .min_w_0()
            .max_w(px(max_width))
            .pt(self.theme.space(pad_top))
            .pb(self.theme.space(pad_bottom))
            .child(content);
        div()
            .max_w_full()
            .min_w_0()
            .flex()
            .child(self.wrap_quote_highlight(row_id, body, cx))
    }

    fn reply_text<'a>(
        &'a self,
        index: usize,
        line: &ChatLine,
        text: &'a str,
    ) -> &'a str {
        let is_process = self.projection.process_rows.contains(&index);
        if is_process || matches!(line, ChatLine::ArtifactText { .. }) {
            text
        } else {
            self.cleaned_replies[index]
                .get_or_init(|| {
                    let cleaned =
                        sanitize_user_facing_bubble(text, &|k| self.t(k));
                    (cleaned != text).then_some(cleaned)
                })
                .as_deref()
                .unwrap_or(text)
        }
    }

    pub(crate) fn streaming_reply(&self) -> Option<u64> {
        let index = self.projection.streaming?;
        let line = self.lines.get(index)?;
        let ChatLine::Assistant { text, .. } = line else {
            return None;
        };
        (matches!(self.history.status, flowy_agent::TurnStatus::Running)
            && !self.projection.process_rows.contains(&index)
            && !self.projection.ack_rows.contains(&index)
            && !self.reply_text(index, line, text).trim().is_empty())
        .then(|| self.row_ids[index])
    }

    /// The stream cursor may disappear between packets. Only inspect the
    /// current turn, excluding queued follow-ups and private process rows.
    pub(crate) fn foreground_wait(&self, action: Option<&str>) -> bool {
        if self
            .projection
            .fold_meta
            .values()
            .any(|m| m.live && m.progress.owns_action())
        {
            return false;
        }
        if self.window_has_newer || self.streaming_reply().is_some() {
            return false;
        }
        let end = self
            .lines
            .len()
            .saturating_sub(self.history.pending_user_rows);
        for (index, line) in self.lines[..end].iter().enumerate().rev() {
            match line {
                ChatLine::User { .. } => {
                    let phase = self
                        .user_turn_ordinals
                        .get(&index)
                        .and_then(|turn| self.turn_question_statuses.get(turn));
                    return phase.is_none_or(|statuses| {
                        statuses.iter().all(|q| {
                            matches!(
                                q.phase,
                                flowy_agent::QuestionTurnPhase::Processing
                            )
                        })
                    });
                }
                ChatLine::Assistant { text, .. }
                    if !self.projection.process_rows.contains(&index)
                        && !self.projection.ack_rows.contains(&index)
                        && !self
                            .reply_text(index, line, text)
                            .trim()
                            .is_empty() =>
                {
                    // A confirmed new tool stage may follow a public paragraph.
                    return action.is_some_and(|key| {
                        !matches!(
                            key,
                            "chat.thinking"
                                | "chat.reply_writing"
                                | "chat.question_processing"
                        )
                    });
                }
                _ => {}
            }
        }
        true
    }

    pub(crate) fn active_tool_stage(&self) -> Option<&'static str> {
        self.projection
            .fold_meta
            .values()
            .find(|meta| meta.live)
            .and_then(|meta| meta.active_step.as_deref())
            .and_then(crate::composer_state::wait_action)
    }

    fn reply_actions_ready(&self, index: usize) -> bool {
        let turn_is_live = self.history.status.is_busy()
            && self.lines[index + 1..]
                .iter()
                .all(|l| !matches!(l, ChatLine::User { .. }));
        !turn_is_live
            && self.projection.streaming != Some(index)
            && !self.projection.ack_rows.contains(&index)
            && !self.projection.process_rows.contains(&index)
    }

    fn reply_actions(
        &self,
        index: usize,
        display_text: &str,
        assistant_message_id: Option<&str>,
        hover_group: SharedString,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let quote =
            build_quote_from_assistant_line(display_text, assistant_message_id);
        let bar = self.bubble_action_bar(
            self.row_ids[index],
            hover_group,
            display_text.to_owned(),
            QuoteMessage::from_active_quote(quote),
            false,
            cx,
        );
        let row_id = self.row_ids[index];
        if let Some((id, at)) = self.finished_reply
            && id == row_id
            && at.elapsed() < crate::motion::FAST
            && self.effective_motion_policy(cx) != theme::MotionPolicy::Reduced
        {
            use gpui::AnimationExt;
            return div()
                .w_full()
                .child(bar)
                .with_animation(
                    ("reply-ready", row_id),
                    gpui::Animation::new(crate::motion::FAST),
                    gpui::Styled::opacity,
                )
                .into_any_element();
        }
        bar.into_any_element()
    }

    // Keep each file in its own focusable list row. Only the last file
    // carries the actions of the reply immediately preceding the files.
    fn attached_reply(
        &self,
        index: usize,
    ) -> Option<(usize, &str, Option<&str>)> {
        if matches!(self.lines.get(index + 1), Some(ChatLine::Artifact { .. }))
        {
            return None;
        }
        let reply = self.lines[..index]
            .iter()
            .rposition(|line| !matches!(line, ChatLine::Artifact { .. }))?;
        let line = &self.lines[reply];
        let (text, id) = match line {
            ChatLine::Assistant { text, message_id } => {
                (text, message_id.as_deref())
            }
            ChatLine::ArtifactText { text }
            | ChatLine::AutomationResult { text, meta: None } => (text, None),
            _ => return None,
        };
        let body = self.reply_text(reply, line, text);
        (self.reply_actions_ready(reply) && !body.trim().is_empty())
            .then_some((reply, body, id))
    }

    fn assistant_row(
        &self,
        index: usize,
        line: &ChatLine,
        text: &str,
        assistant_message_id: Option<&str>,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let row_id = self.row_ids[index];
        let is_streaming = self.projection.streaming == Some(index)
            && self.history.status.is_busy();
        let is_ack = self.projection.ack_rows.contains(&index);
        let is_process = self.projection.process_rows.contains(&index);
        let display_text = self.reply_text(index, line, text);
        if display_text.trim().is_empty() && (!is_process || is_streaming) {
            return div()
                .id(("chat-assistant", row_id))
                .w_full()
                .into_any_element();
        }
        let list = self.list.clone();
        let markdown_body = super::assistant_body(
            gpui::ElementId::NamedInteger(
                format!("chat-body-{}", self.session).into(),
                row_id,
            ),
            display_text,
            is_streaming,
            (!is_ack && !is_process).then(|| list.clone()),
            self.theme,
            &self.i18n,
            move |delta| list.scroll_by(delta),
        );
        if is_process {
            return div()
                .id(("chat-assistant", row_id))
                .w_full()
                .py(self.theme.space(2.))
                .flex()
                .flex_col()
                .child(markdown_body)
                .into_any_element();
        }
        if is_ack {
            return div()
                .id(("chat-assistant", row_id))
                .w_full()
                .py(self.theme.space(4.))
                .flex()
                .flex_col()
                .items_start()
                .child(self.assistant_bubble(
                    row_id,
                    markdown_body,
                    580.,
                    (10., 10.),
                    "chat-ack-bubble",
                    cx,
                ))
                .into_any_element();
        }
        // The list already provides 4px on either side of the row boundary.
        let follows_summary = index.checked_sub(1).is_some_and(|prev| {
            self.projection
                .folds
                .get(&prev)
                .is_some_and(|fold| !fold.expanded)
        });
        let hover_group = SharedString::from(format!("msg-hover-{row_id}"));
        let has_files = matches!(
            self.lines.get(index + 1),
            Some(ChatLine::Artifact { .. })
        );
        let show_actions = self.reply_actions_ready(index) && !has_files;
        let live = self.streaming_reply() == Some(row_id);
        let markdown_body = div()
            .relative()
            .w_full()
            .min_w_0()
            .child(markdown_body)
            .when(live, |body| {
                body.child(
                    div()
                        .debug_selector(|| "chat-stream-tail".to_owned())
                        .absolute()
                        .bottom(-self.theme.space(8.))
                        .left_0()
                        .size(px(5.))
                        .rounded_full()
                        .bg(self.theme.accent()),
                )
            });
        div()
            .id(("chat-assistant", row_id))
            .when(show_actions, |row| row.group(hover_group.clone()))
            // The action bar is in another list row, outside this hover group.
            .when(has_files, |row| row.on_hover(cx.listener(move |feed, hovered: &bool, _, cx| {
                if *hovered || feed.hovered_attachment_reply == Some(row_id) {
                    feed.hovered_attachment_reply = hovered.then_some(row_id);
                    cx.notify();
                }
            })))
            .w_full()
            .when(!follows_summary, |row| row.pt(self.theme.space(2.)))
            .pb(self.theme.space(6.))
            .flex()
            .flex_col()
            .items_start()
            .child(self.assistant_bubble(
                row_id,
                markdown_body,
                640.,
                (
                    if follows_summary { 0. } else { 8. },
                    if show_actions || live { 8. } else { 12. },
                ),
                "chat-final-bubble",
                cx,
            ))
            .when(live && !has_files, |col| col.child(div().h(px(26.)).flex_none()))
            .when(show_actions, |col| {
                col.child(self.reply_actions(
                    index,
                    display_text,
                    assistant_message_id,
                    hover_group,
                    cx,
                ))
            })
            .into_any_element()
    }

    pub(super) fn chat_line(
        &self,
        index: usize,
        line: &ChatLine,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        match line {
            ChatLine::User {
                text,
                message_id,
                submission,
            } => self.user_bubble(
                index,
                text,
                message_id.as_deref(),
                submission.as_deref(),
                cx,
            ),
            ChatLine::Assistant { text, message_id } => {
                self.assistant_row(index, line, text, message_id.as_deref(), cx)
            }
            ChatLine::AutomationResult { text, meta } => {
                if let Some(meta) = meta.as_deref() {
                    self.automation_result_card(index, text, meta, cx)
                } else {
                    self.assistant_row(index, line, text, None, cx)
                }
            }
            ChatLine::ArtifactText { text } => {
                self.assistant_row(index, line, text, None, cx)
            }
            ChatLine::Reasoning {
                text,
                duration_secs,
                live,
            } => self
                .reasoning_block(index, text, *duration_secs, *live, cx)
                .into_any_element(),
            ChatLine::ToolCall {
                name,
                target,
                running,
                ..
            } => self
                .tool_call_block(index, name, target, *running, cx)
                .into_any_element(),
            ChatLine::Tool { text } => self
                .tool_output_block(index, text, false, "chat-tool-legacy", cx)
                .into_any_element(),
            ChatLine::ToolResult { text, is_error, .. } => {
                let label = if *is_error {
                    crate::pending_card::sanitize_public_error_summary(
                        text,
                        &|k| self.t(k),
                    )
                } else {
                    tool_result_display_label(text, &|k| self.t(k))
                };
                self.tool_output_block(
                    index,
                    &label,
                    *is_error,
                    "chat-tool-result",
                    cx,
                )
                .into_any_element()
            }
            ChatLine::Status { text } => {
                let label = if is_known_i18n_key(text) {
                    self.t(text)
                } else if is_suspension_token(text.trim()) {
                    sanitize_user_facing_bubble(text, &|k| self.t(k))
                } else {
                    crate::pending_card::sanitize_public_error_summary(
                        text,
                        &|k| self.t(k),
                    )
                };
                div()
                    .id(("chat-status", self.row_ids[index]))
                    .debug_selector(|| "chat-status-row".to_owned())
                    .role(gpui::Role::Status)
                    .aria_label(label.clone())
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .text_sm()
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(label))
                    .into_any_element()
            }
            ChatLine::Reminder { title, text } => div()
                .id(("chat-reminder", self.row_ids[index]))
                .w_full()
                .min_w_0()
                .px(self.theme.space(16.))
                .py(self.theme.space(10.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(self.theme.accent().opacity(0.3))
                .bg(self.theme.card())
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_sm()
                        .text_color(self.theme.accent())
                        .child(crate::selectable::label(format!("⏰ {title}"))),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(crate::selectable::label(text.clone())),
                )
                .into_any_element(),
            ChatLine::TaskReceipt { task_id, goal } => {
                let id = task_id.clone();
                theme::Button::new(
                    ("chat-task-receipt", self.row_ids[index]),
                    self.i18n.tf("chat.task_receipt", &[("goal", goal)]),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(OpenTask(id.clone()));
                }))
                .into_any_element()
            }
            ChatLine::FileChange {
                path,
                change,
                added,
                removed,
                binary,
            } => self
                .file_change_row(
                    index, path, change, *added, *removed, *binary, cx,
                )
                .into_any_element(),
            ChatLine::FileChanges { files } => {
                self.file_changes_row(index, files, cx).into_any_element()
            }
            ChatLine::Artifact { artifact_id } => {
                let card = self.artifact_card(index, artifact_id, cx);
                let Some((reply, text, id)) = self.attached_reply(index) else {
                    return card.into_any_element();
                };
                let group = SharedString::from(format!(
                    "msg-hover-{}",
                    self.row_ids[reply]
                ));
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(self.theme.space(8.))
                    .group(group.clone())
                    .child(card)
                    .child(self.reply_actions(reply, text, id, group, cx))
                    .into_any_element()
            }
            ChatLine::Verification {
                report_id,
                artifact_path,
                artifact_hash,
                ok,
                issues,
                semantic_hint,
                override_used,
                provenance_warnings,
                source_session_id,
            } => self.verification_card(
                index,
                source_session_id.as_deref(),
                report_id,
                artifact_path,
                artifact_hash,
                *ok,
                issues,
                semantic_hint.as_deref(),
                *override_used,
                provenance_warnings,
                cx,
            ),
        }
    }
}

fn is_suspension_token(trimmed: &str) -> bool {
    trimmed.starts_with("USER_CHOICE_REQUIRED:")
        || trimmed.starts_with("TOOL_APPROVAL_REQUIRED:")
}
