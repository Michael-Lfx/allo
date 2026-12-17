//! Stateless native `ModalShell` for Add / Edit Memory Item (including draft-preserving
//! version-conflict resolution and global-contact confirmation) and anchored scope pickers.

use flowy_memory::{
    MAX_ITEM_BODY_CHARS, MAX_ITEM_TITLE_CHARS, MAX_SOURCE_EXCERPT_CHARS,
    MemoryCategory, MemorySubject, SubjectKind,
};
use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{AnyElement, App, Div, Entity, FontWeight, div, prelude::*, px};

use super::controller::LocalMemoryController;
use super::detail_modal::{char_count_text, counter_copy};
use super::picker_menu::format_subject_option_label;
use super::state::{
    ConflictLatestState, ConflictResolutionState, MemoryEditorMode,
    MemoryEditorState, MemoryEditorTargetKind, MemoryFormError, MemoryPicker,
    category_label, disambiguated_matter_name_by_id, scope_label_for_item,
};
use crate::app::personalization::controller::insert_line_break;
use crate::app::personalization::profile_view::field_label;
use crate::i18n::I18n;

/// Renders the Add / Edit Memory Item modal (`ActiveDialog::MemoryEditor`).
pub(in crate::app::personalization) fn render_memory_editor_modal(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let Some(editor) = ctrl.editor.as_ref() else {
        return div().into_any_element();
    };
    let title_state = ctrl.item_title.clone();
    let body_state = ctrl.item_body.clone();
    let is_edit = matches!(editor.mode, MemoryEditorMode::Edit { .. });
    let modal_title = i18n.t(if is_edit {
        "memory.editor_edit_title"
    } else {
        "memory.editor_add_title"
    });

    let mut body = div().w_full().min_w_0().flex().flex_col().gap(px(14.));

    if let Some(conflict) = editor.conflict.as_ref() {
        body = body
            .child(render_conflict_banner(controller, conflict, i18n, theme));
    }

    let source_matter_unavailable = editor
        .chat_source
        .as_ref()
        .is_some_and(|src| src.source_matter_unavailable);
    let display_error = if source_matter_unavailable {
        Some(MemoryFormError::SourceMatterUnavailable)
    } else {
        editor.error
    };
    if let Some(err) = display_error {
        let msg = err.message(i18n);
        body = body.child(
            ui::Notice::new("memory-editor-error", msg.clone())
                .error()
                .bordered()
                .aria_label(msg),
        );
    }

    body = body
        .child(render_owner_field(
            controller,
            editor,
            &ctrl.matters,
            &ctrl.contacts,
            ctrl.picker,
            i18n,
            ui_ctx,
            theme,
        ))
        .child(render_scope_field(
            controller,
            editor,
            &ctrl.matters,
            ctrl.picker,
            i18n,
            ui_ctx,
            theme,
        ))
        .child(render_category_field(
            controller,
            editor.category,
            i18n,
            theme,
        ));

    let title_label = i18n.t("memory.field_title");
    let title_count = char_count_text(
        i18n,
        title_state.read(cx).value().as_str(),
        MAX_ITEM_TITLE_CHARS,
    );
    body = body.child(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(field_label(theme, title_label.clone()))
            .child(
                ui::TextField::new(
                    "memory-item-title",
                    title_label,
                    title_state,
                )
                .placeholder(i18n.t("memory.field_title_placeholder")),
            )
            .child(counter_copy(theme, title_count)),
    );

    let body_label = i18n.t("memory.field_body");
    let body_count = char_count_text(
        i18n,
        body_state.read(cx).value().as_str(),
        MAX_ITEM_BODY_CHARS,
    );
    let newline_state = body_state.clone();
    body = body.child(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(field_label(theme, body_label.clone()))
            .child(
                ui::TextAreaField::new(
                    "memory-item-body",
                    body_label,
                    body_state,
                )
                .placeholder(i18n.t("memory.field_body_placeholder"))
                .height(px(150.))
                .on_action(
                    move |_: &flowy_studio::SubmitComposer, window, cx| {
                        insert_line_break(&newline_state, window, cx);
                    },
                ),
            )
            .child(counter_copy(theme, body_count)),
    );

    let (close_t, cancel_t, save_t) =
        (controller.clone(), controller.clone(), controller.clone());
    if let Some(src) = editor.chat_source.as_ref() {
        let eligibility = src.check_excerpt_eligible();
        let eligible = eligibility.is_ok();
        let toggle_target = controller.clone();
        let toggle_label = i18n.t("memory.keep_source_excerpt_label");
        let mut excerpt_section = div()
            .id("memory-editor-source-excerpt-section")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(field_label(
                theme,
                i18n.t("memory.field_source_excerpt_readonly"),
            ))
            .child(
                div()
                    .w_full()
                    .p(px(10.))
                    .rounded(theme.radius_card())
                    .border_1()
                    .border_color(theme.hairline())
                    .bg(theme.soft())
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .line_height(theme.multiline_line_height())
                    .text_color(theme.muted())
                    .whitespace_normal()
                    .child(ui::selectable::text(
                        "memory-editor-source-excerpt-text",
                        src.raw_text.clone(),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        ui::Switch::new(
                            "memory-editor-keep-excerpt",
                            toggle_label.clone(),
                            src.keep_source_excerpt,
                        )
                        .disabled(!eligible || editor.saving)
                        .theme(theme)
                        .on_change(
                            move |checked, _, cx| {
                                let value = *checked;
                                toggle_target.update(cx, |c, cx| {
                                    c.set_editor_keep_source_excerpt(value, cx);
                                });
                            },
                        ),
                    )
                    .child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.helper_size())
                            .line_height(theme.helper_size() * 1.4)
                            .text_color(theme.ink())
                            .child(toggle_label),
                    ),
            );
        if let Err(err) = eligibility {
            let hint = match err {
                MemoryFormError::ExcerptTooLong => {
                    let max = MAX_SOURCE_EXCERPT_CHARS.to_string();
                    i18n.tf("memory.excerpt_too_long_hint", &[("max", &max)])
                }
                other => other.message(i18n),
            };
            excerpt_section = excerpt_section.child(counter_copy(theme, hint));
        }
        body = body.child(excerpt_section);
    }
    let save_disabled = editor.conflict.is_some()
        || editor.verifying_scope
        || source_matter_unavailable;
    let shell =
        ui::ModalShell::new("memory-editor-dialog", modal_title.clone())
            .layer_id("memory-editor-layer")
            .size(ui::ModalSize::Medium)
            .height(px(620.))
            .title(modal_title)
            .close_button(i18n.t("ui.close"), move |_, _, cx| {
                close_t.update(
                    cx,
                    LocalMemoryController::request_close_item_editor,
                );
            })
            .scroll_a11y_label(i18n.t("a11y.scroll_memory_editor"))
            .body(body)
            .footer_leading(
                ui::Button::new("cancel-memory-editor", i18n.t("more.cancel"))
                    .secondary()
                    .min_width(px(72.))
                    .disabled(editor.saving)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cancel_t.update(
                            cx,
                            LocalMemoryController::request_close_item_editor,
                        );
                    }),
            )
            .footer(
                ui::Button::new("save-memory-editor", i18n.t("more.save"))
                    .primary()
                    .min_width(px(72.))
                    .disabled(save_disabled)
                    .loading(editor.saving)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        save_t.update(
                            cx,
                            LocalMemoryController::submit_item_editor,
                        );
                    }),
            );

    #[cfg(test)]
    let shell = shell.debug_selector("memory-editor-dialog-bounds");
    shell.render(&theme, ui_ctx, cx)
}

fn render_conflict_banner(
    controller: &Entity<LocalMemoryController>,
    conflict: &ConflictResolutionState,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Stateful<Div> {
    let expected = conflict.expected_rev.to_string();
    let current = conflict.current_rev.to_string();
    let msg = match &conflict.latest {
        ConflictLatestState::Deleted => i18n.t("memory.conflict_deleted"),
        ConflictLatestState::Loading
        | ConflictLatestState::Loaded(_)
        | ConflictLatestState::Error => i18n.tf(
            "memory.conflict_body",
            &[("expected", &expected), ("current", &current)],
        ),
    };
    let mut card = div()
        .id("memory-conflict-panel")
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            ui::Notice::new("memory-conflict-notice", msg)
                .error()
                .bordered()
                .title(i18n.t("memory.conflict_title"))
                .aria_label(i18n.t("memory.conflict_title")),
        );

    match &conflict.latest {
        ConflictLatestState::Loading => {
            card = card.child(ui::loading_status(
                "memory-conflict-loading",
                i18n.t("memory.conflict_loading_latest"),
                &theme,
            ));
        }
        ConflictLatestState::Loaded(latest) => {
            let rev = latest.row_rev.to_string();
            card = card.child(
                div()
                    .w_full()
                    .p(px(10.))
                    .rounded(theme.radius_card())
                    .border_1()
                    .border_color(theme.hairline())
                    .bg(theme.soft())
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.helper_size())
                            .line_height(theme.helper_size() * 1.4)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted())
                            .child(i18n.tf(
                                "memory.conflict_latest_heading",
                                &[("rev", &rev)],
                            )),
                    )
                    .child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.body_size())
                            .line_height(theme.control_line_height())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .whitespace_normal()
                            .child(latest.title.clone()),
                    )
                    .child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.body_size())
                            .line_height(theme.multiline_line_height())
                            .text_color(theme.muted())
                            .whitespace_normal()
                            .child(latest.body.clone()),
                    ),
            );
        }
        ConflictLatestState::Deleted => {
            return card;
        }
        ConflictLatestState::Error => {
            let retry_target = controller.clone();
            card = card.child(
                ui::Notice::new(
                    "memory-conflict-load-error",
                    i18n.t("memory.conflict_load_error"),
                )
                .error()
                .bordered()
                .aria_label(i18n.t("memory.conflict_load_error"))
                .trailing(
                    ui::Button::new(
                        "memory-conflict-retry",
                        i18n.t("memory.retry"),
                    )
                    .secondary()
                    .size(ui::ControlSize::Small)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        retry_target.update(
                            cx,
                            LocalMemoryController::retry_conflict_latest,
                        );
                    }),
                ),
            );
        }
    }

    let actions_ready =
        matches!(conflict.latest, ConflictLatestState::Loaded(_));
    let rebase_target = controller.clone();
    let adopt_target = controller.clone();
    card.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                ui::Button::new(
                    "memory-conflict-rebase",
                    i18n.t("memory.conflict_keep_draft"),
                )
                .secondary()
                .size(ui::ControlSize::Small)
                .disabled(!actions_ready)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    rebase_target.update(
                        cx,
                        LocalMemoryController::rebase_conflict_keep_draft,
                    );
                }),
            )
            .child(
                ui::Button::new(
                    "memory-conflict-adopt",
                    i18n.t("memory.conflict_load_latest"),
                )
                .secondary()
                .size(ui::ControlSize::Small)
                .disabled(!actions_ready)
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    adopt_target.update(
                        cx,
                        LocalMemoryController::adopt_conflict_latest,
                    );
                }),
            ),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "stateless owner field builder renders Create target pickers or Edit read-only summary"
)]
fn render_owner_field(
    controller: &Entity<LocalMemoryController>,
    editor: &MemoryEditorState,
    matters: &[MemorySubject],
    contacts: &[MemorySubject],
    picker: MemoryPicker,
    i18n: &I18n,
    ui_ctx: &UiContext,
    theme: ResolvedTheme,
) -> Div {
    let mut section = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(field_label(theme, i18n.t("memory.field_who")));

    match &editor.mode {
        MemoryEditorMode::Edit {
            subject_kind,
            subject_name,
            ..
        } => {
            let display = match subject_kind {
                SubjectKind::SelfSubject => i18n.t("memory.tab_self"),
                SubjectKind::Matter | SubjectKind::Contact => {
                    subject_name.clone()
                }
            };
            section = section
                .child(readonly_value_box(theme, display))
                .child(counter_copy(theme, i18n.t("memory.edit_scope_locked")));
        }
        MemoryEditorMode::Create => {
            let (allow_self, allow_matter) = match editor.chat_source.as_ref() {
                None => (true, true),
                Some(src) if src.bound_matter_id.is_some() => (false, true),
                Some(_) => (true, false),
            };
            let mut kind_seg =
                ui::SegmentedControl::new("memory-editor-who-kind", &theme);
            if allow_self {
                let t_self = controller.clone();
                kind_seg = kind_seg.option(
                    ui::SegmentedOption::new(
                        "memory-editor-who-self",
                        i18n.t("memory.tab_self"),
                    )
                    .selected(
                        editor.target_kind
                            == MemoryEditorTargetKind::SelfSubject,
                    )
                    .on_click(move |_, _, cx| {
                        t_self.update(cx, |c, cx| {
                            c.set_editor_target_kind(
                                MemoryEditorTargetKind::SelfSubject,
                                cx,
                            );
                        });
                    }),
                );
            }
            if allow_matter {
                let t_matter = controller.clone();
                kind_seg = kind_seg.option(
                    ui::SegmentedOption::new(
                        "memory-editor-who-matter",
                        i18n.t("memory.who_matter"),
                    )
                    .selected(
                        editor.target_kind == MemoryEditorTargetKind::Matter,
                    )
                    .on_click(move |_, _, cx| {
                        t_matter.update(cx, |c, cx| {
                            c.set_editor_target_kind(
                                MemoryEditorTargetKind::Matter,
                                cx,
                            );
                        });
                    }),
                );
            }
            let t_contact = controller.clone();
            kind_seg = kind_seg.option(
                ui::SegmentedOption::new(
                    "memory-editor-who-contact",
                    i18n.t("memory.who_contact"),
                )
                .selected(editor.target_kind == MemoryEditorTargetKind::Contact)
                .on_click(move |_, _, cx| {
                    t_contact.update(cx, |c, cx| {
                        c.set_editor_target_kind(
                            MemoryEditorTargetKind::Contact,
                            cx,
                        );
                    });
                }),
            );
            section = section.child(kind_seg);

            if editor.target_kind == MemoryEditorTargetKind::Matter
                && editor.chat_source.is_some()
            {
                let label = editor
                    .subject_id
                    .as_deref()
                    .and_then(|id| disambiguated_matter_name_by_id(matters, id))
                    .unwrap_or_else(|| {
                        editor.subject_id.clone().unwrap_or_else(|| {
                            i18n.t("memory.scope_matter_only")
                        })
                    });
                section = section.child(readonly_value_box(theme, label));
            } else if matches!(
                editor.target_kind,
                MemoryEditorTargetKind::Matter
                    | MemoryEditorTargetKind::Contact
            ) {
                let pool: Vec<&MemorySubject> =
                    if editor.target_kind == MemoryEditorTargetKind::Matter {
                        matters.iter().filter(|s| !s.archived).collect()
                    } else {
                        contacts.iter().filter(|s| !s.archived).collect()
                    };
                if pool.is_empty() {
                    let empty_key = if editor.target_kind
                        == MemoryEditorTargetKind::Matter
                    {
                        "memory.no_active_matters"
                    } else {
                        "memory.no_active_contacts"
                    };
                    section =
                        section.child(counter_copy(theme, i18n.t(empty_key)));
                } else {
                    let selected_label = editor
                        .subject_id
                        .as_deref()
                        .and_then(|id| pool.iter().find(|s| s.id == id))
                        .map_or_else(
                            || i18n.t("memory.select_subject_placeholder"),
                            |s| format_subject_option_label(s, &pool),
                        );
                    let picker_target = controller.clone();
                    section = section.child(
                        ui::SelectField::new(
                            "memory-editor-subject-select",
                            i18n.t("memory.field_who"),
                            selected_label,
                        )
                        .full_width()
                        .expanded(picker == MemoryPicker::EditorSubject)
                        .anchor("memory-editor-subject-select", ui_ctx)
                        .theme(theme)
                        .on_click(move |_, _, cx| {
                            picker_target.update(cx, |c, cx| {
                                c.toggle_picker(
                                    MemoryPicker::EditorSubject,
                                    cx,
                                );
                            });
                        }),
                    );
                }
            }
        }
    }
    section
}

fn render_scope_field(
    controller: &Entity<LocalMemoryController>,
    editor: &MemoryEditorState,
    matters: &[MemorySubject],
    picker: MemoryPicker,
    i18n: &I18n,
    ui_ctx: &UiContext,
    theme: ResolvedTheme,
) -> Div {
    let mut section = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(field_label(theme, i18n.t("memory.field_scope")));

    match &editor.mode {
        MemoryEditorMode::Edit {
            subject_kind,
            subject_name,
            matter_id,
            ..
        } => {
            let label = scope_label_for_item(
                *subject_kind,
                subject_name,
                matter_id.as_deref(),
                matters,
                i18n,
            );
            section = section.child(readonly_value_box(theme, label));
        }
        MemoryEditorMode::Create => match editor.target_kind {
            MemoryEditorTargetKind::SelfSubject => {
                section = section.child(readonly_value_box(
                    theme,
                    i18n.t("memory.scope_self_global"),
                ));
            }
            MemoryEditorTargetKind::Matter => {
                let label = editor
                    .matter_id
                    .as_deref()
                    .and_then(|id| disambiguated_matter_name_by_id(matters, id))
                    .map_or_else(
                        || i18n.t("memory.scope_matter_only"),
                        |name| {
                            i18n.tf(
                                "memory.scope_matter_named",
                                &[("name", name.as_str())],
                            )
                        },
                    );
                section = section.child(readonly_value_box(theme, label));
            }
            MemoryEditorTargetKind::Contact => {
                let scope_label = match editor.matter_id.as_deref() {
                    None => i18n.t("memory.scope_global"),
                    Some(mid) => {
                        let name =
                            disambiguated_matter_name_by_id(matters, mid)
                                .unwrap_or_else(|| mid.to_owned());
                        i18n.tf(
                            "memory.scope_matter_named",
                            &[("name", name.as_str())],
                        )
                    }
                };
                if editor.chat_source.is_some() {
                    section =
                        section.child(readonly_value_box(theme, scope_label));
                } else {
                    let picker_target = controller.clone();
                    section = section.child(
                        ui::SelectField::new(
                            "memory-editor-scope-select",
                            i18n.t("memory.field_scope"),
                            scope_label,
                        )
                        .full_width()
                        .expanded(picker == MemoryPicker::EditorScope)
                        .anchor("memory-editor-scope-select", ui_ctx)
                        .theme(theme)
                        .on_click(move |_, _, cx| {
                            picker_target.update(cx, |c, cx| {
                                c.toggle_picker(MemoryPicker::EditorScope, cx);
                            });
                        }),
                    );
                }

                if editor.matter_id.is_none() {
                    let confirm_target = controller.clone();
                    let confirm_label = i18n.t("memory.global_contact_confirm");
                    section = section
                        .child(
                            ui::Notice::new(
                                "memory-global-contact-warning",
                                i18n.t("memory.global_contact_warning"),
                            )
                            .bordered()
                            .aria_label(i18n.t("memory.global_contact_warning")),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    ui::Switch::new(
                                        "memory-confirm-global-contact",
                                        confirm_label.clone(),
                                        editor.global_contact_confirmed,
                                    )
                                    .theme(theme)
                                    .on_change(move |checked, _, cx| {
                                        let value = *checked;
                                        confirm_target.update(cx, |c, cx| {
                                            c.set_editor_global_contact_confirmed(
                                                value, cx,
                                            );
                                        });
                                    }),
                                )
                                .child(
                                    div()
                                        .font(ui::ui_font())
                                        .text_size(theme.helper_size())
                                        .line_height(theme.helper_size() * 1.4)
                                        .text_color(theme.ink())
                                        .child(confirm_label),
                                ),
                        );
                }
            }
        },
    }
    section
}

fn render_category_field(
    controller: &Entity<LocalMemoryController>,
    active: MemoryCategory,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> Div {
    let mut seg = ui::SegmentedControl::new("memory-editor-category", &theme);
    for (id, cat) in [
        ("memory-cat-redline", MemoryCategory::Redline),
        ("memory-cat-preference", MemoryCategory::Preference),
        ("memory-cat-fact", MemoryCategory::Fact),
        ("memory-cat-note", MemoryCategory::Note),
    ] {
        let target = controller.clone();
        seg = seg.option(
            ui::SegmentedOption::new(id, category_label(cat, i18n))
                .selected(active == cat)
                .on_click(move |_, _, cx| {
                    target.update(cx, |c, cx| c.set_editor_category(cat, cx));
                }),
        );
    }
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(field_label(theme, i18n.t("memory.field_category")))
        .child(seg)
}

fn readonly_value_box(theme: ResolvedTheme, text: String) -> Div {
    div()
        .w_full()
        .h(theme.control_height(ui::ControlSize::Medium))
        .px(px(12.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.soft())
        .flex()
        .items_center()
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .text_color(theme.muted())
        .child(text)
}
