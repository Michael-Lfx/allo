mod auth;
mod bootstrap;
mod creation;
mod init;
mod navigation;
mod notifications;
mod overlays;
mod pa_surface;
mod personalization;
mod render;
mod runtime;
mod settings;
mod shell;
mod skills;
mod state;
mod studio_bridge;

use crate::i18n::{I18n, Locale};
use crate::prefs::Preferences;
use crate::session::SessionStore;
pub use bootstrap::run;
use flowy_library::LibraryPanel;
use flowy_studio::StudioPanel;
use gpui::{Context, Entity, Subscription, Task, Window, prelude::*, px};
use gpui_kit::base::input::InputState;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

#[expect(
    clippy::derive_partial_eq_without_eq,
    reason = "gpui::actions! macro derives PartialEq without Eq"
)]
mod action_defs {
    gpui::actions!(
        flowy,
        [
            SignIn,
            FocusNext,
            FocusPrevious,
            ToggleDock,
            NavigateBack,
            NavigateForward,
            OpenSearch,
            InsertIndent,
        ]
    );
}
pub use action_defs::{
    FocusNext, FocusPrevious, InsertIndent, NavigateBack, NavigateForward,
    OpenSearch, SignIn, ToggleDock,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Login,
    Main,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Studio,
    Board,
    // Computer,
    // Agent,
    Library,
    AiHardware,
    Creation,
    Automation,
    More,
    Skills,
    MySkills,
}

pub struct FlowyApp {
    active_dialog: state::ActiveDialog,
    pub ui: flowy_ui::UiContext,
    pub theme: flowy_ui::ResolvedTheme,
    pub store: SessionStore,
    pub screen: Screen,
    pub section: Section,
    pub dock_visible: bool,
    nav_back: Vec<(Section, bool)>,
    nav_forward: Vec<(Section, bool)>,
    pub notice: Option<&'static str>,
    storage_error: bool,
    auth: Entity<auth::AuthController>,
    pa: pa_surface::PaSurface,
    pub studio: Entity<StudioPanel>,
    /// Explicit Work/creation inspection, never the default assistant.
    inspecting_work: bool,
    automation_view: Entity<flowy_studio::AutomationManagerView>,
    ai_hardware: Entity<flowy_studio::AiHardwareView>,
    library: Entity<LibraryPanel>,
    creation: Entity<creation::CreationDesk>,
    artifact_library:
        Entity<shell::artifact_library::ArtifactLibraryCoordinator>,
    conversation_actions:
        Entity<shell::conversation_actions::ConversationActionController>,
    quick_search: shell::quick_search::QuickSearchState,
    skills: Entity<skills::SkillsController>,
    ota: Entity<runtime::ota::OtaController>,
    setup: Option<Entity<runtime::setup::Setup>>,
    settings: Entity<settings::SettingsController>,
    pub(in crate::app) tasks_drawer_open: bool,
    pub(in crate::app) tasks_drawer_show_all: bool,
    pub(in crate::app) tasks_drawer_page_limit: usize,
    pub(in crate::app) shell_width_px: f32,
    pub(in crate::app) shell_height_px: f32,
    personalization: Entity<personalization::PersonalizationController>,
    pub user_menu: bool,
    notifications: notifications::NotificationCenter,
    pages_open: bool,
    pub prefs: Preferences,
    pub i18n: I18n,
    cloud_sync: Entity<runtime::cloud_sync::CloudSyncRuntime>,
    local_engine: Entity<runtime::local_engine::LocalEngineRuntime>,
    herdsman: Entity<runtime::herdsman::HerdsmanRuntime>,
    service_epoch: u64,
    workspace_picker_generation: u64,
    opus_watch: u64,
    /// Filled into the composer after an opus session opens, when it is empty.
    opus_prompt: Option<String>,
    opus_delete_id: Option<String>,
    opus_delete_title: String,
    opus_delete_busy: bool,
    opus_delete_error: Option<&'static str>,
    opus_delete_generation: u64,
    opus_delete_studio: bool,
    locale_watch: Option<Task<()>>,
    automations: Entity<runtime::automation_runtime::AutomationRuntime>,
    shell_watch: Option<Task<()>>,
    undo_verify_task: Option<(String, Task<()>)>,
    subscriptions: Vec<Subscription>,
    custom_caption_bar: bool,
    appearance_dirty: bool,
    pending_inputs: state::PendingInputQueue,
    memory_return_context: Option<state::MemoryReturnContext>,
}

impl std::fmt::Debug for FlowyApp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlowyApp")
            .field("screen", &self.screen)
            .field("section", &self.section)
            .field("active_dialog", &self.active_dialog)
            .finish_non_exhaustive()
    }
}

// A profile may briefly lack a UID. Never create an alternate email-based
// store or expose an older inbox during that interval.
fn verified_account_key(session: &crate::session::Session) -> Option<String> {
    let uid = session.user_id?;
    let key = crate::disk::account_storage_key(Some(uid), &session.email);
    let origin = flowy_auth::Config::default().effective_base_url();
    // Even the default issuer cannot claim an unmarked UID-only partition.
    Some(crate::disk::fnv1a_hex16(&format!("{key}|{origin}")))
}

impl FlowyApp {
    pub fn note(&mut self, key: &'static str, cx: &mut Context<'_, Self>) {
        self.notice = Some(key);
        self.studio
            .update(cx, |panel, cx| panel.set_notice(Some(key), cx));
        cx.notify();
    }

    fn dismiss_storage_error(&mut self, cx: &mut Context<'_, Self>) {
        self.storage_error = false;
        cx.notify();
    }

    pub fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    pub fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        self.i18n.tf(key, vars)
    }

    /// Shared runtime reset executed at every sign-out and account/service
    /// switch boundary (including `A -> B` and `A -> B -> A`).
    ///
    /// Advances the monotonic `service_epoch`, cancels in-flight async tasks,
    /// durably pauses enabled automations so they never auto-revive, clears
    /// transient host/panel state, and preserves local sessions/profile on disk.
    fn reset_for_service_boundary(
        &mut self,
        clear_auth_and_settings: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.service_epoch = self.service_epoch.wrapping_add(1);
        self.inspecting_work = false;
        self.pa.disconnect(cx);
        self.workspace_picker_generation =
            self.workspace_picker_generation.wrapping_add(1);
        self.cloud_sync
            .update(cx, runtime::cloud_sync::CloudSyncRuntime::reset);
        self.local_engine.update(cx, |rt, _| rt.stop());
        self.studio.read(cx).agent.set_automation_account(None);
        self.automations
            .update(cx, |rt, _| rt.pause_all_for_service_switch());
        self.studio.update(cx, |panel, cx| {
            panel.prepare_for_sign_out(Self::disconnected_config(), cx);
        });
        if clear_auth_and_settings {
            self.auth
                .update(cx, auth::AuthController::reset_for_sign_out);
            self.settings
                .update(cx, settings::SettingsController::reset_for_sign_out);
        }
        self.active_dialog = state::ActiveDialog::None;
        self.opus_prompt = None;
        self.automation_view
            .update(cx, flowy_studio::AutomationManagerView::reset);
        self.personalization.update(
            cx,
            personalization::PersonalizationController::reset_for_sign_out,
        );
        self.conversation_actions.update(
            cx,
            shell::conversation_actions::ConversationActionController::reset_for_sign_out,
        );
        self.artifact_library.update(
            cx,
            shell::artifact_library::ArtifactLibraryCoordinator::reset_for_sign_out,
        );
        self.quick_search.clear_for_boundary();
        self.set_input_text(&self.quick_search.query, "", cx);
        self.dismiss_transient_popovers(cx);
        self.clear_notifications_for_sign_out();
        self.pages_open = false;
        self.notice = None;
        self.undo_verify_task = None;
        self.memory_return_context = None;
        self.studio.update(cx, StudioPanel::reset_session);
        self.skills
            .update(cx, skills::SkillsController::reset_for_sign_out);
        self.sync_studio_skills(cx);
        self.ota.update(cx, |ota, _| ota.reset());
    }

    pub fn sign_out(&mut self, cx: &mut Context<'_, Self>) {
        self.reset_for_service_boundary(true, cx);
        self.screen = Screen::Login;
        self.section = Section::Studio;
        self.dock_visible = true;
        self.nav_back.clear();
        self.nav_forward.clear();
        self.sync_studio_shell_nav(cx);
        cx.notify();
    }

    fn on_auth_event(
        &mut self,
        event: &auth::AuthEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            auth::AuthEvent::ProfileReady => {
                if self.screen == Screen::Main {
                    self.start_automation(cx);
                    self.load_account_notifications(cx);
                    cx.notify();
                }
            }
            auth::AuthEvent::SignedIn(_session) => {
                // Always run the shared service-boundary reset so direct
                // account switches (`A -> B` or `A -> B -> A`) advance
                // `service_epoch`, cancel in-flight work, pause automations,
                // and invalidate prior route confirmations without erasing
                // login-screen pending invites.
                let switching_active_session = self.screen == Screen::Main;
                self.reset_for_service_boundary(false, cx);
                if switching_active_session {
                    self.settings.update(
                        cx,
                        settings::SettingsController::reset_for_sign_out,
                    );
                }
                self.start_automation(cx);
                self.load_account_notifications(cx);
                self.notice = None;
                self.screen = Screen::Main;
                self.sync_studio_shell_nav(cx);
                self.sync_billing_mode(cx);
                self.refresh_models(cx);
                self.refresh_credits(cx);
                self.trigger_daily_checkin(false, cx);
                self.on_herdsman_event(cx);
                self.studio.update(cx, |panel, cx| {
                    panel.dismiss_overlay("model-info", cx);
                });
                self.flush_pending_invite(cx);
                cx.notify();
            }
        }
    }

    fn on_settings_event(
        &mut self,
        event: &settings::SettingsEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            settings::SettingsEvent::CloseSettingsDialog => {
                self.close_settings(cx);
            }
            settings::SettingsEvent::CloseInviteDialog => {
                self.active_dialog = state::ActiveDialog::None;
                cx.notify();
            }
            settings::SettingsEvent::LocaleChanged(locale) => {
                self.choose_locale(*locale, cx);
            }
            settings::SettingsEvent::TogglePref(which) => {
                self.toggle_pref(*which, cx);
            }
            settings::SettingsEvent::SetThemeMode(mode) => {
                self.prefs.theme = *mode;
                self.prefs.save(self.store.root());
                let dark = match mode {
                    crate::prefs::ThemeMode::Dark => true,
                    crate::prefs::ThemeMode::Light => false,
                    crate::prefs::ThemeMode::Auto => self.theme.dark,
                };
                self.refresh_theme_tokens(dark, cx);
                self.appearance_dirty = true;
                cx.notify();
            }
            settings::SettingsEvent::SetAccent(accent) => {
                self.prefs.accent = *accent;
                self.prefs.save(self.store.root());
                self.refresh_theme_tokens(self.theme.dark, cx);
                self.appearance_dirty = true;
                cx.notify();
            }
            settings::SettingsEvent::SetDensity(density) => {
                self.prefs.density = *density;
                self.prefs.save(self.store.root());
                self.refresh_theme_tokens(self.theme.dark, cx);
                self.appearance_dirty = true;
                cx.notify();
            }
            settings::SettingsEvent::SetFontSize(size) => {
                if self.prefs.font_size == *size {
                    return;
                }
                self.prefs.font_size = *size;
                self.prefs.save(self.store.root());
                self.refresh_theme_tokens(self.theme.dark, cx);
                self.appearance_dirty = true;
                cx.notify();
            }
            settings::SettingsEvent::LocalEngineChanged(settings) => {
                if self.prefs.local_engine == *settings {
                    return;
                }
                self.prefs.local_engine.clone_from(settings);
                self.prefs.save(self.store.root());
            }
            settings::SettingsEvent::SignOutRequested => self.sign_out(cx),
            settings::SettingsEvent::Notice(key) => self.note(key, cx),
            settings::SettingsEvent::AboutPageOpened => {
                self.mark_current_ota_notification_read(cx);
            }
            settings::SettingsEvent::OpenEnvironment => {
                self.close_settings(cx);
                self.close_dock_popovers();
                self.prepare_dock_popover_toggle(cx);
                self.studio.update(
                    cx,
                    flowy_studio::StudioPanel::toggle_env_status_popover,
                );
                cx.notify();
            }
            settings::SettingsEvent::OpenSection(Section::More) => {
                self.close_settings(cx);
                self.select_navigation("personalization", Section::More, cx);
            }
            settings::SettingsEvent::OpenSection(section) => {
                self.close_settings(cx);
                self.push_section(*section, cx);
            }
        }
    }

    fn refresh_theme_tokens(&mut self, dark: bool, cx: &mut Context<'_, Self>) {
        let options = Self::theme_options(&self.prefs);
        self.ui
            .theme
            .update(cx, |theme, cx| theme.update(options, dark, cx));
        self.theme = self.ui.theme.read(cx).resolved();
    }

    fn on_ota_event(
        &mut self,
        event: &runtime::ota::OtaEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            runtime::ota::OtaEvent::StatusChanged => cx.notify(),
            runtime::ota::OtaEvent::MarkNotificationRead { version } => {
                self.mark_ota_notification_read(version, cx);
            }
            runtime::ota::OtaEvent::SyncNotification => {
                self.sync_ota_notification(cx);
            }
            runtime::ota::OtaEvent::NotifyUpdate { kind, version } => {
                let (title_key, body_key) = match kind {
                    flowy_shell::NotifyKind::Available => (
                        "shell.notify_update_title",
                        "shell.notify_update_body",
                    ),
                    flowy_shell::NotifyKind::Ready => {
                        ("shell.notify_ready_title", "shell.notify_ready_body")
                    }
                };
                let title = self.t(title_key);
                let body = self.tf(body_key, &[("version", version)]);
                let open = self.t("shell.notify_open");
                flowy_shell::show_update_notification(
                    cx, *kind, &title, &body, &open,
                );
            }
            runtime::ota::OtaEvent::RequestAppQuit => {}
        }
    }

    pub fn receive_invite_code(
        &mut self,
        code: String,
        cx: &mut Context<'_, Self>,
    ) {
        let signed_in = self.screen == Screen::Main;
        let should_open = self
            .settings
            .update(cx, |s, cx| s.receive_invite_code(code, signed_in, cx));
        if should_open {
            self.activate_dialog(state::ActiveDialog::Invite, cx);
        }
    }

    fn flush_pending_invite(&mut self, cx: &mut Context<'_, Self>) {
        let signed_in = self.screen == Screen::Main;
        let should_open = self
            .settings
            .update(cx, |s, cx| s.flush_pending_invite(signed_in, cx));
        if should_open {
            self.activate_dialog(state::ActiveDialog::Invite, cx);
        }
    }

    fn open_settings_page(
        &mut self,
        page: settings::Page,
        cx: &mut Context<'_, Self>,
    ) {
        self.activate_dialog(state::ActiveDialog::Settings, cx);
        self.settings.update(cx, |s, cx| s.open_page(page, cx));
        if page == settings::Page::About {
            self.mark_current_ota_notification_read(cx);
        }
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<'_, Self>) {
        self.active_dialog = state::ActiveDialog::None;
        self.settings
            .update(cx, settings::SettingsController::close_picker);
        cx.notify();
    }

    fn open_invite(&mut self, cx: &mut Context<'_, Self>) {
        self.open_invite_with_status(None, cx);
    }

    fn open_invite_with_status(
        &mut self,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        self.activate_dialog(state::ActiveDialog::Invite, cx);
        self.settings
            .update(cx, |s, cx| s.open_invite_with_status(status, cx));
        cx.notify();
    }

    fn choose_locale(&mut self, locale: Locale, cx: &mut Context<'_, Self>) {
        self.prefs.locale = locale;
        self.i18n.set_locale(locale);
        let i18n = self.i18n.clone();
        self.studio.update(cx, |panel, cx| {
            panel.sync_i18n(i18n, cx);
        });
        let i18n = self.i18n.clone();
        self.automation_view
            .update(cx, |view, cx| view.sync_i18n(i18n, cx));
        self.sync_studio_skills(cx);
        let i18n = self.i18n.clone();
        self.library
            .update(cx, |panel, cx| panel.set_i18n(i18n, cx));
        let i18n = self.i18n.clone();
        self.artifact_library.update(cx, |coord, cx| {
            coord.sync_artifact_preview_locale(&i18n, cx);
        });
        self.settings
            .update(cx, settings::SettingsController::close_picker);
        self.prefs.save(self.store.root());
        self.maybe_refresh_quick_search(cx);
        cx.notify();
    }

    fn toggle_pref(
        &mut self,
        which: settings::PrefToggle,
        cx: &mut Context<'_, Self>,
    ) {
        match which {
            settings::PrefToggle::Notify => {
                self.prefs.notify_browser = !self.prefs.notify_browser;
            }
            settings::PrefToggle::Guardian => {
                self.prefs.guardian_opt_out = !self.prefs.guardian_opt_out;
                self.studio
                    .read(cx)
                    .agent
                    .set_guardian_enabled(!self.prefs.guardian_opt_out);
            }
            settings::PrefToggle::Telemetry => {
                self.prefs.telemetry_opt_out = !self.prefs.telemetry_opt_out;
                if let Some(telemetry) = crate::telemetry() {
                    telemetry.set_opt_out(self.prefs.telemetry_opt_out);
                }
            }
            settings::PrefToggle::LaunchAtLogin => {
                self.prefs.launch_at_login = !self.prefs.launch_at_login;
                let _ = flowy_shell::set_autostart(self.prefs.launch_at_login);
            }
            settings::PrefToggle::Activity => {
                self.prefs.activity = !self.prefs.activity;
            }
            settings::PrefToggle::Creation => {
                self.prefs.creation_enabled = !self.prefs.creation_enabled;
                let enabled = self.prefs.creation_enabled;
                self.studio.update(cx, |panel, _cx| {
                    panel.agent.set_creation_enabled(enabled);
                });
                self.artifact_library.update(cx, |coord, cx| {
                    coord.refresh_opuses(cx);
                });
            }
        }
        self.prefs.save(self.store.root());
        cx.notify();
    }

    fn open_legal(&mut self, doc: state::LegalDoc, cx: &mut Context<'_, Self>) {
        self.activate_dialog(state::ActiveDialog::Legal(doc), cx);
    }

    fn close_legal(&mut self, cx: &mut Context<'_, Self>) {
        self.active_dialog = state::ActiveDialog::None;
        cx.notify();
    }

    fn submit_login(&self, cx: &mut Context<'_, Self>) {
        self.auth.update(cx, auth::AuthController::submit_login);
    }

    #[cfg(test)]
    fn on_otp_changed(&self, cx: &mut Context<'_, Self>) {
        if self.screen != Screen::Login {
            cx.notify();
            return;
        }
        self.auth.update(cx, auth::AuthController::on_otp_changed);
    }

    fn start_update_check(&self, cx: &mut Context<'_, Self>) {
        let locale = self.i18n.locale().code().to_owned();
        self.ota.update(cx, |ota, cx| {
            ota.start_update_check(&locale, cx);
        });
    }

    fn start_update_download(&self, cx: &mut Context<'_, Self>) {
        let locale = self.i18n.locale().code().to_owned();
        self.ota.update(cx, |ota, cx| {
            ota.start_update_download(&locale, cx);
        });
    }

    fn start_update_install(&self, cx: &mut Context<'_, Self>) {
        let locale = self.i18n.locale().code().to_owned();
        self.ota.update(cx, |ota, cx| {
            ota.start_update_install(&locale, cx);
        });
    }

    pub(in crate::app) fn start_automation(&self, cx: &mut Context<'_, Self>) {
        let agent = self.studio.read(cx).agent.clone();
        let session = self.auth.read(cx).session();
        let key = session.and_then(verified_account_key);
        let signed_in = session.is_some();
        self.bind_automation_account(cx);
        self.automations.update(cx, |rt, cx| {
            rt.start(&agent, key.as_deref(), signed_in, cx);
        });
    }

    fn bind_automation_account(&self, cx: &Context<'_, Self>) -> bool {
        // The principal is the signed-in host account, even with a local model
        // or while waiting for the cloud catalog. Never use a JWT or email.
        let issuer = flowy_auth::AuthClient::from_env()
            .config()
            .effective_base_url();
        let key = self.auth.read(cx).session().and_then(|session| {
            flowy_agent::ServiceRouteDescriptor {
                channel: "flowy_cloud".into(),
                issuer: issuer.clone(),
                service: "automation".into(),
                endpoint: issuer,
                verified_subject: Some(format!("uid:{}", session.user_id?)),
                billing_identity: "flowy_cloud_jwt".into(),
                credential_ref_version: None,
            }
            .canonical_route_key()
            .ok()
        });
        let verified = key.is_some();
        self.studio.read(cx).agent.set_automation_account(key);
        verified
    }

    pub(in crate::app) fn stop_automation_runtime(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        self.automations.update(cx, |rt, _| rt.stop());
    }

    pub(in crate::app) fn delete_conversation_automations(
        &self,
        conversation: &str,
        cx: &Context<'_, Self>,
    ) {
        self.automations
            .read(cx)
            .delete_conversation_automations(conversation);
    }

    pub(in crate::app) fn conversation_automation_count(
        &self,
        conversation: &str,
        cx: &Context<'_, Self>,
    ) -> usize {
        self.automations
            .read(cx)
            .conversation_automation_count(conversation)
    }

    pub(in crate::app) fn set_conversation_automations_archived(
        &self,
        conversation: &str,
        archived: bool,
        cx: &Context<'_, Self>,
    ) -> usize {
        self.automations
            .read(cx)
            .set_conversation_automations_archived(conversation, archived)
    }

    pub(in crate::app) fn refresh_automation(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.studio.read(cx).agent.clone();
        let active_session = agent.active_session_id();
        let active_scope = agent.active_context_scope_key();
        let on_automation = self.section == Section::Automation;
        let events = self.automations.read(cx).refresh(
            active_session.as_deref(),
            active_scope.as_deref(),
            on_automation,
        );
        self.apply_automation_events(&events, cx);
    }

    pub(in crate::app) fn handle_automation_action(
        &mut self,
        action: &flowy_studio::AutomationUiAction,
        cx: &mut Context<'_, Self>,
    ) {
        if matches!(action, flowy_studio::AutomationUiAction::StartupSettings) {
            self.open_settings_page(settings::Page::General, cx);
            return;
        }
        let agent = self.studio.read(cx).agent.clone();
        let active_session = agent.active_session_id();
        let active_scope = agent.active_context_scope_key();
        let on_automation = self.section == Section::Automation;
        if let flowy_studio::AutomationUiAction::Recovery(item, _) = action {
            let account =
                self.auth.read(cx).session().and_then(verified_account_key);
            let runtime = self.automations.read(cx);
            if !on_automation
                || self.screen != Screen::Main
                || runtime.service_for_account(account.as_deref()).is_none()
                || !agent.automation_target_is_available(item)
            {
                self.note("auto.unavailable", cx);
                return;
            }
        }
        let events = self.automations.update(cx, |rt, _| {
            rt.handle_automation_action(
                action,
                active_session.as_deref(),
                active_scope.as_deref(),
                on_automation,
            )
        });
        self.apply_automation_events(&events, cx);
    }

    fn apply_automation_events(
        &mut self,
        events: &[runtime::automation_runtime::AutomationRuntimeEvent],
        cx: &mut Context<'_, Self>,
    ) {
        for event in events {
            self.on_automation_event(event, cx);
        }
    }

    fn on_automation_event(
        &mut self,
        event: &runtime::automation_runtime::AutomationRuntimeEvent,
        cx: &mut Context<'_, Self>,
    ) {
        use runtime::automation_runtime::AutomationRuntimeEvent as E;
        match event {
            E::PollTick => self.refresh_automation(cx),
            E::RunsChanged => self.sync_automation_notifications(cx),
            E::PageUpdated(page) => {
                let page = page.clone();
                let session_titles: HashMap<String, String> = if page.is_some()
                {
                    self.studio
                        .read(cx)
                        .agent
                        .list_sessions()
                        .into_iter()
                        .map(|session| (session.id, session.title))
                        .collect()
                } else {
                    HashMap::new()
                };
                self.automation_view.update(cx, |view, cx| {
                    view.set_page(page, session_titles, cx);
                });
            }
            E::ConversationAutomationsUpdated(items) => {
                let items = items.clone();
                self.studio.update(cx, |panel, cx| {
                    panel.set_conversation_automations(items, cx);
                });
            }
            E::Notice(key) => self.note(key, cx),
            E::OpenConversation(sid) => {
                self.focus_current_conversation(sid, cx);
            }
            E::OpenAutomationsPopover { session_id, target } => {
                let active = self.studio.read(cx).agent.active_session_id();
                if active.as_deref() == Some(session_id.as_str()) {
                    if self.section == Section::Studio {
                        self.open_work_inspector(cx);
                    }
                    let target = *target;
                    self.studio.update(cx, |panel, cx| {
                        if panel.surface != flowy_studio::StudioSurface::Chat {
                            panel.set_surface(
                                flowy_studio::StudioSurface::Chat,
                                cx,
                            );
                        }
                        panel.open_automations_popover(target, cx);
                    });
                }
            }
            E::CloseEditor => {
                self.automation_view.update(
                    cx,
                    flowy_studio::AutomationManagerView::close_editor,
                );
            }
        }
    }

    pub(in crate::app) fn sync_studio_skills(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        let chips = self.skills.read(cx).studio_skill_chips();
        self.studio
            .update(cx, |panel, cx| panel.set_installed_skills(chips, cx));
    }

    pub(in crate::app) fn on_skills_event(
        &mut self,
        event: &skills::SkillsEvent,
        cx: &mut Context<'_, Self>,
    ) {
        use skills::SkillsEvent as E;
        match event {
            E::OpenDialog(dialog) => {
                if self.screen == Screen::Main {
                    self.activate_dialog(*dialog, cx);
                }
            }
            E::CloseDialog => {
                if matches!(
                    self.active_dialog,
                    state::ActiveDialog::RemoteSkill
                        | state::ActiveDialog::Skill(_)
                        | state::ActiveDialog::SkillUnlock(_)
                        | state::ActiveDialog::SkillDocs(_)
                        | state::ActiveDialog::SkillScriptConfirm
                ) {
                    self.active_dialog = state::ActiveDialog::None;
                    cx.notify();
                }
            }
            E::OpenSection(section) => {
                if self.screen == Screen::Main {
                    self.push_section(*section, cx);
                }
            }
            E::ToggleCreateMenu => {
                if self.screen != Screen::Main {
                    return;
                }
                let next = !self.skills.read(cx).create_menu();
                self.close_dock_popovers();
                self.prepare_dock_popover_toggle(cx);
                self.skills.update(cx, |s, cx| s.set_create_menu(next, cx));
                cx.notify();
            }
            E::TryInstalledSkill(id) => {
                if self.screen != Screen::Main {
                    return;
                }
                self.active_dialog = state::ActiveDialog::None;
                self.studio.update(cx, |panel, cx| {
                    panel.new_task_with_installed_skill(id, cx);
                });
                self.open_work_inspector(cx);
            }
            E::FillPromptKey(prompt) => {
                if self.screen != Screen::Main {
                    return;
                }
                self.active_dialog = state::ActiveDialog::None;
                self.push_section(Section::Studio, cx);
                self.fill_prompt_key(prompt, cx);
            }
            E::ToggleSaved(key) => {
                if key.is_empty() {
                    return;
                }
                if let Some(index) =
                    self.prefs.skills.iter().position(|item| item == key)
                {
                    self.prefs.skills.remove(index);
                } else {
                    self.prefs.skills.push(key.clone());
                }
                let _ = self.prefs.save_checked(self.store.root());
                cx.notify();
            }
            E::RemoveSaved(key) => {
                let before = self.prefs.skills.len();
                self.prefs.skills.retain(|item| item != key);
                if self.prefs.skills.len() != before {
                    let _ = self.prefs.save_checked(self.store.root());
                    cx.notify();
                }
            }
            E::SyncStudioSkills => {
                let installed = self.skills.read(cx).installed().to_vec();
                self.studio.update(cx, |panel, cx| {
                    panel.set_skill_catalog(installed, cx);
                });
                self.sync_studio_skills(cx);
                self.quick_search.note_skills_changed();
                self.maybe_refresh_quick_search(cx);
            }
            E::Notice(key) => self.note(key, cx),
        }
    }

    pub(in crate::app) fn sync_studio_knowledge_catalog(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        let (entries, bodies) =
            self.personalization.read(cx).knowledge_catalog_projection();
        self.studio.update(cx, |panel, cx| {
            panel.set_knowledge_catalog(entries, bodies, cx);
        });
    }

    /// Opens the shared native Memory Management view inside Personalization
    /// (reusable by Chat / Composer in PR-5).
    pub(in crate::app) fn open_memory_management(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.screen != Screen::Main {
            return;
        }
        self.push_section(Section::More, cx);
        // Returning to an open memory page already reloads it in on_section_changed.
        if self.personalization.read(cx).is_memory_management_open() {
            return;
        }
        self.personalization.update(
            cx,
            personalization::PersonalizationController::open_memory_management,
        );
        cx.notify();
    }

    pub(in crate::app) fn sync_studio_memory_service(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        let (service, open_failed) =
            self.personalization.read(cx).memory_service(cx);
        self.studio.update(cx, |panel, cx| {
            panel.set_memory_service(service, open_failed, cx);
        });
    }

    pub(in crate::app) fn open_memory_management_from_studio(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.screen != Screen::Main {
            return;
        }
        let ctx = {
            let panel = self.studio.read(cx);
            let (root_session_id, matter_id) =
                panel.active_root_session_matter_id();
            state::MemoryReturnContext {
                root_session_id,
                matter_id,
                was_chat: panel.surface == flowy_studio::StudioSurface::Chat,
            }
        };
        self.studio.update(cx, |panel, cx| {
            panel.clear_isolated_memory_qa(cx);
        });
        self.open_memory_management(cx);
        self.memory_return_context = Some(ctx);
    }

    pub(in crate::app) fn return_from_memory_management(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(ctx) = self.memory_return_context.take() else {
            return;
        };
        if self.screen != Screen::Main {
            return;
        }
        if matches!(self.nav_back.last(), Some((Section::Studio, _))) {
            self.nav_back.pop();
        }
        self.section = Section::Studio;
        self.personalization.update(cx, |personalization, cx| {
            personalization.on_section_changed(Section::Studio, cx);
        });
        self.dismiss_transient_popovers(cx);
        self.sync_studio_memory_service(cx);
        if let Some(expected_root) = ctx.root_session_id {
            let (exists_active, active_matches, current_matter) = {
                let panel = self.studio.read(cx);
                let exists = panel
                    .agent
                    .list_sessions()
                    .iter()
                    .any(|s| s.id == expected_root && !s.archived);
                let current_active = panel.agent.active_session_id();
                let current_matter =
                    panel.agent.session_matter_id(&expected_root);
                (
                    exists,
                    current_active.as_deref() == Some(expected_root.as_str()),
                    current_matter,
                )
            };
            if exists_active && active_matches {
                self.studio.update(cx, |panel, cx| {
                    if ctx.was_chat
                        && (panel.agent.has_messages()
                            || panel.is_work_stage_active())
                    {
                        panel
                            .set_surface(flowy_studio::StudioSurface::Chat, cx);
                    }
                    if current_matter != ctx.matter_id {
                        panel.clear_memory_preview(cx);
                    }
                    panel.revalidate_dialogue_memory(cx);
                    panel.focus_composer_on_next_render(cx);
                });
            } else if exists_active {
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(&expected_root, cx);
                    panel.revalidate_dialogue_memory(cx);
                    panel.focus_composer_on_next_render(cx);
                });
            } else {
                // Original session disappeared or was archived — never guess by title.
                let epoch = self.studio.read(cx).agent.service_epoch();
                self.studio.update(cx, StudioPanel::reset_session);
                self.dock_visible = true;
                // `reset_session` queues `StudioEvent::Notice(None)` for flush
                // after this update; defer the notice behind it in the same
                // GPUI effect queue without touching shared `panel/nav.rs`.
                let weak = cx.entity().downgrade();
                cx.defer(move |cx| {
                    let _ = weak.update(cx, |app, cx| {
                        let same_idle_studio = app.screen == Screen::Main
                            && app.section == Section::Studio
                            && app.notice.is_none()
                            && app.studio.read(cx).agent.service_epoch()
                                == epoch
                            && app
                                .studio
                                .read(cx)
                                .agent
                                .active_session_id()
                                .is_none();
                        if same_idle_studio {
                            app.note("updates.source_missing", cx);
                        }
                    });
                });
            }
        } else {
            self.studio.update(cx, |panel, cx| {
                if ctx.was_chat && panel.is_work_stage_active() {
                    panel.set_surface(flowy_studio::StudioSurface::Chat, cx);
                } else {
                    panel.set_surface(flowy_studio::StudioSurface::Home, cx);
                }
                panel.revalidate_dialogue_memory(cx);
                panel.focus_composer_on_next_render(cx);
            });
        }
        self.sync_studio_shell_nav(cx);
        cx.notify();
    }

    pub(in crate::app) fn on_personalization_event(
        &mut self,
        event: &personalization::PersonalizationEvent,
        cx: &mut Context<'_, Self>,
    ) {
        use personalization::PersonalizationEvent as E;
        match event {
            E::OpenDialog(dialog) => {
                if self.screen == Screen::Main {
                    self.activate_dialog(*dialog, cx);
                }
            }
            E::CloseDialog => {
                if matches!(
                    self.active_dialog,
                    state::ActiveDialog::Import
                        | state::ActiveDialog::Knowledge
                        | state::ActiveDialog::MemoryEditor
                        | state::ActiveDialog::MemoryDetail
                        | state::ActiveDialog::MemoryForgetConfirm
                        | state::ActiveDialog::MemorySubjectEditor
                        | state::ActiveDialog::MemoryDiscardConfirm
                ) {
                    self.active_dialog = state::ActiveDialog::None;
                    cx.notify();
                }
            }
            E::KnowledgeCatalogUpdated { entries, bodies } => {
                self.studio.update(cx, |panel, cx| {
                    panel.set_knowledge_catalog(
                        entries.clone(),
                        bodies.clone(),
                        cx,
                    );
                });
            }
            E::OpenMemoryManagement => self.open_memory_management(cx),
            E::CloseMemoryManagement => self.return_from_memory_management(cx),
            E::Notice(key) => self.note(key, cx),
        }
    }

    #[cfg(test)]
    pub(in crate::app) fn open_knowledge_dialog(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.personalization.update(
            cx,
            personalization::PersonalizationController::prepare_knowledge_dialog,
        );
        self.activate_dialog(state::ActiveDialog::Knowledge, cx);
    }
}

fn input_field(
    window: &mut Window,
    cx: &mut Context<'_, FlowyApp>,
) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx))
}

pub(in crate::app) fn product_mark(size: f32) -> gpui::Img {
    static LOGO: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    let image = LOGO.get_or_init(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            crate::brand::logo_png().to_vec(),
        ))
    });
    gpui::img(image.clone()).size(px(size)).rounded(px(6.))
}

#[cfg(test)]
use flowy_studio::StudioSurface;
#[cfg(test)]
use runtime::cloud_sync::{
    catalog_refresh_allowed, credits_state_from_balance,
};
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
mod artifact_tests;
#[cfg(test)]
mod dialogue_memory_tests;
#[cfg(test)]
mod fix05_06_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod ui0c_nav_updates_tests;
