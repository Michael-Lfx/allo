//! Folded internal substeps group rendered inside the main-stage Work view.
//! Shows only goal, conclusion, and error per step without exposing nested
//! subagent chats as separate threads.

use std::collections::HashSet;
use std::sync::Arc;

use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{AnyElement, FontWeight, SharedString, div, prelude::*, px};

use super::{WorkStageAction, WorkStageActionHandler};
use crate::ports::execution_steps::{StepItem, StepKind, StepTurnGroup};

pub fn render_folded_substeps(
    turn_ix: usize,
    group: &StepTurnGroup,
    expanded_substeps: &HashSet<String>,
    i18n: &I18n,
    theme: theme::ResolvedTheme,
    on_action: &WorkStageActionHandler,
) -> AnyElement {
    let key = format!("turn-{turn_ix}");
    let expanded = expanded_substeps.contains(&key);
    let count_str = group.steps.len().to_string();
    let summary = i18n.tf(
        "work_stage.substeps_summary",
        &[("count", count_str.as_str())],
    );
    let toggle_key = key;
    let on_toggle = Arc::clone(on_action);

    let mut card = div()
        .id(("work-substeps-group", turn_ix as u64))
        .debug_selector(|| "work-substeps-group".to_owned())
        .w_full()
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.soft().opacity(0.35))
        .flex()
        .flex_col()
        .child(
            theme::interactive(
                SharedString::from(format!("work-substeps-toggle-{turn_ix}")),
                summary.clone(),
                &theme,
            )
            .w_full()
            .px(theme.space(10.))
            .py(px(6.))
            .rounded(theme.radius_control())
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg()))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if group.has_error {
                        theme.danger()
                    } else {
                        theme.muted()
                    })
                    .child(summary),
            )
            .child(if expanded {
                theme::icons::chevron_up()
                    .size(px(12.))
                    .text_color(theme.muted())
            } else {
                theme::icons::chevron_down()
                    .size(px(12.))
                    .text_color(theme.muted())
            })
            .on_click(move |_, window, cx| {
                on_toggle(
                    WorkStageAction::ToggleSubstep(toggle_key.clone()),
                    window,
                    cx,
                );
            }),
        );

    if expanded {
        let mut body = div()
            .w_full()
            .px(theme.space(10.))
            .pb(theme.space(8.))
            .flex()
            .flex_col()
            .gap(px(6.));
        for (step_ix, step) in group.steps.iter().enumerate() {
            body = body.child(render_substep_summary(
                turn_ix, step_ix, step, i18n, theme,
            ));
        }
        card = card.child(body);
    }

    card.into_any_element()
}

fn render_substep_summary(
    turn_ix: usize,
    step_ix: usize,
    step: &StepItem,
    i18n: &I18n,
    theme: theme::ResolvedTheme,
) -> AnyElement {
    let (goal, conclusion, error): (String, Option<String>, Option<String>) =
        match &step.kind {
            StepKind::ToolCall {
                name,
                target,
                result,
                ..
            } => {
                let g = if target.trim().is_empty() {
                    name.clone()
                } else {
                    format!("{name}: {}", crate::ports::clip_label(target, 72))
                };
                match result {
                    Some((true, err)) => {
                        (g, None, Some(crate::ports::redact_trace_text(err)))
                    }
                    Some((false, out)) => (
                        g,
                        Some(crate::ports::clip_label(
                            &crate::ports::redact_trace_text(out),
                            120,
                        )),
                        None,
                    ),
                    None => (g, None, None),
                }
            }
            StepKind::Thinking { text, .. } => (
                i18n.t("drawer.step_thinking"),
                Some(crate::ports::clip_label(
                    &crate::ports::redact_trace_text(text),
                    120,
                )),
                None,
            ),
            StepKind::Verification {
                ok,
                artifact_path,
                issues,
                ..
            } => {
                let g = crate::ports::basename(artifact_path);
                let detail = issues
                    .first()
                    .map(|issue| {
                        let msg = if issue.field.trim().is_empty() {
                            issue.code.clone()
                        } else {
                            format!("{}: {}", issue.code, issue.field)
                        };
                        crate::ports::redact_trace_text(&msg)
                    })
                    .filter(|s| !s.trim().is_empty());
                if *ok {
                    (
                        g,
                        Some(
                            detail.unwrap_or_else(|| {
                                i18n.t("verify.card.passed")
                            }),
                        ),
                        None,
                    )
                } else {
                    (
                        g,
                        None,
                        Some(
                            detail.unwrap_or_else(|| {
                                i18n.t("verify.card.failed")
                            }),
                        ),
                    )
                }
            }
            StepKind::FileChanges { files } => {
                let names: Vec<String> = files
                    .iter()
                    .take(3)
                    .map(|f| crate::ports::basename(&f.path))
                    .collect();
                let label = if names.is_empty() {
                    i18n.t("drawer.section_deliverables")
                } else {
                    names.join(", ")
                };
                (i18n.t("drawer.section_deliverables"), Some(label), None)
            }
            StepKind::LegacyTool { text } | StepKind::Status { text } => (
                crate::ports::clip_label(
                    &crate::ports::redact_trace_text(text),
                    100,
                ),
                None,
                None,
            ),
            StepKind::Artifact { artifact_id } => (
                i18n.t("drawer.section_deliverables"),
                Some(artifact_id.clone()),
                None,
            ),
            StepKind::ToolResult { is_error, text } => {
                let clean = crate::ports::clip_label(
                    &crate::ports::redact_trace_text(text),
                    120,
                );
                if *is_error {
                    (i18n.t("drawer.step_tool_output"), None, Some(clean))
                } else {
                    (i18n.t("drawer.step_tool_output"), Some(clean), None)
                }
            }
        };

    div()
        .id((
            "work-substep-row",
            ((turn_ix as u64) << 16) | step_ix as u64,
        ))
        .w_full()
        .p(theme.space(8.))
        .rounded(theme.radius_control())
        .bg(theme.card())
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .whitespace_normal()
                .child(format!(
                    "{}: {goal}",
                    i18n.t("work_stage.substep_goal")
                )),
        )
        .when_some(conclusion, |row, res| {
            row.child(
                div()
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .whitespace_normal()
                    .child(format!(
                        "{}: {res}",
                        i18n.t("work_stage.substep_conclusion")
                    )),
            )
        })
        .when_some(error, |row, err| {
            row.child(
                div()
                    .text_size(theme.caption_size())
                    .text_color(theme.danger())
                    .whitespace_normal()
                    .child(format!(
                        "{}: {err}",
                        i18n.t("work_stage.substep_error")
                    )),
            )
        })
        .into_any_element()
}
