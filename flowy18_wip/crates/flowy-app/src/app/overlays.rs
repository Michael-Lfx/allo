//! Overlay/popover/dialog dismissal coordination, notification center host
//! forwarding, and dock resize tracking.

use gpui::{Context, Pixels, Point};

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
#[cfg(test)]
use crate::notifications::NotificationAction;
use crate::notifications::NotificationTab;

impl FlowyApp {
    pub(super) const fn close_dock_popovers(&mut self) {
        self.user_menu = false;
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
            }
            _ => {}
        }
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
                    self.push_section(Section::Studio, cx);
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
        self.updates.return_snapshot = None;
        self.push_section(Section::Studio, cx);
        self.studio
            .update(cx, flowy_studio::StudioPanel::open_primary_router);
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
                    self.push_section(Section::Studio, cx);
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
}
