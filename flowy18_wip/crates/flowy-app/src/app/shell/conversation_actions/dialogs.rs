//! Conversation rename and delete confirmation state machines, controller
//! modal actions, and stateless `Compact` `ModalShell` views.

use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, Rgba, Role, Stateful,
    div, prelude::*, px,
};

use super::{ConversationActionController, ConversationActionEvent};
use crate::app::state::ActiveDialog;
use crate::i18n::I18n;

type Ctrl = ConversationActionController;

/// In-flight deletion token tying an async `delete_session` completion to its
/// originating confirmation request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct DeleteRequest {
    id: String,
    generation: u64,
}

#[derive(Default)]
pub(super) struct SessionDeleteState {
    pub(super) id: Option<String>,
    pub(super) busy: bool,
    pub(super) error: Option<&'static str>,
    generation: u64,
    pending: Option<DeleteRequest>,
}

impl SessionDeleteState {
    fn open(&mut self, id: String) -> bool {
        if self.busy {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.id = Some(id);
        self.error = None;
        true
    }

    fn begin(&mut self) -> Option<DeleteRequest> {
        if self.busy {
            return None;
        }
        let id = self.id.clone()?;
        self.generation = self.generation.wrapping_add(1);
        let request = DeleteRequest {
            id,
            generation: self.generation,
        };
        self.pending = Some(request.clone());
        self.busy = true;
        self.error = None;
        Some(request)
    }

    fn finish(
        &mut self,
        request: &DeleteRequest,
        result: Result<(), &'static str>,
    ) -> bool {
        if self.pending.as_ref() != Some(request)
            || self.id.as_deref() != Some(request.id.as_str())
        {
            return false;
        }
        self.pending = None;
        self.busy = false;
        self.error = result.err();
        if result.is_ok() {
            self.id = None;
        }
        true
    }

    pub(super) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.id = None;
        self.busy = false;
        self.error = None;
        self.pending = None;
    }
}

impl ConversationActionController {
    pub(in crate::app) const fn is_delete_busy(&self) -> bool {
        self.delete_state.busy
    }

    pub(in crate::app) fn delete_target_id(&self) -> Option<&str> {
        self.delete_state.id.as_deref()
    }

    #[cfg(test)]
    pub(in crate::app) const fn delete_error(&self) -> Option<&'static str> {
        self.delete_state.error
    }

    #[cfg(test)]
    pub(in crate::app) fn confirm_rename(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.with_sync_events(|ctrl| ctrl.confirm_rename_inner(cx))
    }

    /// Prepares the delete confirmation modal synchronously and returns
    /// `Some(ActiveDialog::ConversationDelete)` when no delete is in flight.
    pub(in crate::app) fn open_delete(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) -> Option<ActiveDialog> {
        if !self.delete_state.open(session_id) {
            return None;
        }
        self.session_menu = None;
        cx.notify();
        Some(ActiveDialog::ConversationDelete)
    }

    #[cfg(test)]
    pub(in crate::app) fn begin_delete_for_test(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> Option<DeleteRequest> {
        let request = self.delete_state.begin();
        if request.is_some() {
            cx.notify();
        }
        request
    }

    #[cfg(test)]
    pub(in crate::app) fn finish_delete_for_test(
        &mut self,
        request: &DeleteRequest,
        result: Result<(), &'static str>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.with_sync_events(|ctrl| {
            ctrl.finish_delete_inner(request, result, cx);
        })
    }

    pub(super) fn request_open_rename(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let dialog = self.open_rename(session_id, cx);
        cx.emit(ConversationActionEvent::OpenDialog(dialog));
    }

    pub(super) fn request_open_delete(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(dialog) = self.open_delete(session_id, cx) {
            cx.emit(ConversationActionEvent::OpenDialog(dialog));
        }
    }

    fn confirm_rename_inner(&mut self, cx: &mut Context<'_, Self>) {
        let Some(id) = self.rename_state.id.clone() else {
            return;
        };
        let draft = self.rename_input.read(cx).value().to_string();
        match self.agent.rename_session(&id, &draft) {
            Ok(()) => {
                self.rename_state.id = None;
                self.rename_state.error = None;
                self.emit_or_collect(ConversationActionEvent::Renamed, cx);
            }
            Err(key) => self.rename_state.error = Some(key),
        }
        cx.notify();
    }

    fn cancel_rename(&mut self, cx: &mut Context<'_, Self>) {
        self.rename_state.id = None;
        self.rename_state.error = None;
        cx.emit(ConversationActionEvent::CloseDialog(
            ActiveDialog::ConversationRename,
        ));
        cx.notify();
    }

    fn confirm_delete(&mut self, cx: &mut Context<'_, Self>) {
        let Some(request) = self.delete_state.begin() else {
            return;
        };
        let agent = self.agent.clone();
        let id = request.id.clone();
        let sign_out_gen = self.sign_out_generation;
        let job = cx
            .background_executor()
            .spawn(async move { agent.delete_session(&id) });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_generation != sign_out_gen {
                    return;
                }
                ctrl.finish_delete_inner(&request, result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel_delete(&mut self, cx: &mut Context<'_, Self>) {
        if !self.delete_state.busy {
            cx.emit(ConversationActionEvent::CloseDialog(
                ActiveDialog::ConversationDelete,
            ));
            cx.notify();
        }
    }

    /// A completion may arrive after Escape closed the confirmation or a
    /// different dialog opened. Only its original request owns delete state.
    fn finish_delete_inner(
        &mut self,
        request: &DeleteRequest,
        result: Result<(), &'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        let current = self.delete_state.finish(request, result);
        if result.is_ok() {
            self.archive_undo.clear_if_session(&request.id);
            self.emit_or_collect(
                ConversationActionEvent::SessionDeleted {
                    session_id: request.id.clone(),
                    close_delete_dialog: current,
                },
                cx,
            );
        }
        cx.notify();
    }

    fn delete_target_title(&self) -> String {
        self.delete_state
            .id
            .as_ref()
            .and_then(|id| {
                self.agent
                    .list_sessions()
                    .into_iter()
                    .find(|session| &session.id == id)
            })
            .map_or_default(|session| session.title)
    }
}

fn modal_body_copy(
    text: String,
    color: Rgba,
    weight: FontWeight,
    theme: ResolvedTheme,
) -> Div {
    div()
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.multiline_line_height())
        .font_weight(weight)
        .text_color(color)
        .whitespace_normal()
        .child(text)
}

fn modal_error_alert(
    id: &'static str,
    text: String,
    theme: ResolvedTheme,
) -> Stateful<Div> {
    let helper_size = theme.helper_size();
    div()
        .id(id)
        .role(Role::Alert)
        .font(ui::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .text_color(theme.danger())
        .whitespace_normal()
        .child(text)
}

pub(in crate::app) fn render_conversation_rename_layer(
    controller: &Entity<ConversationActionController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> AnyElement {
    let (rename_input, error) = {
        let ctrl = controller.read(cx);
        (ctrl.rename_input().clone(), ctrl.rename_state.error)
    };
    let can_save = !rename_input.read(cx).value().trim().is_empty();
    let mut field = ui::TextField::new(
        "conversation-rename-input",
        i18n.t("chat.rename_title"),
        rename_input,
    )
    .placeholder(i18n.t("chat.rename_placeholder"));
    if let Some(key) = error {
        field = field.invalid(i18n.t(key));
    }

    let (submit_t, close_t, cancel_t, confirm_t) = (
        controller.clone(),
        controller.clone(),
        controller.clone(),
        controller.clone(),
    );
    let body = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .on_action(move |_: &flowy_studio::SubmitComposer, _, cx| {
            submit_t.update(cx, Ctrl::confirm_rename_inner);
        })
        .child(field)
        .when_some(error, |col, key| {
            col.child(modal_error_alert(
                "conversation-rename-error",
                i18n.t(key),
                theme,
            ))
        });

    let shell = ui::ModalShell::new(
        "conversation-rename-card",
        i18n.t("chat.rename_title"),
    )
    .layer_id("conversation-rename-layer")
    .size(ui::ModalSize::Compact)
    .title(i18n.t("chat.rename_title"))
    .close_button(i18n.t("ui.close"), move |_, _, cx| {
        close_t.update(cx, Ctrl::cancel_rename);
    })
    .body(body)
    .footer_leading(
        ui::Button::new("cancel-conversation-rename", i18n.t("library.cancel"))
            .secondary()
            .min_width(px(72.))
            .on_click(move |_, _, cx| {
                cancel_t.update(cx, Ctrl::cancel_rename);
            }),
    )
    .footer(
        ui::Button::new("confirm-conversation-rename", i18n.t("library.save"))
            .primary()
            .min_width(px(72.))
            .disabled(!can_save)
            .on_click(move |_, _, cx| {
                confirm_t.update(cx, Ctrl::confirm_rename_inner);
            }),
    );
    #[cfg(test)]
    let shell = shell.debug_selector("conversation-rename-card-bounds");
    shell.render(&theme, ui, cx)
}

pub(in crate::app) fn render_conversation_delete_layer(
    controller: &Entity<ConversationActionController>,
    automation_count: usize,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> AnyElement {
    let (title, busy, error) = {
        let ctrl = controller.read(cx);
        (
            ctrl.delete_target_title(),
            ctrl.is_delete_busy(),
            ctrl.delete_state.error,
        )
    };
    let helper_size = theme.helper_size();
    let (cancel_t, confirm_t) = (controller.clone(), controller.clone());
    let body = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .when(!title.is_empty(), |col| {
            col.child(modal_body_copy(
                title,
                theme.ink(),
                FontWeight::MEDIUM,
                theme,
            ))
        })
        .child(modal_body_copy(
            i18n.t("chat.delete_confirm.body"),
            theme.muted(),
            FontWeight::NORMAL,
            theme,
        ))
        .when(automation_count > 0, |col| {
            let count = automation_count.to_string();
            col.child(
                div()
                    .font(ui::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(theme.status_attention())
                    .whitespace_normal()
                    .child(i18n.tf(
                        "chat.delete_confirm.automations",
                        &[("count", count.as_str())],
                    )),
            )
        })
        .when_some(error, |col, key| {
            col.child(modal_error_alert(
                "conversation-delete-error",
                i18n.t(key),
                theme,
            ))
        });

    let mut shell = ui::ModalShell::new(
        "conversation-delete-card",
        i18n.t("chat.delete_confirm.title"),
    )
    .layer_id("conversation-delete-layer")
    .size(ui::ModalSize::Compact)
    .title(i18n.t("chat.delete_confirm.title"))
    .body(body)
    .footer_leading(
        ui::Button::new("cancel-conversation-delete", i18n.t("library.cancel"))
            .secondary()
            .min_width(px(72.))
            .disabled(busy)
            .on_click(move |_, _, cx| {
                cancel_t.update(cx, Ctrl::cancel_delete);
            }),
    )
    .footer(
        ui::Button::new("confirm-conversation-delete", i18n.t("chat.delete"))
            .danger()
            .min_width(px(72.))
            .loading(busy)
            .on_click(move |_, _, cx| {
                confirm_t.update(cx, Ctrl::confirm_delete);
            }),
    );
    if !busy {
        let close_t = controller.clone();
        shell = shell.close_button(i18n.t("ui.close"), move |_, _, cx| {
            close_t.update(cx, Ctrl::cancel_delete);
        });
    }
    #[cfg(test)]
    let shell = shell.debug_selector("conversation-delete-card-bounds");
    shell.render(&theme, ui, cx)
}

#[cfg(test)]
mod unit_tests {
    use super::SessionDeleteState;

    #[test]
    fn pending_delete_owns_its_target_and_rejects_duplicate_or_stale_results() {
        let mut state = SessionDeleteState::default();
        assert!(state.open("first".into()));
        let first = state.begin().expect("first request");
        assert!(!state.open("second".into()));
        assert!(state.begin().is_none());
        assert_eq!(state.id.as_deref(), Some("first"));
        assert!(state.finish(&first, Err("notice.session_storage_failed")));
        assert_eq!(state.error, Some("notice.session_storage_failed"));
        assert!(state.open("second".into()));
        let second = state.begin().expect("second request");
        assert!(!state.finish(&first, Ok(())));
        assert!(state.busy);
        assert_eq!(state.id.as_deref(), Some("second"));
        assert_eq!(state.error, None);
        assert!(state.finish(&second, Ok(())));
        assert!(!state.busy);
        assert_eq!(state.id, None);
    }
}
