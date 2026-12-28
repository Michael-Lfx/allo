//! Programmatic input text queueing, prompt helpers, and Studio event routing.

use flowy_library::LibraryEvent;
use flowy_studio::{BillingMode, ConsumptionDim, StudioEvent, StudioSurface};
use gpui::{AppContext as _, Context, Entity, Focusable, SharedString, Window};
use gpui_kit::base::input::InputState;

use super::runtime::cloud_sync::{
    BillingContext, CatalogRefreshInput, CatalogSelectionInput, CloudSyncEvent,
    CloudSyncHostFollowUp, CloudSyncPanelHost, apply_cloud_sync_event_to_panel,
    billing_token, current_local_year_month, detect_billing_mode,
    disconnected_config,
};
use super::runtime::local_engine::{self, LocalEngineEvent};
use super::{FlowyApp, Screen, Section};

use super::{pa_surface::Connection, runtime::background_worker};
use flowy_pa_client::{
    account_client,
    gateway::Gateway,
    window::{AccountClosed, PaWindow},
};

impl FlowyApp {
    fn pa_uid(&self, cx: &Context<'_, Self>) -> Option<i64> {
        self.auth
            .read(cx)
            .session()
            .and_then(|session| session.user_id)
            .filter(|uid| *uid > 0)
    }

    fn pa_route(&self) -> Option<flowy_agent::TierSpec> {
        flowy_agent::CLOUD_TIERS
            .iter()
            .find(|row| row.tier == self.prefs.model)
            .copied()
    }

    // All three tiers share a route list. Switching tiers should neither
    // cancel work nor require rebuilding a mounted conversation.
    pub(super) fn pa_route_enabled(&self, cx: &Context<'_, Self>) -> bool {
        self.pa
            .route
            .zip(self.pa_route())
            .is_some_and(|(bound, selected)| {
                bound.cloud_model_ids == selected.cloud_model_ids
                    && self.pa.gateway.as_ref().is_none_or(Gateway::has_route)
                    && if self.pa.catalog_received {
                        self.cloud_sync.read(cx).effective_tier()
                            >= selected.required_level
                    } else {
                        bound.required_level >= selected.required_level
                    }
            })
    }

    // Called only after the session/generation check in panel_sync. Also
    // apply a refresh that completed while the PA connection was opening.
    fn refresh_pa_routes(&self, cx: &Context<'_, Self>) {
        if self.pa.catalog_received
            && let Some(gateway) = &self.pa.gateway
        {
            let tier = self.cloud_sync.read(cx).effective_tier();
            let cloud = self
                .studio
                .read(cx)
                .catalog
                .models
                .iter()
                .filter(|model| {
                    self.pa.route.is_some_and(|r| {
                        r.cloud_model_ids.contains(&model.id.as_str())
                    })
                })
                .map(|m| flowy_auth::CloudModel {
                    id: m.id.clone(),
                    endpoint: m.endpoint.clone(),
                    min_tier_level: i32::from(m.min_tier_level),
                    max_tokens: m.max_tokens,
                    context_window: m.context_window,
                    ..Default::default()
                })
                .collect();
            gateway.refresh_catalog(&flowy_auth::AvailableModels {
                cloud,
                effective_model_tier: i32::from(tier),
            });
        }
    }

    pub(super) fn sync_pa_binding(&mut self, cx: &mut Context<'_, Self>) {
        if self.pa.owner.is_some()
            && (self.screen != Screen::Main || self.pa.owner != self.pa_uid(cx))
        {
            self.pa.disconnect(cx);
            return;
        }
        let route = self.pa_route();
        if let Some(view) = self.pa.window() {
            let enabled = self.pa_route_enabled(cx);
            if view.read(cx).route_current() != enabled {
                view.update(cx, |v, cx| v.set_route_current(enabled, cx));
            }
        } else if self.pa.route != route && self.pa.owner.is_some() {
            // Do not mount a late connection opened for an earlier selection.
            self.pa.connection = Connection::Idle;
        }
    }

    fn connect_pa(&mut self, uid: i64, cx: &mut Context<'_, Self>) {
        let epoch = self.service_epoch;
        let root = self.store.root().to_path_buf();
        let handle = self.studio.read(cx).agent.runtime_handle();
        self.pa.owner = Some(uid);
        self.pa.route = self.pa_route();
        let Some(route) = self.pa.route else {
            self.pa.connection = Connection::Failed("notice.model_unavailable");
            return;
        };
        // Gateway discovery uses blocking HTTP. Only the connected client
        // shares the app runtime, never the legacy agent's dispatch path.
        let job = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-pa-bind",
            move || {
                let gateway = Gateway::connect_account(
                    &root,
                    uid,
                    route.cloud_model_ids,
                    route.required_level,
                )
                .ok()?;
                let client =
                    account_client(gateway.clone(), &root.join("pa"), handle)
                        .ok()?;
                Some((gateway, client))
            },
            |_| None,
            move |app, client, cx| {
                if app.screen != Screen::Main
                    || app.service_epoch != epoch
                    || app.pa_uid(cx) != Some(uid)
                    || app.pa_route() != Some(route)
                {
                    return;
                }
                app.pa.connection = if let Some((gateway, client)) = client {
                    app.pa.gateway = Some(gateway);
                    app.refresh_pa_routes(cx);
                    Connection::Ready(client)
                } else {
                    Connection::Failed("notice.agent_failed")
                };
                cx.notify();
            },
        );
        if let Some(job) = job {
            self.pa.connection = Connection::Connecting { _job: job };
        }
    }

    pub(super) fn prepare_pa_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let uid = self.pa_uid(cx);
        let Some(uid) = uid else { return };
        match std::mem::take(&mut self.pa.connection) {
            Connection::Idle => self.connect_pa(uid, cx),
            Connection::Ready(client) => {
                let view =
                    cx.new(|cx| PaWindow::new_embedded(client, window, cx));
                if !self.pa_route_enabled(cx) {
                    view.update(cx, |v, cx| v.set_route_current(false, cx));
                }
                let closed = cx.subscribe(
                    &view,
                    |app, source, _: &AccountClosed, cx| {
                        if app.pa.window().as_ref() == Some(&source) {
                            app.pa.connection = Connection::Failed(
                                "notice.route_identity_unverified",
                            );
                            cx.notify();
                        }
                    },
                );
                if let Some(text) = self.pa.draft.take() {
                    view.update(cx, |view, cx| view.fill_prompt(&text, cx));
                }
                self.pa.connection = Connection::Mounted {
                    view,
                    _closed: closed,
                };
            }
            connection => self.pa.connection = connection,
        }
    }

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
        if self.screen != Screen::Main
            || self.section != Section::Studio
            || self.inspecting_work
            || !self.pa_route_enabled(cx)
        {
            return;
        }
        if let Some(view) = self.pa.window() {
            view.update(cx, flowy_pa_client::window::PaWindow::send_prompt);
        } else {
            self.note("notice.agent_failed", cx);
        }
    }

    pub fn fill_prompt(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        self.pa.queue_draft(self.screen, text, cx);
    }

    pub fn fill_prompt_key(
        &mut self,
        key: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        self.inspecting_work = false;
        self.pa.queue_draft(self.screen, &self.t(key), cx);
    }

    pub(super) fn sync_studio_surface(&mut self, cx: &mut Context<'_, Self>) {
        let notice = self.notice;
        match self.section {
            Section::Studio => {
                let active_chat_root = self.studio.update(cx, |panel, cx| {
                    panel.close_all_popovers();
                    panel.close_board_drawer(cx);
                    panel.set_surface(StudioSurface::Chat, cx);
                    panel.set_notice(notice, cx);
                    panel
                        .agent
                        .active_session_id()
                        .map(|id| panel.agent.root_session_id(&id))
                });
                if self.inspecting_work
                    && let Some(root_id) = active_chat_root
                {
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
            Section::Automation
            | Section::Library
            | Section::Creation
            | Section::AiHardware => {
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
            self.nav_back.push((Section::Board, false));
            self.nav_forward.clear();
            self.inspecting_work = true;
            self.section = Section::Studio;
            self.sync_studio_shell_nav(cx);
            return true;
        }
        if self.section == Section::Studio && surface == StudioSurface::Board {
            self.nav_back.push((Section::Studio, self.inspecting_work));
            self.nav_forward.clear();
            self.section = Section::Board;
            self.dismiss_idle_chat_source_memory_dialog(cx);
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
            StudioEvent::TierSelected(pick) => {
                self.select_tier(pick, cx);
            }
            StudioEvent::RefreshModels => {
                self.refresh_models(cx);
                self.refresh_credits(cx);
            }
            StudioEvent::TurnFinished => {
                self.refresh_credits(cx);
                self.load_library(cx);
                self.on_herdsman_event(cx);
                self.maybe_refresh_quick_search(cx);
            }
            StudioEvent::PendingCardRaised {
                session_id,
                card_id,
            } => {
                self.maybe_notify_card(session_id, card_id, cx);
            }
            StudioEvent::TurnFailed => {
                self.maybe_notify_turn_finished(true, None, cx);
                self.maybe_refresh_quick_search(cx);
            }
            StudioEvent::SessionResultSettled(result) => {
                self.maybe_notify_turn_finished(false, Some(&result.title), cx);
                self.on_session_result_settled(result, cx);
                self.maybe_refresh_quick_search(cx);
            }
            StudioEvent::SessionOpened(root_session_id) => {
                self.mark_session_notifications_read(root_session_id, cx);
                self.refresh_automation(cx);
                let in_flight_for_session = self
                    .undo_verify_task
                    .as_ref()
                    .is_some_and(|(origin, _)| {
                        let agent = &self.studio.read(cx).agent;
                        origin == root_session_id
                            || agent.root_session_id(origin) == *root_session_id
                    });
                self.studio.update(cx, |panel, cx| {
                    panel.set_verify_undo_in_flight(in_flight_for_session, cx);
                });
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
            StudioEvent::ArtifactsChanged => {
                self.load_library(cx);
                self.maybe_refresh_quick_search(cx);
            }
            StudioEvent::Initialized => {
                self.reconcile_notifications(cx);
                self.maybe_refresh_quick_search(cx);
            }
            StudioEvent::SessionsChanged => {
                self.load_library(cx);
                self.maybe_refresh_quick_search(cx);
                cx.notify();
            }
            StudioEvent::SkillsChanged => {
                let catalog = self.studio.read(cx).skill_catalog();
                self.skills.update(cx, |skills, cx| {
                    skills.set_installed_catalog(catalog, cx);
                });
                self.sync_studio_skills(cx);
                self.quick_search.note_skills_changed();
                self.maybe_refresh_quick_search(cx);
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
            StudioEvent::SyncTurnUsage(req) => {
                self.sync_turn_usage(req.clone(), cx);
            }
            StudioEvent::ShellNav(cmd) => {
                self.handle_shell_nav(*cmd, cx);
            }
            StudioEvent::UndoVerifiedMutation {
                session_id,
                run_id,
                task_id,
                target_wal_seq,
            } => {
                self.start_undo_verified_mutation(
                    session_id.clone(),
                    run_id.clone(),
                    task_id.clone(),
                    *target_wal_seq,
                    cx,
                );
            }
            StudioEvent::OpenMemoryManagement => {
                self.open_memory_management_from_studio(cx);
            }
            StudioEvent::OpenLibrary => {
                self.push_section(Section::Library, cx);
            }
            StudioEvent::SaveMessageAsMemory(source) => {
                if self.screen == Screen::Main {
                    let agent = self.studio.read(cx).agent.clone();
                    let source = source.clone();
                    self.personalization.update(cx, |p, cx| {
                        p.open_memory_editor_from_chat(agent, source, cx);
                    });
                }
            }
        }
        if section_synced {
            cx.notify();
        }
    }

    fn start_undo_verified_mutation(
        &mut self,
        session_id: String,
        run_id: String,
        task_id: String,
        target_wal_seq: u64,
        cx: &mut Context<'_, Self>,
    ) {
        if self.undo_verify_task.is_some() {
            return;
        }
        let agent = self.studio.read(cx).agent.clone();
        let origin_session = if session_id.trim().is_empty() {
            let Some(active) = agent.active_session_id() else {
                return;
            };
            active
        } else {
            session_id
        };
        let origin_root = agent.root_session_id(&origin_session);
        self.studio.update(cx, |panel, cx| {
            panel.set_verify_undo_in_flight(true, cx);
        });
        self.note("verify.summary.undo_requested", cx);
        let log_run_id = run_id;
        let log_task_id = task_id.clone();
        let worker_session = origin_session.clone();
        let origin_for_apply = origin_session.clone();
        let origin_root_for_apply = origin_root;
        let expected_service_epoch = self.service_epoch;
        let spawned = crate::app::runtime::background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-undo-wal",
            move || {
                agent.undo_verified_mutation(
                    &worker_session,
                    &task_id,
                    target_wal_seq,
                )
            },
            |failure| Err(failure.to_string()),
            move |app, outcome, cx| {
                if app.service_epoch != expected_service_epoch {
                    return;
                }
                app.undo_verify_task = None;
                let still_on_origin = app
                    .studio
                    .read(cx)
                    .agent
                    .active_session_id()
                    .is_some_and(|cur| {
                        cur == origin_for_apply
                            || app.studio.read(cx).agent.root_session_id(&cur)
                                == origin_root_for_apply
                    });
                if still_on_origin {
                    app.studio.update(cx, |panel, cx| {
                        panel.set_verify_undo_in_flight(false, cx);
                        panel.refresh_verify_summary(cx);
                    });
                }
                match outcome {
                    Ok(report) => {
                        tracing::info!(
                            target: "flowy.app.verify",
                            run_id = %log_run_id,
                            task_id = %log_task_id,
                            steps = report.steps_executed,
                            files = report.files_mutated,
                            "verified mutation rollback succeeded"
                        );
                        if still_on_origin {
                            app.note("verify.summary.undo_succeeded", cx);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "flowy.app.verify",
                            run_id = %log_run_id,
                            task_id = %log_task_id,
                            error = %error,
                            "verified mutation rollback failed"
                        );
                        if still_on_origin {
                            app.note("verify.summary.undo_failed", cx);
                        }
                    }
                }
            },
        );
        self.undo_verify_task = spawned.map(|task| (origin_session, task));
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
        let expected_service_epoch = self.service_epoch;
        cx.spawn(async move |weak, cx| {
            let result = picked.await;
            let prompt_focus = weak
                .update(cx, |app, cx| {
                    if app.service_epoch != expected_service_epoch
                        || app.workspace_picker_generation != generation
                        || app.section != Section::Studio
                        || app.studio.read(cx).surface == StudioSurface::Board
                        || app.studio.read(cx).is_work_stage_active()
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
        let (mut views, plan) = {
            let rt = self.cloud_sync.read(cx);
            (rt.tier_views(&models, self.prefs.model), rt.current_plan())
        };
        let selected_local = self.prefs.herdsman_model.clone();
        if !selected_local.is_empty() {
            for view in &mut views {
                if view.tier == flowy_agent::Model::Local
                    && view.local_model.is_none()
                {
                    view.selected = false;
                }
            }
        }
        let snapshot = self.herdsman.read(cx).snapshot();
        for model in snapshot.models {
            let selected = self.prefs.model == flowy_agent::Model::Local
                && selected_local == model.id;
            let subtitle = match model.context_limit {
                Some(limit) => self.tf(
                    "model.local_context",
                    &[("count", &limit.to_string())],
                ),
                None => self.t("model.local_running"),
            };
            let mut view = flowy_studio::TierView {
                tier: flowy_agent::Model::Local,
                selected,
                ..flowy_studio::TierView::blank()
            };
            view.title = Some(model.id.clone());
            view.subtitle = Some(subtitle);
            view.local_model = Some(model.id);
            views.push(view);
        }
        let label = if self.prefs.model == flowy_agent::Model::Local {
            selected_local
        } else {
            String::new()
        };
        self.studio.update(cx, |panel, cx| {
            let label_changed = panel.local_model_name != label;
            panel.local_model_name = label;
            panel.set_tiers(views, cx);
            panel.plan = plan;
            panel.model = self.prefs.model;
            if label_changed {
                cx.notify();
            }
        });
    }

    pub(in crate::app) fn select_cloud_tier(
        &mut self,
        tier: flowy_agent::Model,
        cx: &mut Context<'_, Self>,
    ) {
        self.select_tier(
            &flowy_studio::TierPick {
                tier,
                local_model: None,
            },
            cx,
        );
    }

    pub(in crate::app) fn select_tier(
        &mut self,
        pick: &flowy_studio::TierPick,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(id) = pick.local_model.as_deref() {
            let _ = self.use_herdsman_model(id, true, cx);
            self.publish_tier_state(cx);
            return;
        }
        if pick.tier == flowy_agent::Model::Local {
            self.prefs.herdsman_model.clear();
            self.prefs.save(self.store.root());
            self.select_local_engine(cx);
            self.publish_tier_state(cx);
            return;
        }
        let tier = pick.tier;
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
        let applied = events
            .iter()
            .any(|event| matches!(event, CloudSyncEvent::TierApplied { .. }));
        self.apply_cloud_sync_events(&events, cx);
        if applied {
            self.prefs.herdsman_model.clear();
            self.prefs.save(self.store.root());
            self.local_engine.update(cx, |rt, _| rt.stop());
            self.publish_tier_state(cx);
            self.quick_search.clear_for_boundary();
            self.maybe_refresh_quick_search(cx);
        }
    }

    /// Point chat at one running Herdsman model. Returns false when that
    /// model is not in the latest successful poll, or a turn is in progress
    /// and the route would have to change.
    fn use_herdsman_model(
        &mut self,
        id: &str,
        announce: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let busy = self.studio.read(cx).agent.turn_status().is_busy();
        if busy {
            return self.prefs.model == flowy_agent::Model::Local
                && self.prefs.herdsman_model == id;
        }
        let snapshot = self.herdsman.read(cx).snapshot();
        let Some(link) = snapshot.link.clone() else {
            return false;
        };
        let Some(model) =
            snapshot.models.iter().find(|model| model.id == id).cloned()
        else {
            return false;
        };
        let config = super::runtime::herdsman::herdsman_config(&link, &model);
        let current = self.studio.read(cx).agent.current_config();
        if self.prefs.model == flowy_agent::Model::Local
            && self.prefs.herdsman_model == id
            && current.base_url == config.base_url
            && current.model == config.model
            && current.api_key == config.api_key
            && current.context_window == config.context_window
            && current.supports_vision == config.supports_vision
        {
            if announce {
                self.accept_open_chat_on_herdsman_route(cx);
            }
            return true;
        }
        let agent = self.studio.read(cx).agent.clone();
        if agent
            .apply_config_with_route(
                config.clone(),
                Some(herdsman_service_route(&config)),
            )
            .is_err()
        {
            if announce {
                self.note("notice.model_unavailable", cx);
            }
            return false;
        }
        self.local_engine.update(cx, |runtime, _| runtime.stop());
        self.prefs.model = flowy_agent::Model::Local;
        id.clone_into(&mut self.prefs.herdsman_model);
        self.prefs.save(self.store.root());
        self.studio
            .update(cx, flowy_studio::StudioPanel::notify_cloud_ready);
        self.sync_billing_mode(cx);
        // The open conversation follows this route. Other conversations stay gated.
        self.accept_open_chat_on_herdsman_route(cx);
        if announce {
            self.note("notice.herdsman_ready", cx);
        }
        true
    }

    /// Records DM-08 confirmation for the open conversation under the Herdsman
    /// route that was just applied. The model menu choice is that confirmation;
    /// the shell only asks again when a different conversation is opened.
    fn accept_open_chat_on_herdsman_route(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(session_id) = self.studio.read(cx).agent.active_session_id()
        else {
            return;
        };
        let agent = self.studio.read(cx).agent.clone();
        let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = agent.session_route_status(&session_id)
        else {
            return;
        };
        if agent.confirm_session_route(&confirmation).is_err() {
            return;
        }
        if self.notice == Some("notice.route_confirmation_required") {
            self.notice = None;
        }
        self.studio.update(cx, |panel, cx| {
            if panel.notice == Some("notice.route_confirmation_required") {
                panel.set_notice(None, cx);
            }
        });
    }

    fn reconcile_herdsman(&mut self, cx: &mut Context<'_, Self>) {
        let wanted = self.prefs.herdsman_model.clone();
        if wanted.is_empty() {
            return;
        }
        let snapshot = self.herdsman.read(cx).snapshot();
        if !snapshot.models_known {
            return;
        }
        if snapshot.models.iter().any(|model| model.id == wanted) {
            let _ = self.use_herdsman_model(&wanted, false, cx);
            return;
        }
        if self.studio.read(cx).agent.turn_status().is_busy() {
            return;
        }
        let was_selected = self.prefs.model == flowy_agent::Model::Local;
        self.prefs.herdsman_model.clear();
        if was_selected {
            self.prefs.model = flowy_agent::Model::Lite;
            self.prefs.save(self.store.root());
            self.apply_selected_tier(cx);
            self.note("notice.herdsman_lost", cx);
        } else {
            self.prefs.save(self.store.root());
        }
    }

    pub(super) fn on_herdsman_event(&mut self, cx: &mut Context<'_, Self>) {
        if self.screen == Screen::Main {
            self.reconcile_herdsman(cx);
        }
        self.publish_tier_state(cx);
    }

    fn select_local_engine(&mut self, cx: &mut Context<'_, Self>) {
        if !local_engine::dev_surface_enabled()
            || self.studio.read(cx).agent.turn_status().is_busy()
        {
            return;
        }
        let settings = self.prefs.local_engine.clone();
        let started = self
            .local_engine
            .update(cx, |rt, cx| rt.start(&settings, cx));
        match started {
            Ok(()) if self.local_engine.read(cx).is_starting() => {
                self.note("notice.local_engine_starting", cx);
            }
            Ok(()) => {}
            Err(key) => self.note(key, cx),
        }
    }

    pub(super) fn on_local_engine_event(
        &mut self,
        event: &LocalEngineEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if self.screen != super::Screen::Main {
            return;
        }
        let route = match event {
            LocalEngineEvent::Ready(route) => route.clone(),
            LocalEngineEvent::Failed(key) => {
                self.note(key, cx);
                return;
            }
        };
        let agent = self.studio.read(cx).agent.clone();
        let service_route = local_engine_service_route(&route);
        if let Err(key) =
            agent.apply_config_with_route(route, Some(service_route))
        {
            self.local_engine.update(cx, |rt, _| rt.stop());
            self.note(key, cx);
            return;
        }
        self.prefs.model = flowy_agent::Model::Local;
        self.prefs.save(self.store.root());
        self.quick_search.clear_for_boundary();
        self.maybe_refresh_quick_search(cx);
        self.publish_tier_state(cx);
        self.studio
            .update(cx, flowy_studio::StudioPanel::notify_cloud_ready);
        self.sync_billing_mode(cx);
        self.note("notice.local_engine_ready", cx);
    }

    pub(in crate::app) fn apply_selected_tier(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.prefs.model == flowy_agent::Model::Local
            && !self.prefs.herdsman_model.is_empty()
        {
            let id = self.prefs.herdsman_model.clone();
            let _ = self.use_herdsman_model(&id, false, cx);
            self.publish_tier_state(cx);
            return;
        }
        if self.prefs.model == flowy_agent::Model::Local {
            let route = self.local_engine.read(cx).ready_route().cloned();
            if let Some(route) = route {
                // A catalog refresh clears `cloud_ready`; keep the local
                // route instead of falling back to a cloud tier.
                let agent = self.studio.read(cx).agent.clone();
                let service_route = local_engine_service_route(&route);
                let applied = agent
                    .apply_config_with_route(route, Some(service_route))
                    .is_ok();
                if applied {
                    self.quick_search.clear_for_boundary();
                    self.maybe_refresh_quick_search(cx);
                    self.studio.update(
                        cx,
                        flowy_studio::StudioPanel::notify_cloud_ready,
                    );
                    return;
                }
            }
        }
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

    pub(in crate::app) fn sync_turn_usage(
        &mut self,
        req: flowy_studio::TurnUsageSyncRequest,
        cx: &mut Context<'_, Self>,
    ) {
        let events = self.with_billing_context(cx, |billing, cx| {
            self.cloud_sync
                .update(cx, |rt, cx| rt.sync_turn_usage(req, billing, cx))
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
        let current_partition = self
            .cloud_sync
            .read(cx)
            .active_turn_usage_partition()
            .map(ToOwned::to_owned);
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
                current_turn_usage_partition: current_partition.as_deref(),
            };
            apply_cloud_sync_event_to_panel(&mut host, event, cx)
        };
        match follow_up {
            CloudSyncHostFollowUp::None => {}
            CloudSyncHostFollowUp::SignOut => self.sign_out(cx),
            CloudSyncHostFollowUp::Notice(key) => self.note(key, cx),
            CloudSyncHostFollowUp::AfterCatalogLoaded => {
                self.pa.catalog_received = true;
                self.refresh_pa_routes(cx);
                self.publish_tier_state(cx);
                self.apply_selected_tier(cx);
                let _ = self.prefs.save_checked(self.store.root());
            }
            CloudSyncHostFollowUp::RefreshBoardCredits { dim, month } => {
                self.refresh_board_credits(dim, month, cx);
            }
            CloudSyncHostFollowUp::SyncVisibleBoardTurnUsage => {
                self.studio.update(cx, |panel, cx| {
                    panel.sync_visible_board_turn_usage(false, cx);
                });
            }
            CloudSyncHostFollowUp::PollCreditsRequested => {
                self.poll_credits_if_capable(cx);
            }
        }
        if matches!(
            event,
            CloudSyncEvent::PublishTiers { .. }
                | CloudSyncEvent::TierApplied { .. }
                | CloudSyncEvent::TierApplyFailed { .. }
        ) {
            self.publish_tier_state(cx);
        }
    }
}

fn local_engine_service_route(
    config: &flowy_agent::LlmConfig,
) -> flowy_agent::ServiceRouteDescriptor {
    device_service_route(config, "local_engine")
}

fn herdsman_service_route(
    config: &flowy_agent::LlmConfig,
) -> flowy_agent::ServiceRouteDescriptor {
    let mut route = device_service_route(config, "herdsman");
    // The local bearer authenticates the loopback endpoint and can rotate on
    // each status frame. It is not a different account. Fingerprint the
    // endpoint so a refresh does not bump the service epoch and wipe the
    // confirmation for the open conversation.
    route.credential_ref_version =
        flowy_agent::CredentialRefVersion::from_secret(&config.base_url);
    route
}

fn device_service_route(
    config: &flowy_agent::LlmConfig,
    channel: &str,
) -> flowy_agent::ServiceRouteDescriptor {
    flowy_agent::ServiceRouteDescriptor {
        channel: channel.to_owned(),
        issuer: "local-device".to_owned(),
        service: config.provider.clone(),
        endpoint: config.base_url.clone(),
        verified_subject: Some("local-device".to_owned()),
        billing_identity: channel.to_owned(),
        credential_ref_version: config
            .api_key
            .as_deref()
            .and_then(flowy_agent::CredentialRefVersion::from_secret),
    }
}

#[cfg(test)]
mod herdsman_route_tests {
    use super::herdsman_service_route;
    use flowy_agent::LlmConfig;

    #[test]
    fn herdsman_route_stays_put_when_the_local_bearer_changes() {
        let first = herdsman_service_route(&LlmConfig::for_local_engine(
            "http://127.0.0.1:18080/v1",
            "bearer-a",
            "Qwen",
        ));
        let rotated = herdsman_service_route(&LlmConfig::for_local_engine(
            "http://127.0.0.1:18080/v1",
            "bearer-b",
            "Qwen",
        ));
        let moved = herdsman_service_route(&LlmConfig::for_local_engine(
            "http://127.0.0.1:18081/v1",
            "bearer-a",
            "Qwen",
        ));
        let first_key = first.canonical_route_key().ok();
        let rotated_key = rotated.canonical_route_key().ok();
        let moved_key = moved.canonical_route_key().ok();
        assert!(first_key.is_some());
        assert_eq!(first_key, rotated_key);
        assert_ne!(first_key, moved_key);
    }
}
