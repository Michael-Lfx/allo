//! Stateless Import Memory and Add Knowledge modal dialogs.

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{AnyElement, App, Entity, FontWeight, div, prelude::*, px};

use super::controller::{
    ImportLabels, PersonalizationController, insert_line_break,
};
use super::local_memory_detail_modal::{
    render_memory_detail_modal, render_memory_discard_confirm_modal,
    render_memory_forget_confirm_modal,
};
use super::local_memory_editor_modal::render_memory_editor_modal;
use super::local_memory_state::DiscardReturnTarget;
use super::local_memory_subject_modal::render_memory_subject_editor_modal;
use super::profile_view::field_label;
use crate::app::state::ActiveDialog;
use crate::i18n::I18n;
use crate::persona::KNOWLEDGE_MAX;

/// Renders all active personalization & local memory modal layers (supporting stacked confirmations).
pub(in crate::app) fn render_modal_layers(
    dialog: ActiveDialog,
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> Vec<AnyElement> {
    let local_memory = controller.read(cx).local_memory().clone();
    match dialog {
        ActiveDialog::Import => {
            vec![render_import_dialog(controller, i18n, theme, ui, cx)]
        }
        ActiveDialog::Knowledge => {
            vec![render_knowledge_dialog(controller, i18n, theme, ui, cx)]
        }
        ActiveDialog::MemoryEditor => {
            vec![render_memory_editor_modal(
                &local_memory,
                i18n,
                theme,
                ui,
                cx,
            )]
        }
        ActiveDialog::MemoryDetail => {
            vec![render_memory_detail_modal(
                &local_memory,
                i18n,
                theme,
                ui,
                cx,
            )]
        }
        ActiveDialog::MemoryForgetConfirm => vec![
            render_memory_detail_modal(&local_memory, i18n, theme, ui, cx),
            render_memory_forget_confirm_modal(
                &local_memory,
                i18n,
                theme,
                ui,
                cx,
            ),
        ],
        ActiveDialog::MemorySubjectEditor => {
            vec![render_memory_subject_editor_modal(
                &local_memory,
                i18n,
                theme,
                ui,
                cx,
            )]
        }
        ActiveDialog::MemoryDiscardConfirm => {
            let under = match local_memory.read(cx).discard_target {
                Some(DiscardReturnTarget::SubjectEditor) => {
                    render_memory_subject_editor_modal(
                        &local_memory,
                        i18n,
                        theme,
                        ui,
                        cx,
                    )
                }
                _ => render_memory_editor_modal(
                    &local_memory,
                    i18n,
                    theme,
                    ui,
                    cx,
                ),
            };
            vec![
                under,
                render_memory_discard_confirm_modal(
                    &local_memory,
                    i18n,
                    theme,
                    ui,
                    cx,
                ),
            ]
        }
        _ => Vec::new(),
    }
}

fn render_import_dialog(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> AnyElement {
    let prompt = i18n.t("more.import_prompt");
    let ctrl = controller.read(cx);
    let import_paste = ctrl.import_paste().clone();
    let status = ctrl.status();
    let ready = !import_paste.read(cx).value().trim().is_empty();
    let helper_size = theme.helper_size();

    let mut body = dialog_fields()
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.multiline_line_height())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(i18n.t("more.import_lead")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(step_heading(
                    theme,
                    "1",
                    i18n.t("more.import_step_copy"),
                ))
                .child(copy_button(controller, i18n, prompt.clone())),
        )
        .child(helper_text(theme, i18n.t("more.import_step_copy_body")))
        .child(prompt_box(theme, &prompt));
    if let Some(key) = status {
        body = body.child(
            div()
                .font(theme::ui_font())
                .text_size(helper_size)
                .line_height(helper_size * 1.5)
                .text_color(theme.status_verified())
                .child(i18n.t(key)),
        );
    }

    let paste_label = i18n.t("more.import_step_paste");
    let action_state = import_paste.clone();
    let body = body
        .child(step_heading(theme, "2", paste_label.clone()))
        .child(helper_text(theme, i18n.t("more.import_step_paste_body")))
        .child(
            theme::TextAreaField::new(
                "import-paste",
                paste_label,
                import_paste,
            )
            .placeholder(i18n.t("more.import_placeholder"))
            .height(px(120.))
            .on_action(
                move |_: &flowy_studio::SubmitComposer, window, cx| {
                    insert_line_break(&action_state, window, cx);
                },
            ),
        );

    let labels = ImportLabels {
        nickname: i18n.t("more.label_nickname"),
        occupation: i18n.t("more.label_occupation"),
        about: i18n.t("more.label_about"),
        instructions: i18n.t("more.label_instructions"),
        none: i18n.t("more.none"),
    };
    let confirm_target = controller.clone();
    let confirm =
        theme::Button::new("confirm-import", i18n.t("more.import_action"))
            .primary()
            .min_width(px(72.))
            .disabled(!ready)
            .on_click(move |_event, _window, cx| {
                cx.stop_propagation();
                confirm_target.update(cx, |ctrl, cx| {
                    ctrl.apply_import(&labels, cx);
                });
            });
    let shell = more_modal_shell(
        "import-memory-dialog",
        i18n.t("more.import_title"),
        i18n.t("a11y.scroll_import_memory"),
        controller,
        i18n,
    )
    .body(body)
    .footer_leading(cancel_button(controller, i18n, "cancel-import"))
    .footer(confirm);
    #[cfg(test)]
    let shell = shell.debug_selector("import-memory-dialog-bounds");
    shell.render(&theme, ui, cx)
}

fn render_knowledge_dialog(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let knowledge_name = ctrl.knowledge_name().clone();
    let knowledge_usage = ctrl.knowledge_usage().clone();
    let knowledge_body = ctrl.knowledge_body().clone();
    let ready = !knowledge_name.read(cx).value().trim().is_empty();
    let count = count_text(
        i18n,
        knowledge_body.read(cx).value().as_str(),
        KNOWLEDGE_MAX,
    );
    let name_label = i18n.t("more.knowledge_name");
    let when_label = i18n.t("more.knowledge_when");
    let body_label = i18n.t("more.knowledge_body");
    let helper_size = theme.helper_size();
    let action_state = knowledge_body.clone();
    let body_field = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            theme::TextAreaField::new(
                "knowledge-body",
                body_label.clone(),
                knowledge_body,
            )
            .placeholder(i18n.t("more.knowledge_body_placeholder"))
            .height(px(140.))
            .on_action(
                move |_: &flowy_studio::SubmitComposer, window, cx| {
                    insert_line_break(&action_state, window, cx);
                },
            ),
        )
        .child(
            div()
                .font(theme::ui_font())
                .text_size(helper_size)
                .line_height(helper_size * 1.5)
                .text_color(theme.muted())
                .child(count),
        );

    let body = dialog_fields()
        .child(labeled_field(
            theme,
            name_label.clone(),
            theme::TextField::new("knowledge-name", name_label, knowledge_name)
                .placeholder(i18n.t("more.knowledge_name_placeholder")),
        ))
        .child(labeled_field(
            theme,
            when_label.clone(),
            theme::TextField::new(
                "knowledge-usage",
                when_label,
                knowledge_usage,
            )
            .placeholder(i18n.t("more.knowledge_when_placeholder")),
        ))
        .child(labeled_field(theme, body_label, body_field));

    let save_target = controller.clone();
    let save = theme::Button::new("save-knowledge", i18n.t("more.save"))
        .primary()
        .min_width(px(72.))
        .disabled(!ready)
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            save_target.update(cx, PersonalizationController::commit_knowledge);
        });
    let shell = more_modal_shell(
        "add-knowledge-dialog",
        i18n.t("more.add_title"),
        i18n.t("a11y.scroll_add_knowledge"),
        controller,
        i18n,
    )
    .body(body)
    .footer_leading(cancel_button(controller, i18n, "cancel-knowledge"))
    .footer(save);
    #[cfg(test)]
    let shell = shell.debug_selector("add-knowledge-dialog-bounds");
    shell.render(&theme, ui, cx)
}

fn more_modal_shell(
    id: &'static str,
    title: String,
    scroll_a11y: String,
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
) -> theme::ModalShell {
    let close_target = controller.clone();
    theme::ModalShell::new(id, title.clone())
        .layer_id("more-layer")
        .size(theme::ModalSize::Medium)
        .title(title)
        .close_button(i18n.t("ui.close"), move |_event, _window, cx| {
            close_target
                .update(cx, PersonalizationController::request_close_dialog);
        })
        .scroll_a11y_label(scroll_a11y)
}

fn copy_button(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    prompt: String,
) -> theme::Button {
    let target = controller.clone();
    theme::Button::new("copy-import-prompt", i18n.t("more.copy"))
        .secondary()
        .size(theme::ControlSize::Small)
        .min_width(px(72.))
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            target.update(cx, |ctrl, cx| {
                ctrl.copy_import_prompt(&prompt, cx);
            });
        })
}

fn cancel_button(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    id: &'static str,
) -> theme::Button {
    let target = controller.clone();
    theme::Button::new(id, i18n.t("more.cancel"))
        .secondary()
        .min_width(px(72.))
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            target.update(cx, PersonalizationController::request_close_dialog);
        })
}

fn count_text(i18n: &I18n, value: &str, max: usize) -> String {
    let count = value.chars().count().to_string();
    let max = max.to_string();
    i18n.tf("more.count", &[("count", &count), ("max", &max)])
}

fn dialog_fields() -> gpui::Div {
    div().w_full().min_w_0().flex().flex_col().gap(px(12.))
}

fn labeled_field(
    theme: ResolvedTheme,
    label: String,
    control: impl IntoElement,
) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(field_label(theme, label))
        .child(control)
}

fn helper_text(theme: ResolvedTheme, text: String) -> gpui::Div {
    let helper_size = theme.helper_size();
    div()
        .font(theme::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .text_color(theme.muted())
        .whitespace_normal()
        .child(text)
}

fn step_heading(
    theme: ResolvedTheme,
    number: &str,
    title: String,
) -> gpui::Div {
    let helper_size = theme.helper_size();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .size(px(22.))
                .flex_none()
                .rounded_full()
                .bg(theme.soft())
                .flex()
                .items_center()
                .justify_center()
                .font(theme::ui_font())
                .text_size(helper_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .child(number.to_string()),
        )
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.section_title_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .child(title),
        )
}

fn prompt_box(theme: ResolvedTheme, text: &str) -> gpui::Div {
    let helper_size = theme.helper_size();
    let mut box_ = div()
        .w_full()
        .p(px(12.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.soft())
        .flex()
        .flex_col()
        .gap(px(4.));
    for line in text.lines() {
        let mut row = div()
            .font(theme::ui_font())
            .text_size(helper_size)
            .line_height(helper_size * 1.5)
            .text_color(theme.muted());
        row = if line.is_empty() {
            row.h(px(8.))
        } else {
            row.child(line.to_string())
        };
        box_ = box_.child(row);
    }
    box_
}
