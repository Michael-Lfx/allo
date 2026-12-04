//! Collapsible reasoning, tool-call, and tool-output blocks in the message feed.

use flowy_ui as theme;
use gpui::{
    Animation, AnimationExt, Context, FontWeight, SharedString, div,
    prelude::*, px,
};

use super::ChatFeed;

pub fn tool_result_display_label(
    text: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with("USER_CHOICE_REQUIRED:") {
        t("chat.status_waiting_for_user")
    } else if trimmed.starts_with("TOOL_APPROVAL_REQUIRED:") {
        t("board.state_needs_approval")
    } else if trimmed.starts_with("chat.")
        || trimmed.starts_with("notice.")
        || trimmed.starts_with("board.")
    {
        t(trimmed)
    } else {
        crate::ports::redact_trace_text(
            &flowy_agent::sanitize_user_facing_text(text),
        )
    }
}

/// Compact single-line snippet of the opening line of a tool output.
fn head_line_preview(text: &str, max_chars: usize) -> (String, bool) {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let Some(first) = lines.next() else {
        return (String::new(), false);
    };
    let has_more_lines = lines.next().is_some();
    let collapsed: String =
        first.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    let truncated = chars.next().is_some() || has_more_lines;
    if truncated {
        (format!("{head}\u{2026}"), true)
    } else {
        (head, false)
    }
}

fn sanitize_public_tool_target(name: &str, target: &str) -> Option<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower_name = name.trim().to_ascii_lowercase();
    if matches!(
        lower_name.as_str(),
        "powershell" | "bash" | "shell" | "curl"
    ) {
        // Hide raw shell commands/flags in public chat; only show clean URLs if any.
        let urls: Vec<&str> = trimmed
            .split_whitespace()
            .filter(|tok| {
                tok.starts_with("https://") || tok.starts_with("http://")
            })
            .map(|tok| {
                tok.trim_matches(|ch: char| {
                    matches!(ch, '\'' | '"' | ',' | ';')
                })
            })
            .filter(|tok| !tok.is_empty())
            .collect();
        if urls.is_empty() {
            return None;
        }
        return Some(crate::ports::redact_trace_text(&urls.join(" ")));
    }
    let base = if trimmed.contains("sessions/workspaces/w-")
        || trimmed.contains("sessions\\workspaces\\w-")
    {
        flowy_agent::sanitize_user_facing_text(&crate::ports::display_path_str(
            trimmed,
        ))
    } else {
        flowy_agent::sanitize_user_facing_text(trimmed)
    };
    let cleaned = crate::ports::redact_trace_text(base.trim());
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

impl ChatFeed {
    pub(super) fn reasoning_block(
        &self,
        index: usize,
        text: &str,
        duration_secs: u64,
        live: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let row_id = self.row_ids[index];
        let expanded = self.expanded_rows.contains(&row_id);
        let has_body = !text.trim().is_empty();
        let glimpse = (!expanded)
            .then(|| crate::history::last_line_snippet(text, 56))
            .flatten();
        let animate_pulse =
            crate::motion::travel_scale(self.theme.motion_policy()) > 0.0;
        let title = if live {
            self.t("chat.reasoning_live")
        } else {
            let duration = self.format_duration_secs(duration_secs);
            self.tf("chat.thought_for", &[("duration", &duration)])
        };
        let leading = if live {
            let row = div()
                .flex_none()
                .flex()
                .items_center()
                .gap(self.theme.space(6.))
                .child(
                    theme::icons::loader_circle()
                        .size(px(12.))
                        .text_color(self.theme.status_active())
                        .spinning(self.theme.motion_policy()),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(title.clone())),
                );
            if animate_pulse {
                row.with_animation(
                    ("reasoning-live", row_id),
                    Animation::new(crate::motion::PULSE)
                        .repeat()
                        .with_easing(crate::motion::pulsing_sine()),
                    |el, delta| el.opacity(0.45f32.mul_add(-delta, 1.0)),
                )
                .into_any_element()
            } else {
                row.into_any_element()
            }
        } else {
            div()
                .flex_none()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(self.theme.muted())
                .child(crate::selectable::label(title.clone()))
                .into_any_element()
        };
        let mut block = div()
            .id(("chat-reasoning", row_id))
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(4.))
            .child(
                // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
                // `Action::Expand`, which breaks Windows UIA button clicks.
                theme::interactive(
                    ("chat-reasoning-toggle", row_id),
                    title,
                    &self.theme,
                )
                .w_full()
                .min_w_0()
                .min_h(self.theme.control_height(theme::ControlSize::Small))
                .px(self.theme.space(6.))
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .rounded(self.theme.radius_control())
                .when(has_body, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.bg(self.theme.soft()))
                })
                .when(has_body, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .child(if expanded {
                                theme::icons::chevron_down().size(px(12.))
                            } else {
                                theme::icons::chevron_right().size(px(12.))
                            }),
                    )
                })
                .child(leading)
                .when_some(glimpse, |row, snippet| {
                    row.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(self.theme.muted().opacity(0.75))
                            .child(crate::selectable::label(snippet)),
                    )
                })
                .on_click(cx.listener(
                    move |feed, _, _, cx| {
                        if has_body {
                            feed.toggle_detail(row_id, cx);
                        }
                    },
                )),
            );
        if expanded && has_body {
            let content = div()
                .ml(px(8.))
                .pl(self.theme.space(12.))
                .py(self.theme.space(4.))
                .border_l_1()
                .border_color(self.theme.hairline())
                .text_xs()
                .text_color(self.theme.muted())
                .whitespace_normal()
                .child(crate::selectable::label(text.to_owned()));
            block = block.child(self.reveal_collapsible(
                ("reasoning-reveal", row_id),
                row_id,
                content,
                cx,
            ));
        }
        block
    }

    pub(super) fn tool_call_block(
        &self,
        index: usize,
        name: &str,
        target: &str,
        running: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let row_id = self.row_ids[index];
        let public_target = sanitize_public_tool_target(name, target);
        let has_target = public_target.is_some();
        let expanded = has_target && self.expanded_rows.contains(&row_id);
        let stage_key = if target.trim().is_empty() {
            crate::pending_card::public_tool_stage_key(name)
        } else {
            crate::pending_card::public_tool_stage_key(&format!(
                "{name}: {target}"
            ))
            .or_else(|| crate::pending_card::public_tool_stage_key(name))
        };
        let heading = stage_key.map_or_else(
            || {
                if running {
                    self.t("chat.progress_running_task")
                } else {
                    crate::ports::redact_trace_text(
                        flowy_agent::sanitize_user_facing_text(name).trim(),
                    )
                }
            },
            |key| self.t(key),
        );
        let accessible = match public_target.as_deref() {
            Some(tgt) => format!("{heading} {tgt}"),
            None => heading.clone(),
        };
        let status_mark = if running {
            crate::motion::live_dot(
                ("tool-live-dot", row_id),
                self.theme.status_active(),
                self.theme.motion_policy(),
            )
        } else {
            theme::icons::check()
                .size(px(12.))
                .text_color(self.theme.status_verified())
                .into_any_element()
        };
        let detail_target = public_target.clone().unwrap_or_default();
        let mut row = div()
            .id(("chat-tool", row_id))
            .w_full()
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.soft().opacity(0.45))
            .flex()
            .flex_col()
            .child(
                // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
                // `Action::Expand`, which breaks Windows UIA button clicks.
                theme::interactive(
                    ("chat-tool-toggle", row_id),
                    accessible,
                    &self.theme,
                )
                .min_h(self.theme.control_height(theme::ControlSize::Small))
                .px(self.theme.space(10.))
                .rounded(self.theme.radius_control())
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .when(has_target, |el| {
                    el.cursor_pointer()
                        .hover(|style| style.bg(self.theme.soft()))
                })
                .child(status_mark)
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .child(SharedString::from(heading.clone())),
                )
                .when_some(public_target, |el, tgt| {
                    el.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(SharedString::from(tgt)),
                    )
                })
                .when(!has_target, |el| el.child(div().flex_1()))
                .when(has_target, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .child(if expanded {
                                theme::icons::chevron_down().size(px(12.))
                            } else {
                                theme::icons::chevron_right().size(px(12.))
                            }),
                    )
                })
                .on_click(cx.listener(
                    move |feed, _, _, cx| {
                        if has_target {
                            feed.toggle_detail(row_id, cx);
                        }
                    },
                )),
            );
        if expanded {
            let content = div()
                .w_full()
                .flex()
                .flex_col()
                .child(theme::h_divider(&self.theme))
                .child(
                    div()
                        .px(self.theme.space(10.))
                        .pb(self.theme.space(8.))
                        .pt(self.theme.space(4.))
                        .text_xs()
                        .text_color(self.theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::label(format!(
                            "{heading}: {detail_target}"
                        ))),
                );
            row = row.child(self.reveal_collapsible(
                ("tool-reveal", row_id),
                row_id,
                content,
                cx,
            ));
        }
        row
    }

    pub(super) fn tool_output_block(
        &self,
        index: usize,
        text: &str,
        is_error: bool,
        id_prefix: &'static str,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let row_id = self.row_ids[index];
        let in_process_fold = self.projection.process_rows.contains(&index)
            || self.projection.folds.contains_key(&index);
        let safe_text = if is_error {
            crate::pending_card::sanitize_public_error_summary(text, &|k| {
                self.t(k)
            })
        } else {
            crate::ports::redact_trace_text(
                flowy_agent::sanitize_user_facing_text(text).trim(),
            )
        };
        if is_error && !in_process_fold {
            let copied = self.copied_row.is_some_and(|(id, _)| id == row_id);
            let copy_payload = crate::ports::redact_diagnostic_payload(text);
            let turn_ix = self.turn_index_for_row(index);
            let call_id = self.tool_call_id_for_error_row(index);
            let focus = call_id.map_or(
                crate::ports::InspectFocus::Turn(turn_ix),
                crate::ports::InspectFocus::ToolCallId,
            );
            let copy_label = if copied {
                self.t("chat.copied")
            } else {
                self.t("chat.copy_error")
            };
            let inspect_label = self.t("chat.inspect_call_detail");

            return div()
                .id((id_prefix, row_id))
                .debug_selector(|| "chat-tool-error-alert".to_owned())
                .role(gpui::Role::Alert)
                .w_full()
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(self.theme.danger())
                .bg(self.theme.danger_bg())
                .px(self.theme.space(10.))
                .py(self.theme.space(8.))
                .flex()
                .flex_col()
                .gap(self.theme.space(6.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(self.theme.space(8.))
                        .child(
                            theme::icons::circle_alert()
                                .flex_none()
                                .mt(px(1.))
                                .size(px(14.))
                                .text_color(self.theme.danger()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(self.theme.danger())
                                .whitespace_normal()
                                .child(crate::selectable::text(
                                    ("tool-err-txt", row_id),
                                    safe_text,
                                )),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "chat-tool-error-actions".to_owned())
                        .pl(px(22.))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(self.theme.space(6.))
                        .child(
                            div()
                                .debug_selector(|| {
                                    "chat-tool-error-copy".to_owned()
                                })
                                .child(
                                    theme::Button::new(
                                        ("chat-tool-error-copy", row_id),
                                        copy_label,
                                    )
                                    .variant(theme::ControlVariant::Secondary)
                                    .size(theme::ControlSize::Small)
                                    .icon(if copied {
                                        theme::icons::check().size(px(12.))
                                    } else {
                                        theme::icons::copy().size(px(12.))
                                    })
                                    .render(
                                        &self.theme,
                                        cx.listener(move |feed, _, _, cx| {
                                            feed.copy_row(
                                                row_id,
                                                copy_payload.clone(),
                                                cx,
                                            );
                                        }),
                                    ),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| {
                                    "chat-tool-error-inspect".to_owned()
                                })
                                .child(
                                    theme::Button::new(
                                        ("chat-tool-error-inspect", row_id),
                                        inspect_label,
                                    )
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .render(
                                        &self.theme,
                                        cx.listener(move |_, _, _, cx| {
                                            cx.emit(
                                                crate::ports::InspectRequest::Diagnostics {
                                                    session_id: None,
                                                    sub_view: crate::ports::DiagnosticsSubView::Calls,
                                                    filter: Some(
                                                        crate::ports::TraceFilter::WarnAndError,
                                                    ),
                                                    focus: Some(focus.clone()),
                                                },
                                            );
                                        }),
                                    ),
                                ),
                        ),
                )
                .into_any_element();
        }
        let (preview, expandable) = head_line_preview(&safe_text, 72);
        let expanded = expandable && self.expanded_rows.contains(&row_id);
        let display_preview = if preview.is_empty() {
            safe_text.trim().to_owned()
        } else {
            preview
        };
        let mut block = div()
            .id((id_prefix, row_id))
            .w_full()
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.soft().opacity(0.3))
            .flex()
            .flex_col()
            .child(
                // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
                // `Action::Expand`, which breaks Windows UIA button clicks.
                theme::interactive(
                    ("chat-tool-out-toggle", row_id),
                    display_preview.clone(),
                    &self.theme,
                )
                .w_full()
                .min_w_0()
                .min_h(self.theme.control_height(theme::ControlSize::Small))
                .px(self.theme.space(10.))
                .rounded(self.theme.radius_control())
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .when(expandable, |row| {
                    row.cursor_pointer()
                        .hover(|style| style.bg(self.theme.soft()))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(crate::selectable::label(display_preview)),
                )
                .when(expandable, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .child(if expanded {
                                theme::icons::chevron_down().size(px(12.))
                            } else {
                                theme::icons::chevron_right().size(px(12.))
                            }),
                    )
                })
                .on_click(cx.listener(
                    move |feed, _, _, cx| {
                        if expandable {
                            feed.toggle_detail(row_id, cx);
                        }
                    },
                )),
            );
        if expanded {
            let content = div()
                .w_full()
                .flex()
                .flex_col()
                .child(theme::h_divider(&self.theme))
                .child(
                    div()
                        .px(self.theme.space(10.))
                        .pb(self.theme.space(8.))
                        .pt(self.theme.space(4.))
                        .text_xs()
                        .text_color(self.theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::label(safe_text)),
                );
            block = block.child(self.reveal_collapsible(
                ("tool-out-reveal", row_id),
                row_id,
                content,
                cx,
            ));
        }
        block.into_any_element()
    }

    pub(super) fn turn_fold_capsule(
        &self,
        index: usize,
        fold: crate::history::Fold,
        line: &flowy_agent::ChatLine,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        let row_id = self.row_ids[index];
        let meta = self.projection.fold_meta.get(&index);
        let key = if fold.expanded {
            "history.hide_work"
        } else {
            "history.show_work"
        };
        let accessible_title = self.t(key);
        let show = !fold.expanded;
        let is_live = meta.is_some_and(|m| m.live);
        let policy = self.effective_motion_policy(cx);

        let summary_text = meta.map_or_else(
            || accessible_title.clone(),
            |m| {
                let count = m.step_count.max(1).to_string();
                if m.live {
                    self.tf("chat.steps_live_summary", &[("count", &count)])
                } else {
                    self.tf("chat.steps_done_summary", &[("count", &count)])
                }
            },
        );
        let active_glimpse = meta
            .filter(|_| !fold.expanded)
            .and_then(|m| m.active_step.as_deref())
            .and_then(|raw| {
                crate::pending_card::sanitize_public_progress_segment(
                    raw,
                    &|k| self.t(k),
                )
            });

        let leading_indicator = if is_live {
            crate::motion::live_dot(
                ("turn-fold-live-dot", row_id),
                self.theme.status_active(),
                policy,
            )
        } else {
            theme::icons::check()
                .size(px(12.))
                .text_color(self.theme.status_verified())
                .into_any_element()
        };

        // A plain button keeps the standard invoke path (pointer, keyboard and
        // UIA click all land on the same handler); an expanded a11y state would
        // turn the node into a menu button whose invoke is never delivered.
        let capsule = theme::interactive(
            ("turn-fold", row_id),
            accessible_title,
            &self.theme,
        )
        .debug_selector(|| "chat-turn-fold".to_owned())
        .max_w_full()
        .px(self.theme.space(10.))
        .py(px(5.))
        .rounded(self.theme.radius_pill())
        .border_1()
        .border_color(if is_live {
            self.theme.status_active().opacity(0.35)
        } else {
            self.theme.control_border()
        })
        .bg(if is_live {
            self.theme.status_active_bg()
        } else {
            self.theme.soft().opacity(0.55)
        })
        .flex()
        .items_center()
        .gap(self.theme.space(6.))
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .child(leading_indicator)
        .child(
            div()
                .flex_none()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_live {
                    self.theme.ink()
                } else {
                    self.theme.muted()
                })
                .child(summary_text),
        )
        .when_some(active_glimpse, |row, glimpse| {
            row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_xs()
                    .text_color(self.theme.muted().opacity(0.8))
                    .child(crate::selectable::label(format!(
                        "\u{00b7} {glimpse}"
                    ))),
            )
        })
        .child(div().flex_none().text_color(self.theme.muted()).child(
            if fold.expanded {
                theme::icons::chevron_down().size(px(12.))
            } else {
                theme::icons::chevron_right().size(px(12.))
            },
        ))
        .on_click(cx.listener(move |feed, _, _, cx| {
            feed.set_turn_expanded(fold.key, show, cx);
        }));

        let turn_ix = self.turn_index_for_row(index);
        let inspect_label = self.t("chat.inspect_in_drawer");
        let inspect_btn = theme::interactive(
            ("turn-fold-inspect", row_id),
            inspect_label.clone(),
            &self.theme,
        )
        .debug_selector(|| "chat-turn-fold-inspect".to_owned())
        .flex_none()
        .px(px(8.))
        .py(px(4.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()).text_color(self.theme.ink()))
        .flex()
        .items_center()
        .gap(px(3.))
        .text_xs()
        .text_color(self.theme.muted())
        .child(inspect_label)
        .child(theme::icons::chevron_right().size(px(11.)))
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(crate::ports::InspectRequest::Diagnostics {
                session_id: None,
                sub_view: crate::ports::DiagnosticsSubView::Calls,
                filter: None,
                focus: Some(crate::ports::InspectFocus::Turn(turn_ix)),
            });
        }));

        div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .gap(self.theme.space(6.))
            .child(
                div()
                    .max_w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.))
                    .child(capsule)
                    .child(inspect_btn),
            )
            .when(fold.expanded, |col| {
                let body = div()
                    .w_full()
                    .ml(px(8.))
                    .pl(self.theme.space(12.))
                    .border_l_1()
                    .border_color(self.theme.hairline())
                    .child(self.chat_line(index, line, cx));
                col.child(crate::motion::auto_height_reveal(
                    ("turn-fold-reveal", row_id),
                    0.0,
                    policy,
                    body,
                ))
            })
            .into_any_element()
    }
}
