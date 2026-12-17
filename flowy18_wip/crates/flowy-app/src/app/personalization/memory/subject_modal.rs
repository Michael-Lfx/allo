//! Stateless native `ModalShell` renderer for creating and renaming
//! Matters and Contacts (`ActiveDialog::MemorySubjectEditor`).

use flowy_memory::{
    MAX_CONTACT_ORG_CHARS, MAX_SUBJECT_NAME_CHARS, SubjectKind,
};
use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{AnyElement, App, Entity, div, prelude::*, px};

use super::controller::LocalMemoryController;
use super::detail_modal::{char_count_text, counter_copy};
use crate::app::personalization::profile_view::field_label;
use crate::i18n::I18n;

/// Renders the Create / Rename Matter or Contact modal (`ActiveDialog::MemorySubjectEditor`).
pub(in crate::app::personalization) fn render_memory_subject_editor_modal(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui_ctx: &UiContext,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let Some(editor) = ctrl.subject_editor.as_ref() else {
        return div().into_any_element();
    };
    let name_state = ctrl.subject_name.clone();
    let org_state = ctrl.contact_org.clone();
    let is_edit = editor.editing.is_some();
    let is_contact = editor.kind == SubjectKind::Contact;
    let title = i18n.t(match (editor.kind, is_edit) {
        (SubjectKind::Matter, false) => "memory.subject_create_matter_title",
        (SubjectKind::Matter, true) => "memory.subject_edit_matter_title",
        (SubjectKind::Contact, false) => "memory.subject_create_contact_title",
        (SubjectKind::Contact, true) => "memory.subject_edit_contact_title",
        (SubjectKind::SelfSubject, _) => "memory.title",
    });

    let name_label = i18n.t(if is_contact {
        "memory.field_contact_name"
    } else {
        "memory.field_matter_name"
    });
    let name_placeholder = i18n.t(if is_contact {
        "memory.field_contact_name_placeholder"
    } else {
        "memory.field_matter_name_placeholder"
    });
    let name_count = char_count_text(
        i18n,
        name_state.read(cx).value().as_str(),
        MAX_SUBJECT_NAME_CHARS,
    );

    let mut body = div().w_full().min_w_0().flex().flex_col().gap(px(12.));
    if let Some(current_rev) = editor.conflict_rev {
        let rev = current_rev.to_string();
        let msg =
            i18n.tf("memory.subject_conflict_in_editor", &[("current", &rev)]);
        body = body.child(
            ui::Notice::new("memory-subject-editor-conflict", msg.clone())
                .error()
                .bordered()
                .aria_label(msg),
        );
    }
    if let Some(err) = editor.error {
        let msg = err.message(i18n);
        body = body.child(
            ui::Notice::new("memory-subject-editor-error", msg.clone())
                .error()
                .bordered()
                .aria_label(msg),
        );
    }

    body = body.child(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(field_label(theme, name_label.clone()))
            .child(
                ui::TextField::new(
                    "memory-subject-name-input",
                    name_label,
                    name_state,
                )
                .placeholder(name_placeholder),
            )
            .child(counter_copy(theme, name_count)),
    );

    if is_contact {
        let org_label = i18n.t("memory.field_contact_org");
        let org_count = char_count_text(
            i18n,
            org_state.read(cx).value().as_str(),
            MAX_CONTACT_ORG_CHARS,
        );
        body = body.child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(field_label(theme, org_label.clone()))
                .child(
                    ui::TextField::new(
                        "memory-contact-org-input",
                        org_label,
                        org_state,
                    )
                    .placeholder(
                        i18n.t("memory.field_contact_org_placeholder"),
                    ),
                )
                .child(counter_copy(theme, org_count)),
        );
    }

    let (close_t, cancel_t, save_t) =
        (controller.clone(), controller.clone(), controller.clone());
    let save_label = i18n.t(if is_edit {
        "more.save"
    } else {
        "memory.create"
    });
    let shell =
        ui::ModalShell::new("memory-subject-editor-dialog", title.clone())
            .layer_id("memory-subject-editor-layer")
            .size(ui::ModalSize::Compact)
            .scrollable(false)
            .title(title)
            .close_button(i18n.t("ui.close"), move |_, _, cx| {
                close_t.update(
                    cx,
                    LocalMemoryController::request_close_subject_editor,
                );
            })
            .body(body)
            .footer_leading(
                ui::Button::new("cancel-memory-subject", i18n.t("more.cancel"))
                    .secondary()
                    .min_width(px(72.))
                    .disabled(editor.saving)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cancel_t.update(
                            cx,
                            LocalMemoryController::request_close_subject_editor,
                        );
                    }),
            )
            .footer(
                ui::Button::new("save-memory-subject", save_label)
                    .primary()
                    .min_width(px(72.))
                    .loading(editor.saving)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        save_t.update(
                            cx,
                            LocalMemoryController::submit_subject_editor,
                        );
                    }),
            );

    #[cfg(test)]
    let shell = shell.debug_selector("memory-subject-editor-bounds");
    shell.render(&theme, ui_ctx, cx)
}
