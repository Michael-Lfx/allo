//! Programmatic input text queueing, prompt helpers, and Studio event routing.

use flowy_studio::library::LibraryEvent;
use flowy_studio::{StudioEvent, StudioSurface};
use gpui::{Context, Entity, Focusable, SharedString, Window};
use gpui_kit::base::input::{InputState, TextareaState};

use super::{FlowyApp, PendingText, Section, runtime};

impl FlowyApp {
    /// Queue programmatic text for an input field.
    ///
    /// The GPUI Kit editing engine installs text through `set_value`, which
    /// needs a `&mut Window`. Most call sites — async callbacks, action
    /// handlers, locale switches — have none, so the text is applied at the
    /// top of `render`, where the window exists.
    ///
    /// Takes `&self` on purpose: callers pass one of their own
    /// `Entity<InputState>` fields, and a `&mut self` receiver would make that
    /// argument a borrow conflict.
    pub(super) fn set_input_text(
        &self,
        state: &Entity<InputState>,
        text: impl Into<SharedString>,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_input_text
            .borrow_mut()
            .push(PendingText::Single(state.clone(), text.into()));
        cx.notify();
    }

    /// Multi-line counterpart of [`FlowyApp::set_input_text`].
    pub(super) fn set_textarea_text(
        &self,
        state: &Entity<TextareaState>,
        text: impl Into<SharedString>,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_input_text
            .borrow_mut()
            .push(PendingText::Multi(state.clone(), text.into()));
        cx.notify();
    }

    /// Write a line break into a multi-line field.
    ///
    /// The app binds plain Enter to the composer's submit action for every
    /// `Input`-context editor, and a multi-line field carries that same
    /// context. The field's own key context sits on an ancestor, so it loses
    /// to the focused element on keymap depth; the field forwards the action
    /// into the editor instead, which keeps Enter a line break here and a
    /// submit in the composer.
    #[expect(
        clippy::unused_self,
        reason = "keeps the call site reading as an app command; the body only forwards to the field state"
    )]
    pub(super) fn insert_line_break(
        &self,
        state: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        state.update(cx, |state, cx| state.insert("\n", window, cx));
    }

    /// Installs input text queued by [`FlowyApp::set_input_text`].
    pub(super) fn apply_pending_input_text(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let pending =
            std::mem::take(&mut *self.pending_input_text.borrow_mut());
        for queued in pending {
            match queued {
                PendingText::Single(state, text) => {
                    state.update(cx, |state, cx| {
                        state.set_value(text, window, cx);
                    });
                }
                PendingText::Multi(state, text) => {
                    state.update(cx, |state, cx| {
                        state.set_value(text, window, cx);
                    });
                }
            }
        }
    }

    pub fn send_prompt(&mut self, cx: &mut Context<'_, Self>) {
        tracing::debug!(
            target: "flowy.prompt",
            stage = "FlowyApp::send_prompt",
            "enter"
        );
        self.sync_studio_surface(cx);
        self.studio
            .update(cx, flowy_studio::StudioPanel::send_prompt);
    }

    pub fn fill_prompt(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        self.studio
            .update(cx, |panel, cx| panel.fill_prompt(text, cx));
    }

    pub fn fill_prompt_key(
        &mut self,
        key: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        self.studio
            .update(cx, |panel, cx| panel.fill_prompt_key(key, cx));
    }

    pub fn clear_thread(&mut self, cx: &mut Context<'_, Self>) {
        self.studio
            .update(cx, flowy_studio::StudioPanel::clear_thread);
    }

    pub(super) fn sync_studio_surface(&mut self, cx: &mut Context<'_, Self>) {
        let notice = self.notice;
        match self.section {
            Section::Studio => {
                let active_chat_root = self.studio.update(cx, |panel, cx| {
                    // Enter the currently selected session when returning from
                    // another section, but never on launch: an existing
                    // history must not pull the app back into the last thread.
                    let surface = if panel.session_opened_by_user()
                        && panel.agent.has_messages()
                    {
                        StudioSurface::Chat
                    } else {
                        StudioSurface::Home
                    };
                    panel.close_all_popovers();
                    panel.close_board_drawer(cx);
                    panel.set_surface(surface, cx);
                    panel.set_notice(notice, cx);
                    (surface == StudioSurface::Chat)
                        .then(|| {
                            panel
                                .agent
                                .active_session_id()
                                .map(|id| panel.agent.root_session_id(&id))
                        })
                        .flatten()
                });
                if let Some(root_id) = active_chat_root {
                    self.mark_session_notifications_read(&root_id, cx);
                }
            }
            Section::Board => {
                self.studio.update(cx, |panel, cx| {
                    panel.open_board(cx);
                    panel.set_notice(notice, cx);
                });
                self.refresh_board_credits(
                    self.board_credits_dim,
                    runtime::cloud_sync::current_local_year_month(),
                    cx,
                );
            }
            Section::Automation => {
                self.studio.update(cx, |panel, cx| {
                    panel.close_all_popovers();
                    panel.close_board_drawer(cx);
                    panel.set_surface(StudioSurface::Automation, cx);
                    panel.set_notice(notice, cx);
                });
                self.refresh_automation(cx);
                self.mark_automation_notifications_read(cx);
            }
            Section::Library => {
                self.studio.update(cx, |panel, cx| {
                    panel.close_all_popovers();
                    panel.close_board_drawer(cx);
                    panel.set_notice(notice, cx);
                });
            }
            Section::More | Section::Skills | Section::MySkills => {
                self.studio.update(cx, |panel, cx| {
                    panel.close_all_popovers();
                    panel.close_board_drawer(cx);
                    panel.set_notice(notice, cx);
                });
            }
        }
    }

    /// Reconciles `FlowyApp.section` when `StudioPanel` enters or leaves
    /// `StudioSurface::Board` (e.g. Chat drawer "View full Progress Board" or
    /// Board "Open chat" / "New task"), keeping sidebar selection and
    /// Back/Forward history synchronized.
    pub(super) fn sync_section_from_studio(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let surface = self.studio.read(cx).surface;
        if self.section == Section::Board && surface != StudioSurface::Board {
            self.nav_back.push(Section::Board);
            self.nav_forward.clear();
            self.section = Section::Studio;
            self.sync_studio_shell_nav(cx);
            return true;
        }
        if self.section == Section::Studio && surface == StudioSurface::Board {
            self.nav_back.push(Section::Studio);
            self.nav_forward.clear();
            self.section = Section::Board;
            self.sync_studio_shell_nav(cx);
            self.refresh_board_credits(
                self.board_credits_dim,
                runtime::cloud_sync::current_local_year_month(),
                cx,
            );
            return true;
        }
        false
    }

    pub(super) fn on_studio_event(
        &mut self,
        event: &StudioEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let section_synced = self.sync_section_from_studio(cx);
        match event {
            StudioEvent::Automation(action) => {
                self.handle_automation_action(action, cx);
            }
            StudioEvent::Notice(notice) => {
                // Events are delivered after the current action. Reconcile the
                // panel again so a navigation action cannot restore stale text
                // between emitting this event and handling it here.
                if *notice == Some("notice.session_storage_failed") {
                    self.storage_error = true;
                    self.notice = None;
                } else {
                    self.notice = *notice;
                }
                let notice = self.notice;
                self.studio
                    .update(cx, |panel, cx| panel.set_notice(notice, cx));
                cx.notify();
            }
            StudioEvent::ModelChanged {
                model,
                plan,
                model_info_version,
            } => {
                self.prefs.model = *model;
                self.prefs.plan = *plan;
                self.prefs.model_info_version.clone_from(model_info_version);
                self.prefs.save(self.store.root());
                // Legacy model-info events must not restore BYOK/environment configuration.
                cx.notify();
            }
            StudioEvent::TierSelected(tier) => {
                self.select_tier(*tier, cx);
            }
            StudioEvent::RefreshModels => {
                self.refresh_models(cx);
                self.refresh_credits(cx);
            }
            StudioEvent::TurnFinished => {
                self.refresh_credits(cx);
                self.load_library(cx);
                self.maybe_notify_turn_finished(cx);
            }
            StudioEvent::SessionResultSettled(result) => {
                self.on_session_result_settled(result, cx);
            }
            StudioEvent::SessionOpened(root_session_id) => {
                self.mark_session_notifications_read(root_session_id, cx);
                self.refresh_automation(cx);
            }
            StudioEvent::PreviewArtifact(id) => {
                self.open_artifact_preview(id, cx);
            }
            StudioEvent::PreviewLocalFile(request) => {
                self.open_local_file_preview(request, cx);
            }
            StudioEvent::SaveArtifact(id) => self.save_artifact_as(id, cx),
            StudioEvent::LocateArtifactSource {
                session_id,
                artifact_id,
            } => self.library_event(
                &LibraryEvent::LocateSourceRequested {
                    session_id: session_id.clone(),
                    artifact_id: artifact_id.clone(),
                },
                cx,
            ),
            StudioEvent::ArtifactsChanged => self.load_library(cx),
            StudioEvent::Initialized => {
                self.reconcile_notifications(cx);
            }
            StudioEvent::SessionsChanged => {
                self.load_library(cx);
                cx.notify();
            }
            StudioEvent::SkillsChanged => {
                self.skills.installed = self.studio.read(cx).skill_catalog();
                self.sync_studio_skills(cx);
                cx.notify();
            }
            StudioEvent::OpenSessionMenu {
                session_id,
                position,
            } => {
                self.open_session_menu_at(session_id, *position, cx);
            }
            StudioEvent::ToggleSessionMenu {
                session_id,
                anchor_id,
            } => {
                self.toggle_session_menu_anchored(
                    session_id,
                    anchor_id.clone(),
                    cx,
                );
            }
            StudioEvent::PickDraftWorkspace => {
                self.pick_draft_workspace_folder(cx);
            }
            StudioEvent::DrawerWidthChanged(width) => {
                self.prefs.drawer_width =
                    crate::prefs::clamp_drawer_width(*width);
                self.prefs.save(self.store.root());
                cx.notify();
            }
            StudioEvent::RefreshBoardCredits { dim, month } => {
                self.refresh_board_credits(*dim, month.clone(), cx);
            }
            StudioEvent::RetryDailyCheckin => {
                self.trigger_daily_checkin(true, cx);
            }
            StudioEvent::FetchTurnUsage { turn_id } => {
                self.fetch_turn_usage(turn_id.clone(), cx);
            }
            StudioEvent::ShellNav(cmd) => {
                self.handle_shell_nav(*cmd, cx);
            }
        }
        if section_synced {
            cx.notify();
        }
    }

    fn pick_draft_workspace_folder(&mut self, cx: &Context<'_, Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.t("project.folder").into()),
        });
        self.workspace_picker_generation =
            self.workspace_picker_generation.wrapping_add(1);
        let generation = self.workspace_picker_generation;
        cx.spawn(async move |weak, cx| {
            let result = picked.await;
            let prompt_focus = weak
                .update(cx, |app, cx| {
                    if app.workspace_picker_generation != generation
                        || app.section != Section::Studio
                        || app.studio.read(cx).surface != StudioSurface::Home
                    {
                        return None;
                    }
                    let mut focus = None;
                    match result {
                        Ok(Ok(Some(mut paths))) => {
                            if let Some(folder) = paths.pop() {
                                let bound =
                                    app.studio.update(cx, |panel, cx| {
                                        panel.bind_draft_workspace(&folder, cx)
                                    });
                                if bound.is_ok() {
                                    focus = Some(
                                        app.studio
                                            .read(cx)
                                            .prompt
                                            .read(cx)
                                            .focus_handle(cx),
                                    );
                                }
                            }
                        }
                        Ok(Ok(None)) => {}
                        _ => {
                            app.studio.update(cx, |panel, cx| {
                                panel.note("project.invalid_folder", cx);
                            });
                        }
                    }
                    cx.notify();
                    focus
                })
                .ok()
                .flatten();
            if let Some(focus) = prompt_focus {
                let window = cx.update(|cx| cx.active_window());
                if let Some(window) = window {
                    let _ = window.update(cx, |_, window, cx| {
                        window.focus(&focus, cx);
                    });
                }
            }
        })
        .detach();
    }
}
