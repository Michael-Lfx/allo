//! Per-step row dispatch and rendering (thinking, tool call, tool result,
//! legacy tool, status, file changes, and artifact rows) hosted on
//! [`WorkbenchDrawer`].

use flowy_agent::FileEntry;
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};

use super::turn_group::VerificationStepCard;
use super::{
    ExpandableStepRow, STEP_DETAIL_MAX_CHARS, STEP_SNIPPET_CHARS,
    StepDetailSlot, StepItem, StepKind, bounded_redacted_text,
};
use crate::drawer::shell_view::effective_motion_policy;
use crate::drawer::workbench::WorkbenchDrawer;

impl WorkbenchDrawer {
    pub(super) fn render_step_item(
        &self,
        step: StepItem,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let item_id = step.id;
        let expanded = self.steps_drawer.expanded_items.contains(&item_id);
        let mount_detail =
            self.should_mount_step_item_detail(&item_id, expanded, policy);
        let copied = self
            .steps_drawer
            .copied
            .as_ref()
            .is_some_and(|(id, _)| id == &item_id);

        match step.kind {
            StepKind::Thinking {
                duration_secs,
                live,
                text,
            } => {
                let heading = if duration_secs > 0 {
                    format!(
                        "{} | {}s",
                        self.t("drawer.step_thinking"),
                        duration_secs
                    )
                } else {
                    self.t("drawer.step_thinking")
                };
                let can_expand = !text.trim().is_empty();
                let snippet = if can_expand && !expanded {
                    crate::quote::truncate_quote_excerpt(
                        &crate::ports::redact_trace_text(&text),
                        STEP_SNIPPET_CHARS,
                    )
                } else {
                    String::new()
                };
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        &text,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                self.render_expandable_step_shell(
                    ExpandableStepRow {
                        item_id,
                        icon: theme::icons::sparkles().size(px(13.)),
                        accent_color: if live {
                            self.theme.status_active()
                        } else {
                            self.theme.muted()
                        },
                        title: heading,
                        subtitle: snippet,
                        detail,
                        fix_prompt: None,
                        expanded,
                        copied,
                        policy,
                    },
                    cx,
                )
            }
            StepKind::ToolCall {
                name,
                target,
                call_id: _,
                running,
                result,
            } => {
                let redacted_name = crate::ports::redact_trace_text(&name);
                let redacted_target = crate::ports::redact_trace_text(&target);
                let is_error = result.as_ref().is_some_and(|(err, _)| *err);
                let (icon, color) = if running {
                    (
                        theme::icons::loader_circle()
                            .size(px(13.))
                            .spinning(policy),
                        self.theme.status_active(),
                    )
                } else if is_error {
                    (
                        theme::icons::circle_alert().size(px(13.)),
                        self.theme.danger(),
                    )
                } else {
                    (theme::icons::workflow().size(px(13.)), self.theme.ink())
                };
                let title = if redacted_target.is_empty() {
                    redacted_name.clone()
                } else {
                    format!(
                        "{redacted_name} | {}",
                        crate::ports::clip_label(&redacted_target, 32)
                    )
                };
                let has_output = result
                    .as_ref()
                    .is_some_and(|(_, output)| !output.trim().is_empty());
                let can_expand = has_output || !redacted_target.is_empty();
                let subtitle = if can_expand && expanded {
                    String::new()
                } else {
                    match &result {
                        Some((true, output)) => {
                            let text =
                                Self::localize_step_text_with(output, &|key| {
                                    self.t(key)
                                });
                            let snippet = crate::quote::truncate_quote_excerpt(
                                &text,
                                STEP_SNIPPET_CHARS,
                            );
                            if snippet.is_empty() {
                                self.t("chat.status_error")
                            } else {
                                snippet
                            }
                        }
                        Some((false, output)) => {
                            let text =
                                Self::localize_step_text_with(output, &|key| {
                                    self.t(key)
                                });
                            crate::quote::truncate_quote_excerpt(
                                &text,
                                STEP_SNIPPET_CHARS,
                            )
                        }
                        None if running => self.t("chat.status_running"),
                        None => String::new(),
                    }
                };
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    let raw_detail = result
                        .as_ref()
                        .map(|(_, output)| output.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map_or_else(
                            || redacted_target.clone(),
                            |s| {
                                Self::localize_step_text_with(s, &|k| self.t(k))
                            },
                        );
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        &raw_detail,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                let fix_summary = (mount_detail && can_expand && is_error)
                    .then(|| {
                        let msg =
                            result.as_ref().map_or("", |(_, out)| out.as_str());
                        let localized_msg =
                            Self::localize_step_text_with(msg, &|key| {
                                self.t(key)
                            });
                        bounded_redacted_text(
                            &format!("{redacted_name}: {localized_msg}"),
                            240,
                        )
                    });
                self.render_expandable_step_shell(
                    ExpandableStepRow {
                        item_id,
                        icon,
                        accent_color: color,
                        title,
                        subtitle,
                        detail,
                        fix_prompt: fix_summary.map(|s| (s, None)),
                        expanded,
                        copied,
                        policy,
                    },
                    cx,
                )
            }
            StepKind::ToolResult { text, is_error } => {
                let can_expand = !text.trim().is_empty();
                let title = if is_error {
                    self.t("chat.status_error")
                } else {
                    self.t("drawer.step_tool_output")
                };
                let localized = (can_expand && (mount_detail || !expanded))
                    .then(|| {
                        Self::localize_step_text_with(&text, &|key| self.t(key))
                    });
                let snippet = if expanded {
                    String::new()
                } else {
                    localized.as_deref().map_or_else(String::new, |s| {
                        crate::quote::truncate_quote_excerpt(
                            s,
                            STEP_SNIPPET_CHARS,
                        )
                    })
                };
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    let body = localized.as_deref().unwrap_or("");
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        body,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                let fix_prompt =
                    (mount_detail && can_expand && is_error).then(|| {
                        let body = localized.as_deref().unwrap_or("");
                        (bounded_redacted_text(body, 240), None)
                    });
                self.render_expandable_step_shell(
                    ExpandableStepRow {
                        item_id,
                        icon: if is_error {
                            theme::icons::circle_alert().size(px(13.))
                        } else {
                            theme::icons::check().size(px(13.))
                        },
                        accent_color: if is_error {
                            self.theme.danger()
                        } else {
                            self.theme.status_verified()
                        },
                        title,
                        subtitle: snippet,
                        detail,
                        fix_prompt,
                        expanded,
                        copied,
                        policy,
                    },
                    cx,
                )
            }
            StepKind::LegacyTool { text } => {
                let redacted = crate::ports::redact_trace_text(&text);
                let title = crate::ports::clip_label(&redacted, 48);
                let can_expand = redacted.chars().count() > 48;
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        &text,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                self.render_expandable_step_shell(
                    ExpandableStepRow {
                        item_id,
                        icon: theme::icons::workflow().size(px(13.)),
                        accent_color: self.theme.muted(),
                        title,
                        subtitle: String::new(),
                        detail,
                        fix_prompt: None,
                        expanded,
                        copied,
                        policy,
                    },
                    cx,
                )
            }
            StepKind::Status { text } => {
                self.render_status_step(&item_id, &text)
            }
            StepKind::FileChanges { files } => {
                self.render_file_changes_step(&item_id, &files, cx)
            }
            StepKind::Verification {
                report_id,
                artifact_path,
                ok,
                override_used,
                issues,
            } => self.render_verification_step(
                &item_id,
                VerificationStepCard {
                    report_id,
                    artifact_path,
                    ok,
                    override_used,
                    issues,
                },
                cx,
            ),
            StepKind::Artifact { artifact_id } => {
                self.render_artifact_step(&item_id, artifact_id, cx)
            }
        }
    }

    fn render_status_step(&self, item_id: &str, text: &str) -> AnyElement {
        let title = Self::localize_step_text_with(text, &|key| self.t(key));
        div()
            .id(SharedString::from(format!("step-{item_id}")))
            .w_full()
            .px(self.theme.space(8.))
            .py(px(5.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft().opacity(0.45))
            .flex()
            .items_center()
            .gap(self.theme.space(6.))
            .child(
                theme::icons::info()
                    .flex_none()
                    .size(px(12.))
                    .text_color(self.theme.muted()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(title)),
            )
            .into_any_element()
    }

    fn render_file_changes_step(
        &self,
        item_id: &str,
        files: &[FileEntry],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let label = self
            .tf("chat.file_changes", &[("count", &files.len().to_string())]);
        let mut chips = div().w_full().flex().flex_wrap().gap(px(4.));
        for (ix, file) in files.iter().enumerate() {
            let name = crate::ports::basename(&file.path);
            let target_path = file.path.clone();
            let failed = self.feed.read(cx).is_path_failed(&file.path);
            chips = chips.child(
                theme::interactive(
                    SharedString::from(format!("step-file-{item_id}-{ix}")),
                    SharedString::from(format!(
                        "{} | {name}",
                        self.t("chat.deliverables")
                    )),
                    &self.theme,
                )
                .px(px(6.))
                .py(px(2.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if failed {
                    self.theme.status_attention()
                } else {
                    self.theme.hairline()
                })
                .bg(self.theme.card())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(px(4.))
                .text_xs()
                .text_color(if failed {
                    self.theme.status_attention()
                } else {
                    self.theme.ink()
                })
                .child(
                    theme::icons::file_text()
                        .size(px(11.))
                        .text_color(self.theme.muted()),
                )
                .child(name)
                .on_click(cx.listener(
                    move |drawer, _, _, cx| {
                        drawer.open_step_file_in_deliverables(&target_path, cx);
                    },
                )),
            );
        }
        div()
            .id(SharedString::from(format!("step-{item_id}")))
            .w_full()
            .p(self.theme.space(8.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft().opacity(0.45))
            .flex()
            .flex_col()
            .gap(self.theme.space(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(6.))
                    .child(
                        theme::icons::file_text()
                            .flex_none()
                            .size(px(13.))
                            .text_color(self.theme.ink()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(label)),
                    ),
            )
            .child(chips)
            .into_any_element()
    }

    fn render_artifact_step(
        &self,
        item_id: &str,
        artifact_id: String,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let title = self
            .feed
            .read(cx)
            .artifact_title(&artifact_id)
            .unwrap_or_else(|| crate::ports::short_id(&artifact_id));
        let aid = artifact_id;
        theme::interactive(
            SharedString::from(format!("step-art-{item_id}")),
            SharedString::from(title.clone()),
            &self.theme,
        )
        .w_full()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .bg(self.theme.soft().opacity(0.45))
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(self.theme.space(6.))
        .child(
            theme::icons::library()
                .flex_none()
                .size(px(13.))
                .text_color(self.theme.ink()),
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
                .child(crate::selectable::label(title)),
        )
        .child(
            theme::icons::arrow_up_right()
                .flex_none()
                .size(px(12.))
                .text_color(self.theme.muted()),
        )
        .on_click(cx.listener(move |_drawer, _, _, cx| {
            cx.emit(crate::drawer::DrawerEvent::PreviewArtifact(aid.clone()));
        }))
        .into_any_element()
    }
}
