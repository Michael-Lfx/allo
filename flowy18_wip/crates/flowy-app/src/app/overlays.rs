//! Overlay/popover/dialog dismissal coordination and dock resize tracking.

use gpui::Context;

use super::{FlowyApp, settings, state};

impl FlowyApp {
    pub(super) const fn close_dock_popovers(&mut self) {
        self.user_menu = false;
        self.notification_popover = false;
    }

    pub(super) fn prepare_dock_popover_toggle(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.studio.update(cx, |panel, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
        self.library
            .update(cx, flowy_studio::library::LibraryPanel::close_popup);
        self.session_menu = None;
        self.skills.create_menu = false;
        self.ui
            .overlays
            .update(cx, flowy_ui::OverlayHost::clear_point_anchors);
    }

    pub(super) fn dismiss_transient_popovers(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.settings.picker = settings::Picker::None;
        self.close_dock_popovers();
        self.session_menu = None;
        self.skills.create_menu = false;
        self.library
            .update(cx, flowy_studio::library::LibraryPanel::close_popup);
        self.studio.update(cx, |panel, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
    }

    pub(super) fn activate_dialog(
        &mut self,
        dialog: state::ActiveDialog,
        cx: &mut Context<'_, Self>,
    ) {
        self.dismiss_transient_popovers(cx);
        self.studio.update(cx, |panel, cx| {
            panel.close_board_drawer(cx);
        });
        self.active_dialog = dialog;
        cx.notify();
    }

    pub(super) fn close_overlay(
        &mut self,
        scope: &str,
        cx: &mut Context<'_, Self>,
    ) {
        match scope {
            "language-menu" | "accent-menu" | "density-menu" => {
                self.settings.picker = settings::Picker::None;
            }
            "user-menu" => {
                self.close_user_menu(cx);
            }
            "notification-popover" => {
                self.close_notification_popover(cx);
            }
            "task-menu" => {
                self.session_menu = None;
            }
            "skills-create-menu" => {
                self.skills.create_menu = false;
            }
            "skill-unlock" => {
                if let state::ActiveDialog::SkillUnlock(id) = self.active_dialog
                {
                    self.active_dialog = state::ActiveDialog::Skill(id);
                }
            }
            "skill-script-confirm"
                if self.active_dialog
                    == state::ActiveDialog::SkillScriptConfirm =>
            {
                self.skills.script_confirm = None;
                self.active_dialog = state::ActiveDialog::None;
            }
            "skill-docs" => {
                if let state::ActiveDialog::SkillDocs(id) = self.active_dialog {
                    self.active_dialog = state::ActiveDialog::Skill(id);
                }
            }
            "conversation-delete"
                if self.active_dialog
                    == state::ActiveDialog::ConversationDelete
                    && self.conversation_delete_busy() =>
            {
                return;
            }
            _ if self.active_dialog.scope() == Some(scope) => {
                self.active_dialog = state::ActiveDialog::None;
                self.settings.picker = settings::Picker::None;
                self.conversation_rename.id = None;
                self.conversation_rename.error = None;
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn dock_display_width(&self) -> f32 {
        self.dock_resize
            .map_or(self.prefs.dock_width, |drag| drag.current_width)
    }

    pub(super) fn begin_dock_resize(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        self.dock_resize = Some(flowy_ui::PanelResizeDrag::new(
            position,
            self.prefs.dock_width,
            flowy_ui::PanelResizeEdge::Trailing,
            flowy_ui::DOCK_MIN_WIDTH,
            flowy_ui::DOCK_MAX_WIDTH,
            flowy_ui::DOCK_WIDTH,
        ));
        cx.notify();
    }

    pub(super) fn update_dock_resize(
        &mut self,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(drag) = self.dock_resize.as_mut() {
            drag.width_at(event.position);
            cx.notify();
        }
    }

    pub(super) fn finish_dock_resize(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(drag) = self.dock_resize.take() {
            self.prefs.dock_width =
                crate::prefs::clamp_dock_width(drag.current_width);
            self.prefs.save(self.store.root());
            cx.notify();
        }
    }

    pub(super) fn reset_dock_width(&mut self, cx: &mut Context<'_, Self>) {
        self.dock_resize = None;
        self.prefs.dock_width = flowy_ui::DOCK_WIDTH;
        self.prefs.save(self.store.root());
        cx.notify();
    }
}
