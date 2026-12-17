//! Stateless native `ModalShell` renderers for Memory Detail + Read-only History,
//! Stacked Forget Confirmation (default focus on Cancel), and Stacked Unsaved-Draft
//! Discard Confirmation modals.

use flowy_memory::{
    MemoryCategory, MemoryHistoryEntry, MemoryItem, MemoryStatus,
    MemoryUsageOutcome,
};
use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, ClickEvent, Div, Entity, FocusHandle, FontWeight, Window,
    div, prelude::*, px,
};

use super::controller::LocalMemoryController;
use super::state::{
    HistoryLoadState, UsageLoadState, category_label, format_timestamp_ms,
    scope_label_for_item, usage_outcome_label,
};
use crate::app::personalization::profile_view::field_label;
use crate::i18n::I18n;

/// Renders the Memory Detail modal (`ActiveDialog::MemoryDetail`).
pub(in crate::app::personalization) fn render_memory_detail_modal(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let Some(detail) = ctrl.detail.as_ref() else {
        return div().into_any_element();
    };
    let title = detail.item.as_ref().map_or_else(
        || i18n.t("memory.detail_title"),
        |item| item.title.clone(),
    );

    let mut body = div().w_full().min_w_0().flex().flex_col().gap(px(14.));
    if let Some(err_key) = detail.error {
        body = body.child(
            ui::Notice::new("memory-detail-error", i18n.t(err_key))
                .error()
                .bordered()
                .aria_label(i18n.t(err_key)),
        );
    }

    if detail.loading && detail.item.is_none() {
        body = body.child(ui::loading_status(
            "memory-detail-loading",
            i18n.t("memory.loading"),
            &theme,
        ));
    } else if detail.not_found {
        body = body.child(
            ui::Notice::new(
                "memory-detail-not-found",
                i18n.t("memory.detail_not_found"),
            )
            .bordered()
            .aria_label(i18n.t("memory.detail_not_found")),
        );
    } else if let Some(item) = detail.item.as_ref() {
        body = body
            .child(render_detail_item_content(
                controller,
                item,
                detail.source_excerpt.as_deref(),
                detail.subject_archived,
                &detail.history,
                &ctrl.matters,
                i18n,
                theme,
            ))
            .child(ui::h_divider())
            .child(render_usage_section(
                controller,
                &detail.usage,
                i18n,
                theme,
            ));
    }

    let close_target = controller.clone();
    let mut shell = ui::ModalShell::new("memory-detail-dialog", title.clone())
        .layer_id("memory-detail-layer")
        .size(ui::ModalSize::Medium)
        .height(px(560.))
        .title(title)
        .close_button(i18n.t("ui.close"), move |_, _, cx| {
            close_target.update(cx, LocalMemoryController::close_detail);
        })
        .scroll_a11y_label(i18n.t("a11y.scroll_memory_detail"))
        .body(body);

    if let Some(item) = detail.item.as_ref() {
        let forget_target = controller.clone();
        let mut leading = div().flex().items_center().gap(px(8.)).child(
            ui::Button::new(
                "memory-detail-forget",
                i18n.t("memory.action_forget"),
            )
            .danger()
            .size(ui::ControlSize::Medium)
            .min_width(px(72.))
            .disabled(detail.status_busy)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                forget_target
                    .update(cx, LocalMemoryController::open_forget_confirm);
            }),
        );
        if !detail.subject_archived {
            let status_target = controller.clone();
            let status_key = match item.status {
                MemoryStatus::Active => "memory.action_pause",
                MemoryStatus::Muted => "memory.action_resume",
            };
            leading = leading.child(
                ui::Button::new(
                    "memory-detail-toggle-status",
                    i18n.t(status_key),
                )
                .secondary()
                .size(ui::ControlSize::Medium)
                .loading(detail.status_busy)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    status_target.update(
                        cx,
                        LocalMemoryController::toggle_detail_item_status,
                    );
                }),
            );
        }
        shell = shell.footer_leading(leading);

        if !detail.subject_archived {
            let edit_target = controller.clone();
            shell = shell.footer(
                ui::Button::new(
                    "memory-detail-edit",
                    i18n.t("memory.action_edit"),
                )
                .primary()
                .size(ui::ControlSize::Medium)
                .min_width(px(72.))
                .disabled(detail.status_busy)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    edit_target.update(
                        cx,
                        LocalMemoryController::open_edit_item_from_detail,
                    );
                }),
            );
        }
    }

    #[cfg(test)]
    let shell = shell.debug_selector("memory-detail-dialog-bounds");
    shell.render(&theme, ui_ctx, cx)
}

#[expect(
    clippy::too_many_arguments,
    reason = "stateless detail content builder renders item body, optional read-only source excerpt, and history"
)]
fn render_detail_item_content(
    controller: &Entity<LocalMemoryController>,
    item: &MemoryItem,
    source_excerpt: Option<&str>,
    subject_archived: bool,
    history: &HistoryLoadState,
    matters: &[flowy_memory::MemorySubject],
    i18n: &I18n,
    theme: ResolvedTheme,
) -> Div {
    let scope_text = scope_label_for_item(
        item.subject_kind,
        &item.subject_name,
        item.matter_id.as_deref(),
        matters,
        i18n,
    );
    let cat_text = category_label(item.category, i18n);
    let cat_pill = match item.category {
        MemoryCategory::Redline => ui::StatusPill::new(cat_text).danger(),
        MemoryCategory::Preference => ui::StatusPill::new(cat_text).active(),
        MemoryCategory::Fact | MemoryCategory::Note => {
            ui::StatusPill::new(cat_text)
        }
    }
    .compact()
    .theme(theme);

    let updated = format_timestamp_ms(item.updated_at_ms);
    let rev = item.row_rev.to_string();
    let mut meta = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .font(ui::ui_font())
        .text_size(theme.helper_size())
        .line_height(theme.helper_size() * 1.4)
        .text_color(theme.muted())
        .child(i18n.t(if source_excerpt.is_some() {
            "memory.source_chat_excerpt"
        } else {
            "memory.source_manual"
        }))
        .child(i18n.tf("memory.detail_version", &[("rev", &rev)]));
    if !updated.is_empty() {
        meta =
            meta.child(i18n.tf("memory.detail_updated", &[("time", &updated)]));
    }

    let pills = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .child(ui::StatusPill::new(scope_text).compact().theme(theme))
        .child(cat_pill)
        .when(item.status == MemoryStatus::Muted, |row| {
            row.child(
                ui::StatusPill::new(i18n.t("memory.paused_badge"))
                    .warning()
                    .compact()
                    .theme(theme),
            )
        })
        .when(subject_archived, |row| {
            row.child(
                ui::StatusPill::new(i18n.t("memory.archived_badge"))
                    .warning()
                    .compact()
                    .theme(theme),
            )
        });

    let body_box = div()
        .id("memory-detail-full-body")
        .w_full()
        .p(px(12.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.soft())
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.multiline_line_height())
        .text_color(theme.ink())
        .whitespace_normal()
        .child(ui::selectable::text(
            "memory-detail-body-text",
            item.body.clone(),
        ));

    let history_section =
        render_history_section(controller, history, i18n, theme);

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(pills)
        .when(subject_archived, |col| {
            col.child(
                ui::Notice::new(
                    "memory-detail-archived-hint",
                    i18n.t("memory.archived_readonly_hint"),
                )
                .bordered()
                .aria_label(i18n.t("memory.archived_readonly_hint")),
            )
        })
        .child(body_box)
        .when_some(source_excerpt, |col, excerpt| {
            col.child(
                div()
                    .id("memory-detail-source-excerpt")
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field_label(
                        theme,
                        i18n.t("memory.detail_source_excerpt_heading"),
                    ))
                    .child(
                        div()
                            .w_full()
                            .p(px(10.))
                            .rounded(theme.radius_card())
                            .border_1()
                            .border_color(theme.hairline())
                            .bg(theme.card())
                            .font(ui::ui_font())
                            .text_size(theme.helper_size())
                            .line_height(theme.multiline_line_height())
                            .text_color(theme.muted())
                            .whitespace_normal()
                            .child(ui::selectable::text(
                                "memory-detail-source-excerpt-text",
                                excerpt.to_owned(),
                            )),
                    ),
            )
        })
        .child(meta)
        .child(ui::h_divider())
        .child(history_section)
}

fn render_history_section(
    controller: &Entity<LocalMemoryController>,
    history: &HistoryLoadState,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> Div {
    let expanded = !matches!(history, HistoryLoadState::Collapsed);
    let label = match history {
        HistoryLoadState::Loaded(entries) => {
            let count = entries.len().to_string();
            i18n.tf("memory.history_heading_count", &[("count", &count)])
        }
        _ => i18n.t("memory.history_heading"),
    };
    let toggle_target = controller.clone();
    let toggle = ui::disclosure(
        "memory-history-toggle",
        label,
        expanded,
        &theme,
        move |_, _, cx| {
            toggle_target
                .update(cx, LocalMemoryController::toggle_detail_history);
        },
    )
    .py(px(4.))
    .font(ui::ui_font())
    .text_size(theme.body_size())
    .line_height(theme.control_line_height())
    .font_weight(FontWeight::MEDIUM)
    .text_color(theme.ink());

    let mut section =
        div().w_full().flex().flex_col().gap(px(8.)).child(toggle);
    match history {
        HistoryLoadState::Collapsed => {}
        HistoryLoadState::Loading => {
            section = section.child(ui::loading_status(
                "memory-history-loading",
                i18n.t("memory.history_loading"),
                &theme,
            ));
        }
        HistoryLoadState::Error => {
            section = section.child(
                ui::Notice::new(
                    "memory-history-error",
                    i18n.t("memory.history_error"),
                )
                .error()
                .bordered(),
            );
        }
        HistoryLoadState::Loaded(entries) if entries.is_empty() => {
            section = section.child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .line_height(theme.helper_size() * 1.4)
                    .text_color(theme.muted())
                    .child(i18n.t("memory.history_empty")),
            );
        }
        HistoryLoadState::Loaded(entries) => {
            for entry in entries {
                section = section
                    .child(render_history_entry_card(entry, i18n, theme));
            }
        }
    }
    section
}

fn render_history_entry_card(
    entry: &MemoryHistoryEntry,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> Div {
    let rev = entry.row_rev.to_string();
    let changed = format_timestamp_ms(entry.changed_at_ms);
    let cat_text = category_label(entry.prev_category, i18n);

    div()
        .w_full()
        .p(px(10.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.card())
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            ui::StatusPill::new(
                                i18n.t("memory.history_then_label"),
                            )
                            .compact()
                            .theme(theme),
                        )
                        .child(
                            div()
                                .font(ui::ui_font())
                                .text_size(theme.helper_size())
                                .line_height(theme.helper_size() * 1.4)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted())
                                .child(i18n.tf(
                                    "memory.detail_version",
                                    &[("rev", &rev)],
                                )),
                        )
                        .child(
                            ui::StatusPill::new(cat_text)
                                .compact()
                                .theme(theme),
                        ),
                )
                .when(!changed.is_empty(), |row| {
                    row.child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.helper_size())
                            .line_height(theme.helper_size() * 1.4)
                            .text_color(theme.muted())
                            .child(changed),
                    )
                }),
        )
        .child(
            div()
                .font(ui::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.control_line_height())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .whitespace_normal()
                .child(entry.prev_title.clone()),
        )
        .child(
            div()
                .font(ui::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.multiline_line_height())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(entry.prev_body.clone()),
        )
}

fn render_usage_section(
    controller: &Entity<LocalMemoryController>,
    usage: &UsageLoadState,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> Div {
    let expanded = !matches!(usage, UsageLoadState::Collapsed);
    let label = match usage {
        UsageLoadState::Loaded(entries) => {
            let count = entries.len().to_string();
            i18n.tf("memory.usage_heading_count", &[("count", &count)])
        }
        _ => i18n.t("memory.usage_heading"),
    };
    let toggle_target = controller.clone();
    let toggle = ui::disclosure(
        "memory-usage-toggle",
        label,
        expanded,
        &theme,
        move |_, _, cx| {
            toggle_target
                .update(cx, LocalMemoryController::toggle_detail_usage);
        },
    )
    .py(px(4.))
    .font(ui::ui_font())
    .text_size(theme.body_size())
    .line_height(theme.control_line_height())
    .font_weight(FontWeight::MEDIUM)
    .text_color(theme.ink());

    let mut section =
        div().w_full().flex().flex_col().gap(px(8.)).child(toggle);
    match usage {
        UsageLoadState::Collapsed => {}
        UsageLoadState::Loading => {
            section = section.child(ui::loading_status(
                "memory-usage-loading",
                i18n.t("memory.usage_loading"),
                &theme,
            ));
        }
        UsageLoadState::Error => {
            section = section.child(
                ui::Notice::new(
                    "memory-usage-error",
                    i18n.t("memory.usage_error"),
                )
                .error()
                .bordered(),
            );
        }
        UsageLoadState::Loaded(entries) if entries.is_empty() => {
            section = section.child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .line_height(theme.helper_size() * 1.4)
                    .text_color(theme.muted())
                    .child(i18n.t("memory.usage_empty")),
            );
        }
        UsageLoadState::Loaded(entries) => {
            for record in entries {
                let outcome_text = usage_outcome_label(record.outcome, i18n);
                let pill = match record.outcome {
                    MemoryUsageOutcome::Answered => {
                        ui::StatusPill::new(outcome_text).active()
                    }
                    MemoryUsageOutcome::Rejected => {
                        ui::StatusPill::new(outcome_text).danger()
                    }
                    MemoryUsageOutcome::Unknown => {
                        ui::StatusPill::new(outcome_text).warning()
                    }
                    MemoryUsageOutcome::NotSent => {
                        ui::StatusPill::new(outcome_text)
                    }
                }
                .compact()
                .theme(theme);
                let ts = format_timestamp_ms(record.created_at_ms);
                let chars: Vec<char> = record.turn_id.chars().collect();
                let short_turn: String = chars
                    .get(chars.len().saturating_sub(8)..)
                    .unwrap_or(&chars)
                    .iter()
                    .collect();
                section = section.child(
                    div()
                        .w_full()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(theme.radius_control())
                        .border_1()
                        .border_color(theme.hairline())
                        .bg(theme.card())
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(pill)
                                .child(
                                    div()
                                        .font(ui::ui_font())
                                        .text_size(theme.caption_size())
                                        .text_color(theme.muted())
                                        .child(short_turn),
                                ),
                        )
                        .when(!ts.is_empty(), |row| {
                            row.child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .child(ts),
                            )
                        }),
                );
            }
        }
    }
    section
}

/// Renders the stacked Forget Confirmation modal with default focus on Cancel.
pub(in crate::app::personalization) fn render_memory_forget_confirm_modal(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let Some(forget) = ctrl.forget.as_ref() else {
        return div().into_any_element();
    };
    let cancel_focus = ctrl.forget_cancel_focus.clone();
    let title = i18n.t("memory.forget_confirm_title");
    let busy = forget.busy;

    let mut body = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .when(!forget.title.is_empty(), |col| {
            col.child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.body_size())
                    .line_height(theme.control_line_height())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.ink())
                    .whitespace_normal()
                    .child(forget.title.clone()),
            )
        })
        .child(
            div()
                .font(ui::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.multiline_line_height())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(i18n.t(if forget.has_source_excerpt {
                    "memory.forget_confirm_body_with_excerpt"
                } else {
                    "memory.forget_confirm_body"
                })),
        );
    if let Some(err_key) = forget.error {
        body = body.child(
            ui::Notice::new("memory-forget-error", i18n.t(err_key))
                .error()
                .bordered()
                .aria_label(i18n.t(err_key)),
        );
    }

    let cancel_target = controller.clone();
    let confirm_target = controller.clone();
    // Omit header close button so `Cancel` is the very first tab-stop inside
    // the modal and deterministically receives initial focus via OverlayHost.
    let shell =
        ui::ModalShell::new("memory-forget-confirm-dialog", title.clone())
            .layer_id("memory-forget-confirm-layer")
            .stacked(true)
            .size(ui::ModalSize::Compact)
            .scrollable(false)
            .title(title)
            .body(body)
            .footer_leading(focusable_secondary_button(
                "cancel-memory-forget",
                i18n.t("more.cancel"),
                &cancel_focus,
                busy,
                theme,
                move |_, _, cx| {
                    cx.stop_propagation();
                    cancel_target.update(
                        cx,
                        LocalMemoryController::cancel_forget_confirm,
                    );
                },
            ))
            .footer(
                ui::Button::new(
                    "confirm-memory-forget",
                    i18n.t("memory.forget_confirm_action"),
                )
                .danger()
                .min_width(px(72.))
                .loading(busy)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    confirm_target
                        .update(cx, LocalMemoryController::confirm_forget);
                }),
            );

    #[cfg(test)]
    let shell = shell.debug_selector("memory-forget-confirm-bounds");
    shell.render(&theme, ui_ctx, cx)
}

/// Renders the stacked Unsaved-Changes Discard confirmation modal.
pub(in crate::app::personalization) fn render_memory_discard_confirm_modal(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
) -> AnyElement {
    let keep_focus = controller.read(cx).discard_keep_focus.clone();
    let title = i18n.t("memory.discard_title");
    let body = div()
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.multiline_line_height())
        .text_color(theme.muted())
        .whitespace_normal()
        .child(i18n.t("memory.discard_body"));
    let keep_target = controller.clone();
    let discard_target = controller.clone();

    let shell =
        ui::ModalShell::new("memory-discard-confirm-dialog", title.clone())
            .layer_id("memory-discard-confirm-layer")
            .stacked(true)
            .size(ui::ModalSize::Compact)
            .scrollable(false)
            .title(title)
            .body(body)
            .footer_leading(focusable_secondary_button(
                "cancel-memory-discard",
                i18n.t("memory.discard_keep"),
                &keep_focus,
                false,
                theme,
                move |_, _, cx| {
                    cx.stop_propagation();
                    keep_target.update(
                        cx,
                        LocalMemoryController::cancel_discard_confirm,
                    );
                },
            ))
            .footer(
                ui::Button::new(
                    "confirm-memory-discard",
                    i18n.t("memory.discard_confirm"),
                )
                .danger()
                .min_width(px(72.))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    discard_target.update(
                        cx,
                        LocalMemoryController::confirm_discard_draft,
                    );
                }),
            );

    #[cfg(test)]
    let shell = shell.debug_selector("memory-discard-confirm-bounds");
    shell.render(&theme, ui_ctx, cx)
}

/// Secondary button built on `flowy_ui::button` with an explicit `FocusHandle`
/// so confirmation modals can bind and assert deterministic default focus on Cancel.
fn focusable_secondary_button(
    id: &'static str,
    label: String,
    focus: &FocusHandle,
    disabled: bool,
    theme: ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> ui::InteractiveDiv {
    let colors = theme.control_colors(ui::ControlVariant::Secondary);
    let hover = colors.hover;
    let hover_border = colors.hover_border;
    ui::button(id, label.clone(), disabled, &theme, on_click)
        .track_focus(focus)
        .tab_stop(!disabled)
        .h(theme.control_height(ui::ControlSize::Medium))
        .min_w(px(72.))
        .px(theme.control_padding(ui::ControlSize::Medium))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(colors.border)
        .bg(colors.background)
        .text_color(colors.foreground)
        .text_size(theme.control_text_size(ui::ControlSize::Medium))
        .line_height(theme.control_line_height_for(ui::ControlSize::Medium))
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, move |el| {
            el.hover(move |s| s.bg(hover).border_color(hover_border))
        })
        .child(label)
}

pub(super) fn char_count_text(i18n: &I18n, value: &str, max: usize) -> String {
    let count = value.chars().count().to_string();
    let max_str = max.to_string();
    i18n.tf("more.count", &[("count", &count), ("max", &max_str)])
}

pub(super) fn counter_copy(theme: ResolvedTheme, text: String) -> Div {
    let helper_size = theme.helper_size();
    div()
        .font(ui::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .text_color(theme.muted())
        .child(text)
}
