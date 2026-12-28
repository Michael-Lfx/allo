//! Overlay/popover/dialog dismissal coordination, notification center host
//! forwarding, and dock resize tracking.

use flowy_creation::OpusAvailability;
use flowy_ui as ui;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, ParentElement, Pixels, Point, Role,
    Stateful, div, prelude::*, px,
};

use super::shell::artifact_library::{
    ArtifactHostContext, ArtifactHostFollowUp, ArtifactLibraryEvent,
    LibraryEventContext, apply_artifact_library_events_to_host,
};
use super::shell::conversation_actions::{
    ArchiveSessionContext, ConversationActionController,
    ConversationActionEvent,
};
use super::{
    FlowyApp, Section, notifications, personalization, settings, state,
};
use crate::notifications::NotificationTab;

impl FlowyApp {
    pub(super) const fn close_dock_popovers(&mut self) {
        self.user_menu = false;
        self.pages_open = false;
        self.tasks_drawer_open = false;
        self.tasks_drawer_show_all = false;
        self.tasks_drawer_page_limit = 50;
        self.notifications.set_popover_open(false);
    }

    pub(super) fn prepare_dock_popover_toggle(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        self.studio.update(cx, |panel, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
        self.library
            .update(cx, flowy_library::LibraryPanel::close_popup);
        self.conversation_actions
            .update(cx, ConversationActionController::close_session_menu);
        self.skills.update(cx, |skills, cx| {
            let _ = skills.close_create_menu(cx);
        });
        self.personalization.update(
            cx,
            personalization::PersonalizationController::close_memory_picker,
        );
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
        self.personalization.update(
            cx,
            personalization::PersonalizationController::close_memory_picker,
        );
        self.close_dock_popovers();
        self.conversation_actions
            .update(cx, ConversationActionController::close_session_menu);
        self.skills.update(cx, |skills, cx| {
            let _ = skills.close_create_menu(cx);
        });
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
        if self.active_dialog == state::ActiveDialog::ArtifactPreview
            && dialog != state::ActiveDialog::ArtifactPreview
        {
            self.artifact_library
                .update(cx, |coord, _| coord.mark_preview_closed());
        }
        if self.active_dialog == state::ActiveDialog::QuickSearch
            && dialog != state::ActiveDialog::QuickSearch
        {
            self.quick_search.reset();
        }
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
            "memory-contact-scope-menu"
            | "memory-editor-subject-menu"
            | "memory-editor-scope-menu" => {
                self.personalization.update(
                    cx,
                    personalization::PersonalizationController::close_memory_picker,
                );
            }
            "memory-editor"
            | "memory-detail"
            | "memory-forget-confirm"
            | "memory-subject-editor"
            | "memory-discard-confirm" => {
                self.personalization.update(cx, |ctrl, cx| {
                    ctrl.handle_memory_dialog_close_request(scope, cx);
                });
            }
            "studio-model-menu" => {
                self.creation
                    .update(cx, |desk, cx| desk.close_model_menu(cx));
            }
            "shell-pages-menu" => {
                self.pages_open = false;
                cx.notify();
            }
            "user-menu" => {
                self.close_user_menu(cx);
            }
            "a2-tasks-drawer" => {
                self.close_tasks_drawer(cx);
            }
            "notification-popover" => {
                self.close_notification_popover(cx);
            }
            "task-menu" => {
                self.conversation_actions.update(
                    cx,
                    ConversationActionController::close_session_menu,
                );
            }
            "skills-create-menu" => {
                self.skills.update(cx, |skills, cx| {
                    let _ = skills.close_create_menu(cx);
                });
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
                self.skills.update(
                    cx,
                    super::skills::SkillsController::clear_script_confirm,
                );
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
                    && self.conversation_actions.read(cx).is_delete_busy() =>
            {
                return;
            }
            "opus-delete"
                if self.active_dialog == state::ActiveDialog::OpusDelete
                    && self.opus_delete_busy =>
            {
                return;
            }
            _ if self.active_dialog.scope() == Some(scope) => {
                let previous = self.active_dialog;
                self.active_dialog = state::ActiveDialog::None;
                self.settings
                    .update(cx, settings::SettingsController::close_picker);
                self.conversation_actions
                    .update(cx, ConversationActionController::clear_rename);
                self.personalization.update(
                    cx,
                    personalization::PersonalizationController::clear_status,
                );
                if previous == state::ActiveDialog::ArtifactPreview {
                    self.artifact_library
                        .update(cx, |coord, _| coord.mark_preview_closed());
                }
                if previous == state::ActiveDialog::QuickSearch {
                    self.quick_search.reset();
                }
                if previous == state::ActiveDialog::OpusDelete {
                    self.clear_opus_delete();
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(in crate::app) fn automation_account_key(
        &self,
        cx: &gpui::App,
    ) -> Option<String> {
        self.auth
            .read(cx)
            .session()
            .and_then(super::verified_account_key)
    }

    pub(in crate::app) fn notification_account_matches(
        &self,
        cx: &gpui::App,
    ) -> bool {
        self.notifications
            .belongs_to(self.automation_account_key(cx).as_deref())
    }

    pub(in crate::app) fn visible_notification_count(
        &self,
        cx: &gpui::App,
    ) -> usize {
        if self.notification_account_matches(cx) {
            self.notifications.unread_count()
        } else {
            0
        }
    }

    pub(in crate::app) fn notification_items_for_display(
        &self,
        tab: NotificationTab,
        cx: &gpui::App,
    ) -> Vec<crate::notifications::NotificationItem> {
        let key = self.automation_account_key(cx);
        let service = self
            .automations
            .read(cx)
            .service_for_account(key.as_deref());
        self.notifications.display_items(
            tab,
            key.as_deref(),
            service.map(AsRef::as_ref),
            &self.studio.read(cx).agent,
        )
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
        let key = self.automation_account_key(cx);
        let auto_service = self
            .automations
            .read(cx)
            .service_for_account(key.as_deref())
            .cloned();
        let ota_status = self.ota.read(cx).status().clone();
        let sync = notifications::NotificationSyncContext {
            store_root: self.store.root(),
            i18n: &self.i18n,
            window_active: cx.active_window().is_some(),
            active_screen: self.screen,
            active_section: self.section,
            studio_surface,
            agent: &agent,
            automation_account: key.as_deref(),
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
        self.maybe_notify_automation_runs(cx);
    }

    pub(in crate::app) fn reconcile_notifications(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.with_notification_sync(
            cx,
            notifications::NotificationCenter::reconcile,
        );
        self.maybe_notify_automation_runs(cx);
        self.flush_pending_toast_tag(cx);
    }

    fn flush_pending_toast_tag(&mut self, cx: &mut Context<'_, Self>) {
        if !self.studio.read(cx).agent.is_initializing()
            && let Some(tag) = self.notifications.take_pending_toast_tag()
        {
            self.open_task_notification(&tag, cx);
        }
    }

    pub(in crate::app) fn toggle_notification_popover(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.prepare_dock_popover_toggle(cx);
        self.user_menu = false;
        self.pages_open = false;
        self.tasks_drawer_open = false;
        self.tasks_drawer_show_all = false;
        self.tasks_drawer_page_limit = 50;
        let opening = self.notifications.toggle_popover();
        if opening && self.studio.read(cx).is_drawer_overlay() {
            self.studio
                .update(cx, flowy_studio::StudioPanel::close_drawer_from_host);
        }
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
        if self.notification_account_matches(cx)
            && self.notifications.mark_all_read(self.store.root())
        {
            cx.notify();
        }
    }

    pub(in crate::app) fn activate_notification_by_key(
        &mut self,
        event_key: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let active = self.studio.read(cx).agent.active_session_id();
        let effect = self.notifications.activate_key(
            self.store.root(),
            event_key,
            active.as_deref(),
            self.auth.read(cx).session(),
        );
        match effect {
            Some(notifications::NotificationNavEffect::OutsideChat) => {
                self.note("notice.history_outside_chat", cx);
            }
            Some(notifications::NotificationNavEffect::Session) => {
                self.open_work_inspector(cx);
            }
            Some(notifications::NotificationNavEffect::AutomationRun(
                run_id,
                conversation_id,
            )) => {
                let runtime = self.automations.read(cx);
                let account = self.automation_account_key(cx);
                if self.screen == super::Screen::Main
                    && runtime.service_for_account(account.as_deref()).is_some()
                    && let Some(page) =
                        runtime.notification_page(run_id, &conversation_id)
                {
                    self.open_notification_page(page, cx);
                    self.notifications
                        .mark_automation_read(self.store.root(), event_key);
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
        self.maybe_notify_automation_runs(cx);
        self.flush_pending_toast_tag(cx);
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

    pub(in crate::app) fn toggle_session_menu_anchored(
        &mut self,
        session_id: &str,
        anchor_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.conversation_actions.update(cx, |ctrl, cx| {
            ctrl.toggle_session_menu_anchored(session_id, anchor_id, cx)
        });
        self.apply_conversation_action_events(&events, cx);
    }

    pub(in crate::app) fn open_session_menu_at(
        &mut self,
        session_id: &str,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.conversation_actions.update(cx, |ctrl, cx| {
            ctrl.open_session_menu_at(session_id, position, cx)
        });
        self.apply_conversation_action_events(&events, cx);
    }

    #[cfg(test)]
    pub(in crate::app) fn toggle_session_pinned(
        &mut self,
        session_id: &str,
        pinned: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.conversation_actions.update(cx, |ctrl, cx| {
            ctrl.toggle_session_pinned(session_id, pinned, cx)
        });
        self.apply_conversation_action_events(&events, cx);
    }

    #[cfg(test)]
    pub(in crate::app) fn open_conversation_rename(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let dialog = self
            .conversation_actions
            .update(cx, |ctrl, cx| ctrl.open_rename(session_id, cx));
        self.activate_dialog(dialog, cx);
    }

    #[cfg(test)]
    pub(in crate::app) fn confirm_conversation_rename(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self
            .conversation_actions
            .update(cx, ConversationActionController::confirm_rename);
        self.apply_conversation_action_events(&events, cx);
    }

    pub(in crate::app) fn toggle_session_archived(
        &mut self,
        session_id: &str,
        archived: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let in_studio = self.section == Section::Studio;
        let in_chat_surface =
            self.studio.read(cx).surface == flowy_studio::StudioSurface::Chat;
        let fallback_title = self.t("dock.new_task");
        let ctx = ArchiveSessionContext {
            in_studio,
            in_chat_surface,
            fallback_title: &fallback_title,
        };
        let automations = self.automations.clone();
        let events = self.conversation_actions.update(cx, |ctrl, cx| {
            ctrl.toggle_session_archived(
                session_id,
                archived,
                &ctx,
                |id, flag, cx| {
                    automations
                        .read(cx)
                        .set_conversation_automations_archived(id, flag)
                },
                cx,
            )
        });
        self.apply_conversation_action_events(&events, cx);
    }

    #[cfg(test)]
    pub(in crate::app) fn undo_last_archive(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self
            .conversation_actions
            .update(cx, ConversationActionController::undo_last_archive);
        self.apply_conversation_action_events(&events, cx);
    }

    pub(in crate::app) fn apply_conversation_action_events(
        &mut self,
        events: &[ConversationActionEvent],
        cx: &mut Context<'_, Self>,
    ) {
        for event in events {
            self.on_conversation_action_event(event, cx);
        }
    }

    pub(in crate::app) fn on_conversation_action_event(
        &mut self,
        event: &ConversationActionEvent,
        cx: &mut Context<'_, Self>,
    ) {
        use ConversationActionEvent as E;
        match event {
            E::PrepareSessionMenu { point_anchor } => {
                self.close_dock_popovers();
                self.skills.update(cx, |skills, cx| {
                    let _ = skills.close_create_menu(cx);
                });
                self.personalization.update(
                    cx,
                    personalization::PersonalizationController::close_memory_picker,
                );
                self.library
                    .update(cx, flowy_library::LibraryPanel::close_popup);
                self.studio.update(cx, |panel, cx| {
                    panel.close_all_popovers();
                    cx.notify();
                });
                self.ui.overlays.update(cx, |host, cx| {
                    if let Some((anchor_id, position)) = point_anchor {
                        host.set_point_anchor(anchor_id.clone(), *position, cx);
                    } else {
                        host.clear_point_anchors(cx);
                    }
                });
            }
            E::OpenDialog(dialog) => self.activate_dialog(*dialog, cx),
            E::CloseDialog(dialog) => {
                if self.active_dialog == *dialog {
                    self.active_dialog = state::ActiveDialog::None;
                    cx.notify();
                }
            }
            E::StudioNotice(key) => {
                self.studio.update(cx, |panel, cx| panel.note(key, cx));
            }
            E::RefreshBoard => {
                self.studio
                    .update(cx, flowy_studio::StudioPanel::refresh_board_now);
            }
            E::ArchiveToggleRequested {
                session_id,
                archived,
            } => self.toggle_session_archived(session_id, *archived, cx),
            E::SessionArchiveChanged {
                session_id,
                archived,
                was_active,
                in_studio,
            } => {
                self.studio.update(cx, |panel, cx| {
                    if *archived && *was_active {
                        if *in_studio {
                            panel.new_task(cx);
                        } else {
                            panel.stash_current_session_draft(cx);
                            if panel.agent.clear_active().is_ok() {
                                let was_board = panel.surface
                                    == flowy_studio::StudioSurface::Board;
                                panel.show_new_home(cx);
                                if was_board {
                                    panel.surface =
                                        flowy_studio::StudioSurface::Board;
                                }
                            }
                        }
                    }
                    panel.refresh_board_now(cx);
                });
                self.refresh_automation(cx);
                if *archived {
                    self.prune_session_notifications(session_id, false, cx);
                }
                cx.notify();
            }
            E::ArchiveUndone {
                session_id,
                should_reopen,
            } => {
                let _ = self.set_conversation_automations_archived(
                    session_id, false, cx,
                );
                self.studio.update(cx, |panel, cx| {
                    if *should_reopen {
                        panel.open_session(session_id, cx);
                    }
                    panel.refresh_board_now(cx);
                });
                if *should_reopen {
                    self.open_work_inspector(cx);
                }
                self.refresh_automation(cx);
                cx.notify();
            }
            E::Renamed => {
                if self.active_dialog == state::ActiveDialog::ConversationRename
                {
                    self.active_dialog = state::ActiveDialog::None;
                }
                self.studio
                    .update(cx, flowy_studio::StudioPanel::refresh_board_now);
                self.load_library(cx);
                cx.notify();
            }
            E::SessionDeleted {
                session_id,
                close_delete_dialog,
            } => {
                if *close_delete_dialog
                    && self.active_dialog
                        == state::ActiveDialog::ConversationDelete
                    && self
                        .conversation_actions
                        .read(cx)
                        .delete_target_id()
                        .is_none()
                {
                    self.active_dialog = state::ActiveDialog::None;
                }
                self.delete_conversation_automations(session_id, cx);
                self.prune_session_notifications(session_id, true, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.refresh_sessions_after_delete(cx);
                });
                self.load_library(cx);
                cx.notify();
            }
        }
    }

    pub(in crate::app) fn load_library(&self, cx: &mut Context<'_, Self>) {
        self.artifact_library.update(
            cx,
            super::shell::artifact_library::ArtifactLibraryCoordinator::load_library,
        );
    }

    pub(in crate::app) fn library_event(
        &mut self,
        event: &flowy_library::LibraryEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let fallback_return_focus = match event {
            flowy_library::LibraryEvent::PreviewRequested(id)
                if self.section != Section::Library =>
            {
                self.studio.read(cx).artifact_focus(id, cx)
            }
            _ => None,
        };
        if matches!(
            event,
            flowy_library::LibraryEvent::StartConversationRequested
        ) {
            self.start_library_conversation(cx);
            return;
        }
        if let flowy_library::LibraryEvent::ProduceOpusRequested(opus_id) =
            event
        {
            self.produce_opus(opus_id, cx);
            return;
        }
        if let flowy_library::LibraryEvent::DeleteOpusRequested(opus_id) = event
        {
            self.ask_delete_opus(opus_id, cx);
            return;
        }
        if matches!(
            event,
            flowy_library::LibraryEvent::LocateSourceRequested { .. }
        ) && self.studio.read(cx).agent.active_session_id().is_some()
        {
            self.studio.update(cx, |panel, cx| {
                panel.stash_current_session_draft(cx);
            });
        }
        let ctx = LibraryEventContext {
            section: self.section,
            active_dialog: self.active_dialog,
            fallback_return_focus,
            i18n: &self.i18n,
            ui: &self.ui,
        };
        let events = self.artifact_library.update(cx, |coord, cx| {
            coord.handle_library_event(event, &ctx, cx)
        });
        self.apply_artifact_library_events(&events, cx);
    }

    pub(in crate::app) fn open_artifact_preview(
        &mut self,
        artifact_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let return_focus = if self.section == Section::Library {
            self.library.read(cx).artifact_focus(artifact_id)
        } else {
            self.studio.read(cx).artifact_focus(artifact_id, cx)
        };
        let events = self.artifact_library.update(cx, |coord, cx| {
            coord.open_artifact_preview(
                artifact_id,
                return_focus,
                &self.i18n,
                &self.ui,
                cx,
            )
        });
        self.apply_artifact_library_events(&events, cx);
    }

    pub(in crate::app) fn open_local_file_preview(
        &mut self,
        request: &flowy_studio::LocalFilePreviewRequest,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.artifact_library.update(cx, |coord, cx| {
            coord.open_local_file_preview(request, &self.i18n, &self.ui, cx)
        });
        self.apply_artifact_library_events(&events, cx);
    }

    pub(in crate::app) fn save_artifact_as(
        &self,
        artifact_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.artifact_library.update(cx, |coord, cx| {
            coord.save_artifact_as(artifact_id, cx);
        });
    }

    pub(in crate::app) fn start_library_conversation(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_dock_popovers();
        self.select_navigation("chat", Section::Studio, cx);
        cx.notify();
    }

    pub(in crate::app) fn apply_artifact_library_events(
        &mut self,
        events: &[ArtifactLibraryEvent],
        cx: &mut Context<'_, Self>,
    ) {
        if events.iter().any(|event| {
            matches!(
                event,
                ArtifactLibraryEvent::PreviewLocateSourceRequested { .. }
            )
        }) && self.studio.read(cx).agent.active_session_id().is_some()
        {
            self.studio.update(cx, |panel, cx| {
                panel.stash_current_session_draft(cx);
            });
        }
        let library_loaded = events.iter().any(|event| {
            matches!(event, ArtifactLibraryEvent::ArtifactsLoaded(_))
        });
        let follow_ups = {
            let mut host = ArtifactHostContext {
                coordinator: &self.artifact_library,
                studio: &self.studio,
                screen: self.screen,
                section: self.section,
                active_dialog: &mut self.active_dialog,
                opus_prompt: &mut self.opus_prompt,
            };
            apply_artifact_library_events_to_host(&mut host, events, cx)
        };
        if library_loaded {
            self.quick_search.note_library_changed();
            self.maybe_refresh_quick_search(cx);
        }
        for follow_up in follow_ups {
            match follow_up {
                ArtifactHostFollowUp::ActivatePreviewDialog => {
                    self.activate_dialog(
                        state::ActiveDialog::ArtifactPreview,
                        cx,
                    );
                }
                ArtifactHostFollowUp::Notice(key) => self.note(key, cx),
                ArtifactHostFollowUp::PushStudioSection => {
                    self.open_work_inspector(cx);
                }
                ArtifactHostFollowUp::Notify => cx.notify(),
            }
        }
    }

    pub(in crate::app) fn on_artifact_library_event(
        &mut self,
        event: &ArtifactLibraryEvent,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_artifact_library_events(std::slice::from_ref(event), cx);
    }

    pub(super) fn produce_opus(
        &mut self,
        opus_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(entry) = self
            .library
            .read(cx)
            .opus_entries()
            .iter()
            .find(|entry| entry.opus_id == opus_id)
            .cloned()
        else {
            self.note("creation.opus_missing", cx);
            return;
        };
        if entry.availability == OpusAvailability::MissingFolder {
            self.note("library.opus.produce_missing", cx);
            return;
        }
        if !self.studio.read(cx).agent.creation_enabled() {
            self.note("library.opus.produce_disabled", cx);
            return;
        }
        let catalog = self.studio.read(cx).agent.creation_catalog_path();
        let opus_id = entry.opus_id;
        if flowy_creation::list_opus_in_creation(&catalog, &opus_id).is_err() {
            self.note("creation.opus_missing", cx);
            return;
        }
        self.artifact_library.update(cx, |coord, cx| {
            coord.refresh_opuses(cx);
        });
        self.creation.update(cx, |desk, cx| {
            desk.open_from_library(catalog, opus_id, cx);
        });
        self.push_section(Section::Creation, cx);
    }

    pub(super) fn ask_delete_opus(
        &mut self,
        opus_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.opus_delete_busy {
            return;
        }
        let Some(entry) = self
            .library
            .read(cx)
            .opus_entries()
            .iter()
            .find(|entry| entry.opus_id == opus_id && entry.library_listed)
        else {
            self.note("creation.opus_missing", cx);
            return;
        };
        self.opus_delete_id = Some(entry.opus_id.clone());
        self.opus_delete_title = entry.title.clone();
        self.opus_delete_error = None;
        self.opus_delete_studio = false;
        self.activate_dialog(state::ActiveDialog::OpusDelete, cx);
    }

    pub(super) fn ask_delete_studio_project(
        &mut self,
        opus_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.opus_delete_busy {
            return;
        }
        let Some(entry) =
            self.library.read(cx).opus_entries().iter().find(|entry| {
                entry.opus_id == opus_id && entry.creation_listed
            })
        else {
            self.note("creation.opus_missing", cx);
            return;
        };
        self.opus_delete_id = Some(entry.opus_id.clone());
        self.opus_delete_title = entry.title.clone();
        self.opus_delete_error = None;
        self.opus_delete_studio = true;
        self.activate_dialog(state::ActiveDialog::OpusDelete, cx);
    }

    pub(super) fn cancel_opus_delete(&mut self, cx: &mut Context<'_, Self>) {
        if self.opus_delete_busy {
            return;
        }
        self.clear_opus_delete();
        if self.active_dialog == state::ActiveDialog::OpusDelete {
            self.active_dialog = state::ActiveDialog::None;
        }
        cx.notify();
    }

    pub(super) fn confirm_opus_delete(&mut self, cx: &mut Context<'_, Self>) {
        if self.opus_delete_busy {
            return;
        }
        let Some(opus_id) = self.opus_delete_id.clone() else {
            return;
        };
        let studio = self.opus_delete_studio;
        self.opus_delete_busy = true;
        self.opus_delete_error = None;
        self.opus_delete_generation =
            self.opus_delete_generation.wrapping_add(1);
        let generation = self.opus_delete_generation;
        let catalog = self.studio.read(cx).agent.creation_catalog_path();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let unlist_id = opus_id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if studio {
                        flowy_creation::unlist_opus_from_creation(
                            &catalog, &unlist_id,
                        )
                    } else {
                        flowy_creation::unlist_opus_from_library(
                            &catalog, &unlist_id,
                        )
                    }
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if generation != app.opus_delete_generation {
                    return;
                }
                app.opus_delete_busy = false;
                if result.is_ok() {
                    if studio {
                        app.creation.update(cx, |desk, _| {
                            desk.leave_if_open(&opus_id);
                        });
                    }
                    app.clear_opus_delete();
                    if app.active_dialog == state::ActiveDialog::OpusDelete {
                        app.active_dialog = state::ActiveDialog::None;
                    }
                    app.artifact_library.update(cx, |coord, cx| {
                        coord.refresh_opuses(cx);
                    });
                    if studio {
                        app.note("studio.deleted", cx);
                    } else {
                        app.note("library.opus.deleted", cx);
                    }
                } else if studio {
                    app.opus_delete_error = Some("studio.delete_failed");
                    cx.notify();
                } else {
                    app.opus_delete_error = Some("library.opus.delete_failed");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn clear_opus_delete(&mut self) {
        self.opus_delete_id = None;
        self.opus_delete_title.clear();
        self.opus_delete_busy = false;
        self.opus_delete_error = None;
        self.opus_delete_studio = false;
    }

    pub(super) fn render_opus_delete_layer(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let busy = self.opus_delete_busy;
        let studio = self.opus_delete_studio;
        let title = self.opus_delete_title.clone();
        let heading = if studio {
            self.i18n.t("studio.delete_confirm.title")
        } else {
            self.i18n.t("library.opus.delete_confirm.title")
        };
        let detail = if studio {
            self.i18n.t("studio.delete_confirm.body")
        } else {
            self.i18n.t("library.opus.delete_confirm.body")
        };
        let confirm_label = if studio {
            self.i18n.t("studio.delete")
        } else {
            self.i18n.t("library.opus.delete")
        };
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .when(!title.is_empty(), |col| {
                col.child(opus_delete_copy(
                    title,
                    theme.ink(),
                    FontWeight::MEDIUM,
                    theme,
                ))
            })
            .child(opus_delete_copy(
                detail,
                theme.muted(),
                FontWeight::NORMAL,
                theme,
            ))
            .when_some(self.opus_delete_error, |col, key| {
                col.child(opus_delete_error(
                    "opus-delete-error",
                    self.i18n.t(key),
                    theme,
                ))
            });
        let cancel = cx.entity().downgrade();
        let confirm = cx.entity().downgrade();
        let mut shell =
            ui::ModalShell::new("opus-delete-card", heading.clone())
                .layer_id("opus-delete-layer")
                .size(ui::ModalSize::Compact)
                .title(heading)
                .body(body)
                .footer_leading(
                    ui::Button::new(
                        "cancel-opus-delete",
                        self.i18n.t("library.cancel"),
                    )
                    .secondary()
                    .min_width(px(72.))
                    .disabled(busy)
                    .on_click(move |_, _, cx| {
                        let _ = cancel.update(cx, |app, cx| {
                            app.cancel_opus_delete(cx);
                        });
                    }),
                )
                .footer(
                    ui::Button::new("confirm-opus-delete", confirm_label)
                        .danger()
                        .min_width(px(72.))
                        .loading(busy)
                        .on_click(move |_, _, cx| {
                            let _ = confirm.update(cx, |app, cx| {
                                app.confirm_opus_delete(cx);
                            });
                        }),
                );
        if !busy {
            let close = cx.entity().downgrade();
            shell =
                shell.close_button(self.i18n.t("ui.close"), move |_, _, cx| {
                    let _ = close.update(cx, |app, cx| {
                        app.cancel_opus_delete(cx);
                    });
                });
        }
        shell.render(&theme, &self.ui, cx)
    }
}

fn opus_delete_copy(
    text: String,
    color: gpui::Rgba,
    weight: FontWeight,
    theme: ui::ResolvedTheme,
) -> gpui::Div {
    div()
        .font(ui::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.multiline_line_height())
        .font_weight(weight)
        .text_color(color)
        .whitespace_normal()
        .child(text)
}

fn opus_delete_error(
    id: &'static str,
    text: String,
    theme: ui::ResolvedTheme,
) -> Stateful<gpui::Div> {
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
