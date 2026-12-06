//! Overlay/popover/dialog dismissal coordination, notification center host
//! forwarding, and dock resize tracking.

use gpui::Context;

use super::{FlowyApp, Section, notifications, settings, state};
#[cfg(test)]
use crate::notifications::NotificationAction;
use crate::notifications::NotificationTab;

impl FlowyApp {
    pub(super) const fn close_dock_popovers(&mut self) {
        self.user_menu = false;
        self.notifications.set_popover_open(false);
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
            .update(cx, flowy_library::LibraryPanel::close_popup);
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
        self.settings
            .update(cx, settings::SettingsController::close_picker);
        self.close_dock_popovers();
        self.session_menu = None;
        self.skills.create_menu = false;
        self.library
            .update(cx, flowy_library::LibraryPanel::close_popup);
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
                self.settings
                    .update(cx, settings::SettingsController::close_picker);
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
                self.settings
                    .update(cx, settings::SettingsController::close_picker);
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

    fn with_notification_sync(
        &mut self,
        cx: &mut Context<'_, Self>,
        f: impl FnOnce(
            &mut notifications::NotificationCenter,
            &notifications::NotificationSyncContext<'_>,
        ) -> bool,
    ) {
        let agent = self.studio.read(cx).agent.clone();
        let studio_surface = self.studio.read(cx).surface;
        let auto_service = self.automations.read(cx).service().cloned();
        let ota_status = self.ota.read(cx).status().clone();
        let sync = notifications::NotificationSyncContext {
            store_root: self.store.root(),
            i18n: &self.i18n,
            window_active: cx.active_window().is_some(),
            active_screen: self.screen,
            active_section: self.section,
            studio_surface,
            agent: &agent,
            automation_service: auto_service.as_deref(),
            ota_status: &ota_status,
        };
        if f(&mut self.notifications, &sync) {
            cx.notify();
        }
    }

    pub(in crate::app) fn load_account_notifications(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let session = self.auth.read(cx).session().cloned();
        self.with_notification_sync(cx, |center, sync| {
            center.load_account(session.as_ref(), sync)
        });
    }

    pub(in crate::app) fn reconcile_notifications(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.with_notification_sync(
            cx,
            notifications::NotificationCenter::reconcile,
        );
    }

    pub(in crate::app) fn toggle_notification_popover(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.prepare_dock_popover_toggle(cx);
        self.user_menu = false;
        let _ = self.notifications.toggle_popover();
        cx.notify();
    }

    pub(in crate::app) fn close_notification_popover(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.close_popover() {
            cx.notify();
        }
    }

    pub(in crate::app) fn select_notification_tab(
        &mut self,
        tab: NotificationTab,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.select_tab(tab) {
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_all_notifications_read(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.mark_all_read(self.store.root()) {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn activate_notification(
        &mut self,
        event_key: &str,
        action: NotificationAction,
        cx: &mut Context<'_, Self>,
    ) {
        let effect =
            self.notifications
                .activate(self.store.root(), event_key, action);
        self.apply_notification_effect(effect, cx);
    }

    pub(in crate::app) fn activate_notification_by_key(
        &mut self,
        event_key: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let effect = self
            .notifications
            .activate_key(self.store.root(), event_key);
        self.apply_notification_effect(effect, cx);
    }

    fn apply_notification_effect(
        &mut self,
        effect: Option<notifications::NotificationNavEffect>,
        cx: &mut Context<'_, Self>,
    ) {
        match effect {
            Some(notifications::NotificationNavEffect::Session(sid)) => {
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(&sid, cx);
                });
            }
            Some(notifications::NotificationNavEffect::AutomationRun(
                run_id,
            )) => {
                self.automations.update(cx, |rt, _| {
                    rt.set_view(flowy_studio::AutomationView::Run(run_id));
                });
                if self.section == Section::Automation {
                    self.refresh_automation(cx);
                    self.mark_automation_notifications_read(cx);
                } else {
                    self.push_section(Section::Automation, cx);
                }
            }
            Some(notifications::NotificationNavEffect::SettingsAbout) => {
                self.open_settings_page(settings::Page::About, cx);
            }
            None => {}
        }
        cx.notify();
    }

    pub(in crate::app) fn on_session_result_settled(
        &mut self,
        result: &flowy_agent::SettledSessionResult,
        cx: &mut Context<'_, Self>,
    ) {
        self.with_notification_sync(cx, |center, sync| {
            center.on_session_result_settled(result, sync)
        });
    }

    pub(in crate::app) fn sync_automation_notifications(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.with_notification_sync(cx, |center, sync| {
            center.sync_automation_notifications(sync)
        });
    }

    pub(in crate::app) fn sync_ota_notification(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let ota_status = self.ota.read(cx).status().clone();
        if self.notifications.sync_ota_notification(
            self.store.root(),
            &self.i18n,
            &ota_status,
        ) {
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_session_notifications_read(
        &mut self,
        root_session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .notifications
            .mark_session_read(self.store.root(), root_session_id)
        {
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_automation_notifications_read(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.mark_automation_read(self.store.root()) {
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_ota_notification_read(
        &mut self,
        version: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.mark_ota_read(self.store.root(), version) {
            cx.notify();
        }
    }

    pub(in crate::app) fn mark_current_ota_notification_read(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let ota_status = self.ota.read(cx).status().clone();
        if self
            .notifications
            .mark_current_ota_read(self.store.root(), &ota_status)
        {
            cx.notify();
        }
    }

    pub(in crate::app) fn prune_session_notifications(
        &mut self,
        session_id: &str,
        permanent: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.notifications.prune_session(
            self.store.root(),
            session_id,
            permanent,
        ) {
            cx.notify();
        }
    }

    pub(in crate::app) fn clear_notifications_for_sign_out(&mut self) {
        self.notifications.clear_for_sign_out();
    }
}
