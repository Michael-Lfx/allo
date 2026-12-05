use crate::app::{FlowyApp, Section, state::ActiveDialog};
use flowy_ui as ui;
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ParentElement,
    Pixels, Point, Task, TextRun, Window, div, prelude::*, px,
};
use gpui_kit::base::input::InputState;

/// Width of a context menu so every label fits on one line.
fn context_menu_width(
    window: &Window,
    labels: &[&str],
    font_size: Pixels,
    locale_code: &str,
) -> Pixels {
    let font = ui::ui_font_for_locale(locale_code);
    let text = labels
        .iter()
        .map(|label| {
            let run = TextRun {
                len: label.len(),
                font: font.clone(),
                ..Default::default()
            };
            window
                .text_system()
                .layout_line(*label, font_size, &[run], None)
                .width
        })
        .max()
        .unwrap_or(px(0.));
    let rem = window.rem_size();
    text + px(30.) + rem * 2.
}

struct ArchiveUndoEntry {
    session_id: String,
    title: String,
    paused_automations: usize,
    was_viewing_active: bool,
    _timer: Task<()>,
}

/// Minimal single-slot undo state for the 5-second post-archive banner.
#[derive(Default)]
pub(in crate::app) struct ArchiveUndoController {
    generation: u64,
    active: Option<ArchiveUndoEntry>,
}

impl ArchiveUndoController {
    const fn bump(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(in crate::app) fn clear(&mut self) {
        self.bump();
        self.active = None;
    }

    fn clear_if_session(&mut self, session_id: &str) {
        if self
            .active
            .as_ref()
            .is_some_and(|entry| entry.session_id == session_id)
        {
            self.clear();
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn paused_automations(&self) -> Option<usize> {
        self.active.as_ref().map(|entry| entry.paused_automations)
    }
}

/// Active anchor target for the unified session context menu (shared between
/// sidebar `...` button, sidebar right-click, and Progress Board rows).
#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) struct SessionMenuState {
    pub(in crate::app) session_id: String,
    pub(in crate::app) anchor_id: String,
}

#[derive(Default)]
pub(in crate::app) struct SessionDeleteState {
    id: Option<String>,
    busy: bool,
    error: Option<&'static str>,
    generation: u64,
    pending: Option<DeleteRequest>,
}

pub(in crate::app) struct SessionRenameState {
    pub(in crate::app) id: Option<String>,
    pub(in crate::app) input: Entity<InputState>,
    pub(in crate::app) error: Option<&'static str>,
}

impl SessionRenameState {
    pub(in crate::app) const fn new(input: Entity<InputState>) -> Self {
        Self {
            id: None,
            input,
            error: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DeleteRequest {
    id: String,
    generation: u64,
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
}

impl FlowyApp {
    pub(in crate::app) const fn conversation_delete_busy(&self) -> bool {
        self.conversation_delete.busy
    }

    pub(in crate::app) fn toggle_session_menu(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.toggle_session_menu_anchored(
            session_id,
            format!("task-menu-trigger-{session_id}"),
            cx,
        );
    }

    pub(in crate::app) fn toggle_session_menu_anchored(
        &mut self,
        session_id: &str,
        anchor_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.conversation_delete.busy {
            return;
        }
        let id = session_id.to_owned();
        self.close_dock_popovers();
        self.studio.update(cx, |panel, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
        self.ui
            .overlays
            .update(cx, flowy_ui::OverlayHost::clear_point_anchors);
        let same = self.session_menu.as_ref().is_some_and(|menu| {
            menu.session_id == id && menu.anchor_id == anchor_id
        });
        self.session_menu = (!same).then_some(SessionMenuState {
            session_id: id,
            anchor_id,
        });
        cx.notify();
    }

    /// Opens the unified session menu anchored at a window coordinate (used by
    /// right-click on sidebar rows and Progress Board rows).
    pub(in crate::app) fn open_session_menu_at(
        &mut self,
        session_id: &str,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.conversation_delete.busy {
            return;
        }
        let id = session_id.to_owned();
        let anchor_id = format!("task-menu-point-{id}");
        self.close_dock_popovers();
        self.studio.update(cx, |panel, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
        self.ui.overlays.update(cx, |host, cx| {
            host.set_point_anchor(anchor_id.clone(), position, cx);
        });
        self.session_menu = Some(SessionMenuState {
            session_id: id,
            anchor_id,
        });
        cx.notify();
    }

    pub(in crate::app) fn session_menu_content(
        &self,
        session_id: &str,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let session = self
            .studio
            .read(cx)
            .agent
            .list_sessions()
            .into_iter()
            .find(|s| s.id == session_id);
        let pinned = session.as_ref().is_some_and(|s| s.pinned);
        let archived = session.as_ref().is_some_and(|s| s.archived);

        let pin_id = session_id.to_owned();
        let rename_id = session_id.to_owned();
        let archive_id = session_id.to_owned();
        let delete_id = session_id.to_owned();
        let copy_id = session_id.to_owned();

        let pin_label = self.t(if pinned { "chat.unpin" } else { "chat.pin" });
        let rename_label = self.t("chat.rename");
        let archive_label = self.t(if archived {
            "chat.unarchive"
        } else {
            "chat.archive"
        });
        let copy_id_label = self.t("chat.copy_id");
        let delete_label = self.t("chat.delete");
        let width = context_menu_width(
            window,
            &[
                pin_label.as_str(),
                rename_label.as_str(),
                archive_label.as_str(),
                copy_id_label.as_str(),
                delete_label.as_str(),
            ],
            self.theme.body_size(),
            self.i18n.locale().code(),
        );
        ui::menu(
            "conversation-menu",
            self.t("library.more"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(width)
        .on_click(
            cx.listener(|_app, _event, _window, cx| cx.stop_propagation()),
        )
        .child(self.context_menu_row(
            "pin-conversation",
            ui::icons::pin(),
            pin_label,
            false,
            cx,
            move |app, cx| app.toggle_session_pinned(&pin_id, !pinned, cx),
        ))
        .child(self.context_menu_row(
            "rename-conversation",
            ui::icons::square_pen(),
            rename_label,
            false,
            cx,
            move |app, cx| app.open_conversation_rename(&rename_id, cx),
        ))
        .child(self.context_menu_row(
            "archive-conversation",
            ui::icons::archive(),
            archive_label,
            false,
            cx,
            move |app, cx| {
                app.toggle_session_archived(&archive_id, !archived, cx);
            },
        ))
        .child(self.context_menu_row(
            "copy-conversation-id",
            ui::icons::copy(),
            copy_id_label,
            false,
            cx,
            move |app, cx| {
                app.session_menu = None;
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                    copy_id.clone(),
                ));
                app.studio
                    .update(cx, |panel, cx| panel.note("chat.id_copied", cx));
                cx.notify();
            },
        ))
        .child(div().my(px(2.)).w_full().child(ui::h_divider(&self.theme)))
        .child(self.context_menu_row(
            "delete-conversation",
            ui::icons::trash(),
            delete_label,
            true,
            cx,
            move |app, cx| {
                if !app.conversation_delete.open(delete_id.clone()) {
                    return;
                }
                app.session_menu = None;
                app.activate_dialog(ActiveDialog::ConversationDelete, cx);
            },
        ))
    }

    fn context_menu_row(
        &self,
        id: &'static str,
        icon: ui::icons::Icon,
        label: String,
        danger: bool,
        cx: &Context<'_, Self>,
        action: impl Fn(&mut Self, &mut Context<'_, Self>) + 'static,
    ) -> impl IntoElement {
        let hover_bg = self.theme.soft();
        ui::interactive(id, label.clone(), &self.theme)
            .w_full()
            .h(self.theme.control_height(ui::ControlSize::Medium))
            .rounded(self.theme.radius_control())
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .font(ui::ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.control_line_height())
            .hover(move |row| row.bg(hover_bg))
            .child(icon.size(px(14.)))
            .text_color(if danger {
                self.theme.danger()
            } else {
                self.theme.ink()
            })
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(if danger {
                        self.theme.danger()
                    } else {
                        self.theme.ink()
                    })
                    .child(label),
            )
            .on_click(cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                action(app, cx);
            }))
    }

    pub(in crate::app) fn toggle_session_pinned(
        &mut self,
        session_id: &str,
        pinned: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.session_menu = None;
        let result = self
            .studio
            .read(cx)
            .agent
            .set_session_pinned(session_id, pinned);
        if let Err(key) = result {
            self.studio.update(cx, |panel, cx| panel.note(key, cx));
        } else {
            self.studio
                .update(cx, flowy_studio::StudioPanel::refresh_board_now);
        }
        cx.notify();
    }

    pub(in crate::app) fn toggle_session_archived(
        &mut self,
        session_id: &str,
        archived: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.session_menu = None;
        let in_studio = self.section == Section::Studio;
        let (was_active, was_viewing_active, title) = {
            let studio = self.studio.read(cx);
            let was_active =
                studio.agent.active_session_id().as_deref() == Some(session_id);
            let was_viewing_active = in_studio
                && studio.surface == flowy_studio::StudioSurface::Chat
                && was_active;
            let raw_title = studio
                .agent
                .list_sessions()
                .into_iter()
                .find(|s| s.id == session_id)
                .map(|s| s.title.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| self.t("dock.new_task"));
            let title = flowy_studio::ports::redact_trace_text(&raw_title);
            (was_active, was_viewing_active, title)
        };
        let result = self
            .studio
            .read(cx)
            .agent
            .set_session_archived(session_id, archived);
        if let Err(key) = result {
            self.studio.update(cx, |panel, cx| panel.note(key, cx));
        } else {
            let paused_automations = self
                .set_conversation_automations_archived(session_id, archived);
            self.studio.update(cx, |panel, cx| {
                if archived && was_active {
                    if in_studio {
                        panel.new_task(cx);
                    } else {
                        let _ = panel.agent.clear_active();
                    }
                }
                panel.refresh_board_now(cx);
            });
            self.refresh_automation(cx);
            if archived {
                self.prune_session_notifications(session_id, false, cx);
                let generation = self.archive_undo.bump();
                let timer = cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(ui::motion::ARCHIVE_UNDO_TIMEOUT)
                        .await;
                    let _ = weak.update(cx, |app, cx| {
                        if app.archive_undo.generation == generation
                            && app.archive_undo.active.take().is_some()
                        {
                            cx.notify();
                        }
                    });
                });
                self.archive_undo.active = Some(ArchiveUndoEntry {
                    session_id: session_id.to_owned(),
                    title,
                    paused_automations,
                    was_viewing_active,
                    _timer: timer,
                });
            } else {
                self.archive_undo.clear_if_session(session_id);
            }
        }
        cx.notify();
    }

    pub(in crate::app) fn undo_last_archive(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.archive_undo.bump();
        let Some(entry) = self.archive_undo.active.take() else {
            return;
        };
        let result = self
            .studio
            .read(cx)
            .agent
            .set_session_archived(&entry.session_id, false);
        if let Err(key) = result {
            self.studio.update(cx, |panel, cx| panel.note(key, cx));
        } else {
            let _ = self.set_conversation_automations_archived(
                &entry.session_id,
                false,
            );
            let should_reopen = entry.was_viewing_active
                && self.studio.read(cx).agent.active_session_id().is_none();
            self.studio.update(cx, |panel, cx| {
                if should_reopen {
                    panel.open_session(&entry.session_id, cx);
                }
                panel.refresh_board_now(cx);
            });
            if should_reopen {
                self.push_section(Section::Studio, cx);
            }
            self.refresh_automation(cx);
        }
        cx.notify();
    }

    pub(in crate::app) fn archive_undo_banner(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let entry = self.archive_undo.active.as_ref()?;
        let message = if entry.paused_automations > 0 {
            let count = entry.paused_automations.to_string();
            self.tf(
                "chat.archive_undo_with_automations",
                &[("count", count.as_str())],
            )
        } else {
            self.tf("chat.archived_toast", &[("title", entry.title.as_str())])
        };
        let undo_label = self.t("chat.undo");
        let close_label = self.t("ui.close");
        let bottom_offset = if self.prefs.activity { 108. } else { 20. };
        let helper_size = self.theme.helper_size();
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .pb(px(bottom_offset))
                .px(px(24.))
                .flex()
                .items_end()
                .justify_end()
                .child(
                    div()
                        .id("archive-undo-banner")
                        .occlude()
                        .role(gpui::Role::Status)
                        .max_w(px(420.))
                        .px(px(14.))
                        .py(px(10.))
                        .rounded(self.theme.radius_card())
                        .bg(self.theme.card())
                        .border_1()
                        .border_color(self.theme.modal_border())
                        .shadow_md()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            ui::icons::archive()
                                .size(px(15.))
                                .flex_none()
                                .text_color(self.theme.muted()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font(ui::ui_font())
                                .text_size(self.theme.body_size())
                                .line_height(self.theme.control_line_height())
                                .text_color(self.theme.ink())
                                .child(message),
                        )
                        .child(
                            ui::interactive(
                                "archive-undo-action",
                                undo_label.clone(),
                                &self.theme,
                            )
                            .flex_none()
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.status_active_bg())
                            .font(ui::ui_font())
                            .text_size(helper_size)
                            .line_height(helper_size * 1.5)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.status_active())
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.undo_last_archive(cx);
                            }))
                            .child(undo_label),
                        )
                        .child(
                            ui::IconButton::new(
                                "archive-undo-dismiss",
                                close_label,
                                ui::icons::x().size(px(13.)),
                            )
                            .size(ui::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(|app, _, _, cx| {
                                    app.archive_undo.clear();
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(in crate::app) fn open_conversation_rename(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let current_title = self
            .studio
            .read(cx)
            .agent
            .list_sessions()
            .into_iter()
            .find(|s| s.id == session_id)
            .map_or_default(|s| s.title);
        self.conversation_rename.id = Some(session_id.to_owned());
        self.conversation_rename.error = None;
        self.set_input_text(
            &self.conversation_rename.input,
            &current_title,
            cx,
        );
        self.session_menu = None;
        self.activate_dialog(ActiveDialog::ConversationRename, cx);
    }

    pub(in crate::app) fn confirm_conversation_rename(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(id) = self.conversation_rename.id.clone() else {
            return;
        };
        let draft = self.conversation_rename.input.read(cx).value().to_string();
        match self.studio.read(cx).agent.rename_session(&id, &draft) {
            Ok(()) => {
                self.conversation_rename.id = None;
                self.conversation_rename.error = None;
                self.active_dialog = ActiveDialog::None;
                self.studio
                    .update(cx, flowy_studio::StudioPanel::refresh_board_now);
                self.load_library(cx);
                cx.notify();
            }
            Err(key) => {
                self.conversation_rename.error = Some(key);
                cx.notify();
            }
        }
    }

    pub(in crate::app) fn conversation_rename_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let value = self.conversation_rename.input.read(cx).value();
        let can_save = !value.trim().is_empty();
        let helper_size = self.theme.helper_size();
        let mut field = ui::TextField::new(
            "conversation-rename-input",
            self.t("chat.rename_title"),
            self.conversation_rename.input.clone(),
        )
        .placeholder(self.t("chat.rename_placeholder"));
        if let Some(key) = self.conversation_rename.error {
            field = field.invalid(self.t(key));
        }
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_action(cx.listener(
                |app, _: &flowy_studio::SubmitComposer, _, cx| {
                    app.confirm_conversation_rename(cx);
                },
            ))
            .child(field.render(&self.theme, cx))
            .when_some(self.conversation_rename.error, |col, key| {
                col.child(
                    div()
                        .id("conversation-rename-error")
                        .role(gpui::Role::Alert)
                        .font(ui::ui_font())
                        .text_size(helper_size)
                        .line_height(helper_size * 1.5)
                        .text_color(self.theme.danger())
                        .whitespace_normal()
                        .child(self.t(key)),
                )
            });

        let shell = ui::ModalShell::new(
            "conversation-rename-card",
            self.t("chat.rename_title"),
        )
        .layer_id("conversation-rename-layer")
        .size(ui::ModalSize::Compact)
        .title(self.t("chat.rename_title"))
        .close_button(
            self.t("ui.close"),
            cx.listener(|app, _, _, cx| {
                app.conversation_rename.id = None;
                app.conversation_rename.error = None;
                app.active_dialog = ActiveDialog::None;
                cx.notify();
            }),
        )
        .body(body)
        .footer_leading(
            ui::Button::new(
                "cancel-conversation-rename",
                self.t("library.cancel"),
            )
            .variant(ui::ControlVariant::Secondary)
            .min_width(px(72.))
            .render(
                &self.theme,
                cx.listener(|app, _, _, cx| {
                    app.conversation_rename.id = None;
                    app.conversation_rename.error = None;
                    app.active_dialog = ActiveDialog::None;
                    cx.notify();
                }),
            ),
        )
        .footer(
            ui::Button::new(
                "confirm-conversation-rename",
                self.t("library.save"),
            )
            .variant(ui::ControlVariant::Primary)
            .min_width(px(72.))
            .disabled(!can_save)
            .render(
                &self.theme,
                cx.listener(|app, _, _, cx| {
                    app.confirm_conversation_rename(cx);
                }),
            ),
        );
        #[cfg(test)]
        let shell = shell.debug_selector("conversation-rename-card-bounds");
        shell.render(&self.theme, &self.ui, cx)
    }

    pub(in crate::app) fn conversation_delete_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let title = self
            .conversation_delete
            .id
            .as_ref()
            .and_then(|id| {
                self.studio
                    .read(cx)
                    .agent
                    .list_sessions()
                    .into_iter()
                    .find(|session| &session.id == id)
            })
            .map_or_default(|session| session.title);
        let automation_count = self
            .conversation_delete
            .id
            .as_deref()
            .map_or(0, |id| self.conversation_automation_count(id));
        let helper_size = self.theme.helper_size();
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .when(!title.is_empty(), |col| {
                col.child(
                    div()
                        .font(ui::ui_font())
                        .text_size(self.theme.body_size())
                        .line_height(self.theme.multiline_line_height())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(title),
                )
            })
            .child(
                div()
                    .font(ui::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("chat.delete_confirm.body")),
            )
            .when(automation_count > 0, |col| {
                let count = automation_count.to_string();
                col.child(
                    div()
                        .font(ui::ui_font())
                        .text_size(helper_size)
                        .line_height(helper_size * 1.5)
                        .text_color(self.theme.status_attention())
                        .whitespace_normal()
                        .child(self.tf(
                            "chat.delete_confirm.automations",
                            &[("count", count.as_str())],
                        )),
                )
            })
            .when_some(self.conversation_delete.error, |col, key| {
                col.child(
                    div()
                        .id("conversation-delete-error")
                        .role(gpui::Role::Alert)
                        .font(ui::ui_font())
                        .text_size(helper_size)
                        .line_height(helper_size * 1.5)
                        .text_color(self.theme.danger())
                        .whitespace_normal()
                        .child(self.t(key)),
                )
            });

        let mut shell = ui::ModalShell::new(
            "conversation-delete-card",
            self.t("chat.delete_confirm.title"),
        )
        .layer_id("conversation-delete-layer")
        .size(ui::ModalSize::Compact)
        .title(self.t("chat.delete_confirm.title"))
        .body(body)
        .footer_leading(
            ui::Button::new(
                "cancel-conversation-delete",
                self.t("library.cancel"),
            )
            .variant(ui::ControlVariant::Secondary)
            .min_width(px(72.))
            .disabled(self.conversation_delete.busy)
            .render(
                &self.theme,
                cx.listener(|app, _, _, cx| {
                    if !app.conversation_delete.busy {
                        app.active_dialog = ActiveDialog::None;
                        cx.notify();
                    }
                }),
            ),
        )
        .footer(
            ui::Button::new(
                "confirm-conversation-delete",
                self.t("chat.delete"),
            )
            .variant(ui::ControlVariant::Danger)
            .min_width(px(72.))
            .loading(self.conversation_delete.busy)
            .render(
                &self.theme,
                cx.listener(|app, _, _, cx| {
                    app.confirm_conversation_delete(cx);
                }),
            ),
        );
        if !self.conversation_delete.busy {
            shell = shell.close_button(
                self.t("ui.close"),
                cx.listener(|app, _, _, cx| {
                    if !app.conversation_delete.busy {
                        app.active_dialog = ActiveDialog::None;
                        cx.notify();
                    }
                }),
            );
        }
        #[cfg(test)]
        let shell = shell.debug_selector("conversation-delete-card-bounds");
        shell.render(&self.theme, &self.ui, cx)
    }

    fn confirm_conversation_delete(&mut self, cx: &mut Context<'_, Self>) {
        let Some(request) = self.conversation_delete.begin() else {
            return;
        };
        let agent = self.studio.read(cx).agent.clone();
        let id = request.id.clone();
        let job = cx
            .background_executor()
            .spawn(async move { agent.delete_session(&id) });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |app, cx| {
                app.finish_conversation_delete(&request, result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// A completion may arrive after Escape closed the confirmation or a
    /// different dialog opened. Only its original request owns delete state.
    fn finish_conversation_delete(
        &mut self,
        request: &DeleteRequest,
        result: Result<(), &'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        let current = self.conversation_delete.finish(request, result);
        if result.is_ok() {
            if current && self.active_dialog == ActiveDialog::ConversationDelete
            {
                self.active_dialog = ActiveDialog::None;
            }
            self.archive_undo.clear_if_session(&request.id);
            self.delete_conversation_automations(&request.id);
            self.prune_session_notifications(&request.id, true, cx);
            // The host deletion already succeeded even when its confirmation
            // is no longer current. Refresh global source/catalog projections.
            self.studio.update(cx, |panel, cx| {
                panel.refresh_sessions_after_delete(cx);
            });
            self.load_library(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{FlowyApp, SessionDeleteState};
    use crate::app::{
        Screen,
        state::ActiveDialog,
        test_support::{
            assert_modal_tier, open_sized_app, settle_frames, test_root,
        },
    };
    use crate::session::SessionStore;
    use flowy_ui::{ControlSize, ModalSize};
    use gpui::TestAppContext;
    use gpui_kit::test::TestQueryExt as _;

    #[test]
    fn pending_delete_owns_its_target_and_rejects_duplicate_or_stale_results() {
        let mut state = SessionDeleteState::default();
        assert!(state.open("first".into()));
        let first = state.begin().unwrap();
        assert!(!state.open("second".into()));
        assert!(state.begin().is_none());
        assert_eq!(state.id.as_deref(), Some("first"));
        assert!(state.finish(&first, Err("notice.session_storage_failed")));
        assert_eq!(state.error, Some("notice.session_storage_failed"));
        assert!(state.open("second".into()));
        let second = state.begin().unwrap();
        assert!(!state.finish(&first, Ok(())));
        assert!(state.busy);
        assert_eq!(state.id.as_deref(), Some("second"));
        assert_eq!(state.error, None);
        assert!(state.finish(&second, Ok(())));
        assert!(!state.busy);
        assert_eq!(state.id, None);
    }

    #[gpui::test]
    fn delayed_delete_completion_preserves_other_dialog_and_new_request(
        cx: &mut TestAppContext,
    ) {
        let root = test_root("conversation-delete");
        let (app, _cx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        // Hold the service completion across UI turns, as a background delete
        // that has not yet answered would do. Production completion uses the
        // same finish_conversation_delete seam below.
        let first = cx.update(|cx| {
            app.update(cx, |app, _| {
                assert!(app.conversation_delete.open("first".into()));
                app.active_dialog = ActiveDialog::ConversationDelete;
                app.conversation_delete.begin().unwrap()
            })
        });
        cx.update(|cx| {
            app.update(cx, |app, cx| {
                // Closing via overlay/Escape is blocked while a delete is in flight.
                app.close_overlay("conversation-delete", cx);
                assert_eq!(app.active_dialog, ActiveDialog::ConversationDelete);
                // Opening another delete is refused until the confirmed host operation finishes.
                app.active_dialog = ActiveDialog::None;
                assert!(!app.conversation_delete.open("second".into()));
                app.active_dialog = ActiveDialog::Settings;
            });
        });
        cx.update(|cx| {
            app.update(cx, |app, cx| {
                app.finish_conversation_delete(&first, Ok(()), cx);
                assert_eq!(app.active_dialog, ActiveDialog::Settings);
                assert!(!app.conversation_delete.busy);
            });
        });
        let second = cx.update(|cx| {
            app.update(cx, |app, _| {
                assert!(app.conversation_delete.open("second".into()));
                app.active_dialog = ActiveDialog::ConversationDelete;
                app.conversation_delete.begin().unwrap()
            })
        });
        cx.update(|cx| {
            app.update(cx, |app, cx| {
                // A duplicate late error from the old target cannot poison or
                // close the newly confirmed request.
                app.finish_conversation_delete(
                    &first,
                    Err("notice.session_storage_failed"),
                    cx,
                );
                assert_eq!(app.active_dialog, ActiveDialog::ConversationDelete);
                assert_eq!(
                    app.conversation_delete.id.as_deref(),
                    Some("second")
                );
                assert!(app.conversation_delete.busy);
                assert_eq!(app.conversation_delete.error, None);
                app.finish_conversation_delete(
                    &second,
                    Err("notice.agent_busy"),
                    cx,
                );
                assert_eq!(
                    app.conversation_delete.error,
                    Some("notice.agent_busy")
                );
                assert!(!app.conversation_delete.busy);
            });
        });
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn rename_and_delete_modals_use_compact_modal_shell_centered_with_footer_order(
        cx: &TestAppContext,
    ) {
        let root = test_root("conversation-modals");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (
            rename_title,
            cancel_label,
            save_label,
            delete_label,
            close_label,
            expected_input_h,
        ) = app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.open_conversation_rename("s-1", cx);
            (
                app.t("chat.rename_title"),
                app.t("library.cancel"),
                app.t("library.save"),
                app.t("chat.delete"),
                app.t("ui.close"),
                app.theme.control_height(ControlSize::Medium),
            )
        });
        settle_frames(&mut vcx);

        let vp = vcx.update(|window, _| window.viewport_size());
        let rename_bounds = vcx
            .debug_bounds("conversation-rename-card-bounds")
            .expect("rename modal bounds");
        assert_modal_tier(
            rename_bounds,
            vp,
            ModalSize::Compact,
            "conversation-rename",
        );

        let (input_b, cancel_r, save_r) = vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .unwrap_or_else(|| panic!("missing {label:?}"))
                    .bounds()
            };
            // The TextField shares `chat.rename_title` with the outer Dialog; pick the input-sized one.
            let input_b = window
                .find_all_by_label(&rename_title)
                .into_iter()
                .filter(gpui_kit::test::ElementSnapshot::visible)
                .map(|snap| snap.bounds())
                .find(|bounds| bounds.size.height == expected_input_h)
                .expect("rename TextField visible at control height");
            (input_b, find(&cancel_label), find(&save_label))
        });
        assert_eq!(input_b.size.height, expected_input_h);
        assert!(
            cancel_r.right() < save_r.left(),
            "cancel must sit left of save: {cancel_r:?} vs {save_r:?}"
        );

        app.update(&mut vcx, |app, cx| {
            assert!(app.conversation_delete.open("s-1".into()));
            app.activate_dialog(ActiveDialog::ConversationDelete, cx);
        });
        settle_frames(&mut vcx);

        let delete_bounds = vcx
            .debug_bounds("conversation-delete-card-bounds")
            .expect("delete modal bounds");
        assert_modal_tier(
            delete_bounds,
            vp,
            ModalSize::Compact,
            "conversation-delete",
        );

        let (cancel_d, confirm_d, close_visible_idle) =
            vcx.update(|window, _| {
                let find = |label: &str| {
                    window
                        .find_all_by_label(label)
                        .into_iter()
                        .find(gpui_kit::test::ElementSnapshot::visible)
                        .unwrap_or_else(|| panic!("missing {label:?}"))
                        .bounds()
                };
                let close_visible = window
                    .find_all_by_label(&close_label)
                    .iter()
                    .any(gpui_kit::test::ElementSnapshot::visible);
                (find(&cancel_label), find(&delete_label), close_visible)
            });
        assert!(close_visible_idle, "close button should appear when idle");
        assert!(
            cancel_d.right() < confirm_d.left(),
            "cancel must sit left of danger delete: {cancel_d:?} vs {confirm_d:?}"
        );

        // While delete is in flight, close button is omitted to stay consistent with disabled Cancel.
        app.update(&mut vcx, |app, cx| {
            assert!(app.conversation_delete.begin().is_some());
            cx.notify();
        });
        settle_frames(&mut vcx);
        let close_visible_busy = vcx.update(|window, _| {
            window
                .find_all_by_label(&close_label)
                .iter()
                .any(gpui_kit::test::ElementSnapshot::visible)
        });
        assert!(
            !close_visible_busy,
            "close button must be omitted while conversation delete is busy"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
