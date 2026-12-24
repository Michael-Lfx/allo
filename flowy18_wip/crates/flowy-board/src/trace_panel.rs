//! Shared redacted Trace filter re-export, `WorkContractProgress` checklist,
//! and `ReceiptState` visual helpers shared by the Progress Board and Drawer.

use flowy_agent::{ReceiptState, SubmissionOutcome};
use flowy_i18n::I18n;
use flowy_studio_ports::WorkContractProgress;
use flowy_ui as theme;
use gpui::{AnyElement, FontWeight, div, prelude::*, px};

pub use flowy_studio_ports::TraceFilter;

/// Resolves `(color, label, is_active)` visuals for one queue [`ReceiptState`].
#[must_use]
pub fn receipt_state_visual(
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    state: ReceiptState,
) -> (gpui::Rgba, String, bool) {
    match state {
        ReceiptState::Queued => {
            (theme.muted(), i18n.t("chat.bg_task_queued"), false)
        }
        ReceiptState::Running => {
            (theme.status_active(), i18n.t("chat.bg_task_running"), true)
        }
        ReceiptState::Retrying => (
            theme.status_attention(),
            i18n.t("board.receipt_retrying"),
            true,
        ),
        ReceiptState::Dead => {
            (theme.danger(), i18n.t("board.receipt_dead"), false)
        }
        ReceiptState::Quarantined => (
            theme.status_attention(),
            i18n.t("board.receipt_quarantined"),
            false,
        ),
        ReceiptState::Cancelled => {
            (theme.muted(), i18n.t("board.receipt_cancelled"), false)
        }
        ReceiptState::Completed => (
            theme.status_verified(),
            i18n.t("chat.status_completed"),
            false,
        ),
    }
}

/// Renders a compact contract-progress checklist card for one child Work.
#[must_use]
pub fn contract_progress_checklist(
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    progress: &WorkContractProgress,
) -> AnyElement {
    let total = progress
        .required_labels
        .len()
        .max(progress.delivered_count + progress.missing_items.len());
    let summary = i18n.tf(
        "board.contract_progress",
        &[
            ("done", &progress.delivered_count.to_string()),
            ("total", &total.to_string()),
        ],
    );
    let outcome_color = match &progress.outcome {
        Some(SubmissionOutcome::Completed) => theme.status_verified(),
        Some(SubmissionOutcome::Partial { .. }) => theme.status_attention(),
        Some(SubmissionOutcome::Failed { .. }) => theme.danger(),
        Some(SubmissionOutcome::Aborted) | None => theme.muted(),
    };
    let mut missing_pool: Vec<String> = progress
        .missing_items
        .iter()
        .map(|item| item.trim().to_ascii_lowercase())
        .collect();
    let checklist_rows: Vec<(String, bool, bool)> =
        if progress.required_labels.is_empty() {
            Vec::new()
        } else {
            let settled_known = progress.outcome.is_some()
                || progress.delivered_count > 0
                || !progress.missing_items.is_empty();
            progress
                .required_labels
                .iter()
                .map(|label| {
                    let norm = label.trim().to_ascii_lowercase();
                    let is_missing = if let Some(pos) = missing_pool
                        .iter()
                        .position(|candidate| *candidate == norm)
                    {
                        missing_pool.remove(pos);
                        true
                    } else {
                        false
                    };
                    let verified = !is_missing && settled_known;
                    (label.clone(), verified, is_missing)
                })
                .collect()
        };
    let remaining_missing: Vec<String> = progress
        .missing_items
        .iter()
        .filter(|item| {
            let norm = item.trim().to_ascii_lowercase();
            missing_pool.contains(&norm)
        })
        .cloned()
        .collect();
    let missing_line = (!remaining_missing.is_empty()).then(|| {
        i18n.tf(
            "board.contract_missing",
            &[("items", &remaining_missing.join(", "))],
        )
    });
    div()
        .w_full()
        .p(theme.space(8.))
        .rounded(theme.radius_control())
        .bg(theme.soft().opacity(0.6))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.space(6.))
                .text_size(theme.caption_size())
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(outcome_color)
                        .child(theme::selectable::label(summary)),
                )
                .when_some(progress.contract_revision, |row, rev| {
                    row.child(
                        div()
                            .text_color(theme.muted())
                            .child(contract_rev_label(i18n, rev)),
                    )
                }),
        )
        .when(!checklist_rows.is_empty(), |col| {
            let mut items =
                div().w_full().flex().flex_col().gap(px(3.)).pt(px(2.));
            for (row_ix, (label, verified, is_missing)) in
                checklist_rows.into_iter().enumerate()
            {
                let (icon, color) = if is_missing {
                    (theme::icons::circle_alert(), theme.status_attention())
                } else if verified {
                    (theme::icons::check(), theme.status_verified())
                } else {
                    (theme::icons::clock(), theme.muted())
                };
                items = items.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(theme.caption_size())
                        .child(icon.flex_none().size(px(12.)).text_color(color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_color(if is_missing {
                                    theme.status_attention()
                                } else {
                                    theme.ink()
                                })
                                .child(theme::selectable::text(
                                    ("trace-check", row_ix),
                                    label,
                                )),
                        ),
                );
            }
            col.child(items)
        })
        .when_some(missing_line, |col, text| {
            col.child(
                div()
                    .text_size(theme.caption_size())
                    .text_color(theme.status_attention())
                    .whitespace_normal()
                    .child(theme::selectable::label(text)),
            )
        })
        .into_any_element()
}

fn contract_rev_label(i18n: &I18n, rev: u32) -> String {
    const KEY: &str = "board.contract_rev";
    let rev_str = rev.to_string();
    let localized = i18n.tf(KEY, &[("rev", &rev_str)]);
    if localized == KEY {
        format!("rev {rev}")
    } else {
        localized
    }
}
