//! Programmatic input text queueing, prompt helpers, and Studio event routing.

use flowy_library::LibraryEvent;
use flowy_studio::{BillingMode, ConsumptionDim, StudioEvent, StudioSurface};
use gpui::{Context, Entity, Focusable, SharedString, Window};
use gpui_kit::base::input::{InputState, TextareaState};

use super::runtime::cloud_sync::{
    BillingContext, CatalogRefreshInput, CatalogSelectionInput, CloudSyncEvent,
    CloudSyncHostFollowUp, CloudSyncPanelHost, apply_cloud_sync_event_to_panel,
    billing_token, current_local_year_month, detect_billing_mode,
    disconnected_config,
};
use super::{FlowyApp, Section};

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
        self.pending_inputs.set_input(state, text, cx);
    }

    /// Multi-line counterpart of [`FlowyApp::set_input_text`].
    pub(super) fn set_textarea_text(
        &self,
        state: &Entity<TextareaState>,
        text: impl Into<SharedString>,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_inputs.set_textarea(state, text, cx);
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

    /// Installs input text queued by [`FlowyApp::set_input_text`] and child
    /// controllers sharing [`Self::pending_inputs`].
    pub(super) fn apply_pending_input_text(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_inputs.drain(window, cx);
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
                    self.cloud_sync.read(cx).board_credits_dim(),
                    current_local_year_month(),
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
                self.cloud_sync.read(cx).board_credits_dim(),
                current_local_year_month(),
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

    pub(in crate::app) fn disconnected_config() -> flowy_agent::LlmConfig {
        disconnected_config()
    }

    fn current_billing_mode(&self, cx: &Context<'_, Self>) -> BillingMode {
        let llm = self.studio.read(cx).agent.current_config();
        detect_billing_mode(self.auth.read(cx).session(), Some(&llm))
    }

    fn current_billing_token(&self, cx: &Context<'_, Self>) -> Option<String> {
        let llm = self.studio.read(cx).agent.current_config();
        billing_token(self.auth.read(cx).session(), Some(&llm))
    }

    fn with_billing_context<R>(
        &self,
        cx: &mut Context<'_, Self>,
        f: impl FnOnce(&BillingContext<'_>, &mut Context<'_, Self>) -> R,
    ) -> R {
        let session = self.auth.read(cx).session().cloned();
        let (llm, credits, board_credits) = {
            let panel = self.studio.read(cx);
            (
                panel.agent.current_config(),
                panel.credits.clone(),
                panel.board_credits.clone(),
            )
        };
        let billing = BillingContext {
            session: session.as_ref(),
            active_llm: Some(&llm),
            current_credits: &credits,
            current_board_credits: &board_credits,
        };
        f(&billing, cx)
    }

    pub(in crate::app) fn publish_tier_state(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        let models = self.studio.read(cx).catalog.models.clone();
        let (views, plan) = {
            let rt = self.cloud_sync.read(cx);
            (rt.tier_views(&models, self.prefs.model), rt.current_plan())
        };
        self.studio.update(cx, |panel, cx| {
            panel.set_tiers(views, cx);
            panel.plan = plan;
            panel.model = self.prefs.model;
            cx.notify();
        });
    }

    pub(in crate::app) fn select_tier(
        &mut self,
        tier: flowy_agent::Model,
        cx: &mut Context<'_, Self>,
    ) {
        let session = self.auth.read(cx).session().cloned();
        let (agent, models) = {
            let panel = self.studio.read(cx);
            (panel.agent.clone(), panel.catalog.models.clone())
        };
        let input = CatalogSelectionInput {
            session: session.as_ref(),
            agent: &agent,
            models: &models,
            selected_model: self.prefs.model,
        };
        let events = self
            .cloud_sync
            .update(cx, |rt, cx| rt.select_tier(tier, &input, cx));
        self.apply_cloud_sync_events(&events, cx);
    }

    pub(in crate::app) fn apply_selected_tier(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let session = self.auth.read(cx).session().cloned();
        let (agent, models) = {
            let panel = self.studio.read(cx);
            (panel.agent.clone(), panel.catalog.models.clone())
        };
        let input = CatalogSelectionInput {
            session: session.as_ref(),
            agent: &agent,
            models: &models,
            selected_model: self.prefs.model,
        };
        let (tier, events) = self
            .cloud_sync
            .update(cx, |rt, cx| rt.apply_selected_tier(&input, cx));
        self.prefs.model = tier;
        self.apply_cloud_sync_events(&events, cx);
    }

    pub(in crate::app) fn refresh_models(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let session = self.auth.read(cx).session().cloned();
        let (agent_busy, was_cloud_ready) = {
            let panel = self.studio.read(cx);
            (panel.agent.turn_status().is_busy(), panel.cloud_ready)
        };
        let current_model_account = self.prefs.model_account.clone();
        let input = CatalogRefreshInput {
            session: session.as_ref(),
            agent_busy,
            was_cloud_ready,
            current_model_account: &current_model_account,
        };
        let events = self
            .cloud_sync
            .update(cx, |rt, cx| rt.refresh_models(&input, cx));
        self.apply_cloud_sync_events(&events, cx);
    }

    pub(in crate::app) fn sync_billing_mode(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> BillingMode {
        let (mode, events) = self.with_billing_context(cx, |billing, cx| {
            self.cloud_sync
                .update(cx, |rt, cx| rt.sync_billing_mode(billing, cx))
        });
        self.apply_cloud_sync_events(&events, cx);
        mode
    }

    pub(in crate::app) fn refresh_credits(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.with_billing_context(cx, |billing, cx| {
            self.cloud_sync
                .update(cx, |rt, cx| rt.refresh_credits(billing, cx))
        });
        self.apply_cloud_sync_events(&events, cx);
    }

    fn poll_credits_if_capable(&mut self, cx: &mut Context<'_, Self>) {
        let events = self.with_billing_context(cx, |billing, cx| {
            self.cloud_sync
                .update(cx, |rt, cx| rt.poll_credits_if_capable(billing, cx))
        });
        self.apply_cloud_sync_events(&events, cx);
    }

    pub(in crate::app) fn trigger_daily_checkin(
        &mut self,
        force_retry: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.with_billing_context(cx, |billing, cx| {
            self.cloud_sync.update(cx, |rt, cx| {
                rt.trigger_daily_checkin(force_retry, billing, cx)
            })
        });
        self.apply_cloud_sync_events(&events, cx);
    }

    pub(in crate::app) fn refresh_board_credits(
        &mut self,
        dim: ConsumptionDim,
        month: String,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.with_billing_context(cx, |billing, cx| {
            self.cloud_sync.update(cx, |rt, cx| {
                rt.refresh_board_credits(dim, month, billing, cx)
            })
        });
        self.apply_cloud_sync_events(&events, cx);
    }

    pub(in crate::app) fn fetch_turn_usage(
        &mut self,
        turn_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.with_billing_context(cx, |billing, cx| {
            self.cloud_sync
                .update(cx, |rt, cx| rt.fetch_turn_usage(turn_id, billing, cx))
        });
        self.apply_cloud_sync_events(&events, cx);
    }

    pub(in crate::app) fn start_credits_poll(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        self.cloud_sync
            .update(cx, |rt, cx| rt.start_credits_poll(cx));
    }

    fn apply_cloud_sync_events(
        &mut self,
        events: &[CloudSyncEvent],
        cx: &mut Context<'_, Self>,
    ) {
        for event in events {
            self.on_cloud_sync_event(event, cx);
        }
    }

    pub(super) fn on_cloud_sync_event(
        &mut self,
        event: &CloudSyncEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let session_token = self
            .auth
            .read(cx)
            .session()
            .map(|session| session.access_token.clone());
        let current_mode = self.current_billing_mode(cx);
        let current_token = self.current_billing_token(cx);
        let follow_up = {
            let mut host = CloudSyncPanelHost {
                studio: &self.studio,
                cloud_sync: &self.cloud_sync,
                prefs: &mut self.prefs,
                store_root: self.store.root(),
                session_token: session_token.as_deref(),
                on_board_section: self.section == Section::Board,
                current_mode,
                current_token: current_token.as_deref(),
            };
            apply_cloud_sync_event_to_panel(&mut host, event, cx)
        };
        match follow_up {
            CloudSyncHostFollowUp::None => {}
            CloudSyncHostFollowUp::SignOut => self.sign_out(cx),
            CloudSyncHostFollowUp::Notice(key) => self.note(key, cx),
            CloudSyncHostFollowUp::AfterCatalogLoaded => {
                self.publish_tier_state(cx);
                self.apply_selected_tier(cx);
                let _ = self.prefs.save_checked(self.store.root());
            }
            CloudSyncHostFollowUp::RefreshBoardCredits { dim, month } => {
                self.refresh_board_credits(dim, month, cx);
            }
            CloudSyncHostFollowUp::PollCreditsRequested => {
                self.poll_credits_if_capable(cx);
            }
        }
    }
}
