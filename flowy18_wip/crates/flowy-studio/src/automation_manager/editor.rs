//! Inline editor state and form for updating an automation definition.

use flowy_automation::{Access, Action, Automation, AutomationInput};
use flowy_ui::{self as ui, Clickable as _, ControlVariant, ResolvedTheme};
use gpui::{AnyElement, Context, Entity, Window, div, prelude::*, px};
use gpui_kit::base::input::{InputState, TextareaState};

use super::{AutomationManagerView, AutomationUiAction};
use crate::conversation_automations_popover::{access_key, action_text};

pub(super) struct DefinitionEditor {
    original: Automation,
    title: Entity<InputState>,
    text: Entity<TextareaState>,
    access: Access,
}

impl AutomationManagerView {
    pub(super) fn open_automation_editor(
        &mut self,
        original: Automation,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let title = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(&original.title, window, cx);
            state
        });
        let text = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_value(action_text(&original.action), window, cx);
            state
        });
        self.editor = Some(DefinitionEditor {
            access: original.access,
            original,
            title,
            text,
        });
        cx.notify();
    }

    pub(super) fn automation_edit_form(
        &self,
        editor: &DefinitionEditor,
        busy: bool,
        theme: ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let title = editor.title.clone();
        let text = editor.text.clone();
        let original = editor.original.clone();
        let access = editor.access;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .p(px(12.))
            .child(ui::TextField::new(
                "auto-edit-title",
                self.t("auto.title"),
                editor.title.clone(),
            ))
            .child(
                ui::TextAreaField::new(
                    "auto-edit-text",
                    self.t("auto.instructions"),
                    editor.text.clone(),
                )
                .height(px(112.)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        ui::Button::new(
                            "auto-edit-access",
                            self.t(access_key(access)),
                        )
                        .on_click(cx.listener(
                            |view, _, _, cx| {
                                if let Some(editor) = view.editor.as_mut() {
                                    editor.access = match editor.access {
                                        Access::Read => Access::Write,
                                        Access::Write => Access::Read,
                                    };
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .child(
                        ui::Button::new("auto-edit-close", self.t("auto.back"))
                            .variant(ControlVariant::Ghost)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.editor = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        ui::Button::new("auto-edit-save", self.t("auto.save"))
                            .variant(ControlVariant::Primary)
                            .loading(busy)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let content =
                                    text.read(cx).value().trim().to_owned();
                                let action = match original.action {
                                    Action::AgentTask { .. } => {
                                        Action::AgentTask { prompt: content }
                                    }
                                    Action::Reminder { .. } => {
                                        Action::Reminder { text: content }
                                    }
                                };
                                let input = AutomationInput {
                                    title: title
                                        .read(cx)
                                        .value()
                                        .trim()
                                        .to_owned(),
                                    action,
                                    access,
                                    ..original.input()
                                };
                                cx.emit(AutomationUiAction::Save(
                                    original.id,
                                    input,
                                ));
                            })),
                    ),
            )
            .into_any_element()
    }
}
