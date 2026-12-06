#![allow(clippy::derive_partial_eq_without_eq)]

mod auth;
mod bootstrap;
mod init;
mod notifications;
mod overlays;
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
use gpui::{
    Context, Entity, Subscription, Task, Window, actions, prelude::*, px,
};
use gpui_kit::base::input::{
    InputBaseState, InputModeKind, InputState, TextareaState,
};
use state::{PersonaState, SkillsState};
use std::sync::{Arc, OnceLock};

actions!(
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
    pub nav_back: Vec<Section>,
    pub nav_forward: Vec<Section>,
    pub notice: Option<&'static str>,
    storage_error: bool,
    auth: Entity<auth::AuthController>,
    pub studio: Entity<StudioPanel>,
    library: Entity<LibraryPanel>,
    library_generation: u64,
    artifact_navigation_generation: u64,
    send_to_composer_generation: u64,
    send_to_composer_in_flight_key: Option<String>,
    artifact_preview: shell::artifact_preview::ArtifactPreviewState,
    session_menu: Option<shell::conversation_actions::SessionMenuState>,
    archive_undo: shell::conversation_actions::ArchiveUndoController,
    conversation_delete: shell::conversation_actions::SessionDeleteState,
    conversation_rename: shell::conversation_actions::SessionRenameState,
    quick_search: shell::quick_search::QuickSearchState,
    skills: SkillsState,
    ota: Entity<runtime::ota::OtaController>,
    settings: Entity<settings::SettingsController>,
    pub(crate) tasks_open: bool,
    pub(crate) persona: PersonaState,
    pub user_menu: bool,
    notifications: notifications::NotificationCenter,
    pub prefs: Preferences,
    pub(crate) dock_resize: Option<flowy_ui::PanelResizeDrag>,
    pub i18n: I18n,
    cloud_sync: Entity<runtime::cloud_sync::CloudSyncRuntime>,
    workspace_picker_generation: u64,
    locale_watch: Option<Task<()>>,
    automations: Entity<runtime::automation_runtime::AutomationRuntime>,
    shell_watch: Option<Task<()>>,
    subscriptions: Vec<Subscription>,
    custom_caption_bar: bool,
    appearance_dirty: bool,
    pending_inputs: state::PendingInputQueue,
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

    pub fn sign_out(&mut self, cx: &mut Context<'_, Self>) {
        self.cloud_sync
            .update(cx, runtime::cloud_sync::CloudSyncRuntime::reset);
        self.studio.update(cx, |panel, cx| {
            panel.prepare_for_sign_out(Self::disconnected_config(), cx);
        });
        self.auth
            .update(cx, auth::AuthController::reset_for_sign_out);
        self.set_automation_signed_in(false, cx);
        self.active_dialog = state::ActiveDialog::None;
        self.settings
            .update(cx, settings::SettingsController::reset_for_sign_out);
        self.screen = Screen::Login;
        self.section = Section::Studio;
        self.dock_visible = true;
        self.nav_back.clear();
        self.nav_forward.clear();
        self.persona.status = None;
        self.dismiss_transient_popovers(cx);
        self.clear_notifications_for_sign_out();
        self.archive_undo.clear();
        self.notice = None;
        self.studio.update(cx, StudioPanel::reset_session);
        self.sync_studio_shell_nav(cx);
        self.skills.category = None;
        self.skills.cards.clear();
        self.sync_studio_skills(cx);
        self.skills.loading = false;
        self.skills.unavailable = false;
        self.skills.exhausted = false;
        self.skills.generation = self.skills.generation.wrapping_add(1);
        self.skills.task = None;
        self.skills.search_task = None;
        self.skills.opened = None;
        self.ota.update(cx, |ota, _| ota.reset());
        cx.notify();
    }

    fn on_auth_event(
        &mut self,
        event: &auth::AuthEvent,
        cx: &mut Context<'_, Self>,
    ) {
        match event {
            auth::AuthEvent::SignedIn(_session) => {
                self.set_automation_signed_in(true, cx);
                self.load_account_notifications(cx);
                self.notice = None;
                self.screen = Screen::Main;
                self.sync_studio_shell_nav(cx);
                self.sync_billing_mode(cx);
                self.refresh_models(cx);
                self.refresh_credits(cx);
                self.trigger_daily_checkin(false, cx);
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
            settings::SettingsEvent::SignOutRequested => self.sign_out(cx),
            settings::SettingsEvent::Notice(key) => self.note(key, cx),
            settings::SettingsEvent::AboutPageOpened => {
                self.mark_current_ota_notification_read(cx);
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
        self.sync_studio_skills(cx);
        let i18n = self.i18n.clone();
        self.library
            .update(cx, |panel, cx| panel.set_i18n(i18n, cx));
        self.sync_artifact_preview_locale(cx);
        self.settings
            .update(cx, settings::SettingsController::close_picker);
        self.prefs.save(self.store.root());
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
        let signed_in = self.auth.read(cx).is_signed_in();
        self.automations
            .update(cx, |rt, cx| rt.start(&agent, signed_in, cx));
    }

    pub(in crate::app) fn set_automation_signed_in(
        &self,
        signed_in: bool,
        cx: &Context<'_, Self>,
    ) {
        self.automations.read(cx).set_signed_in(signed_in);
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
        let active_session = self.studio.read(cx).agent.active_session_id();
        let on_automation = self.section == Section::Automation;
        let events = self
            .automations
            .read(cx)
            .refresh(active_session.as_deref(), on_automation);
        self.apply_automation_events(&events, cx);
    }

    pub(in crate::app) fn handle_automation_action(
        &mut self,
        action: &flowy_studio::AutomationUiAction,
        cx: &mut Context<'_, Self>,
    ) {
        let active_session = self.studio.read(cx).agent.active_session_id();
        let on_automation = self.section == Section::Automation;
        let events = self.automations.update(cx, |rt, _| {
            rt.handle_automation_action(
                action,
                active_session.as_deref(),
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
                self.studio.update(cx, |panel, cx| {
                    panel.set_automation_page(page, cx);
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
                self.push_section(Section::Studio, cx);
                self.studio.update(cx, |panel, cx| {
                    panel.open_session(sid, cx);
                });
            }
            E::OpenAutomationsPopover { session_id, target } => {
                let active = self.studio.read(cx).agent.active_session_id();
                if active.as_deref() == Some(session_id.as_str()) {
                    let target = *target;
                    self.studio.update(cx, |panel, cx| {
                        panel.open_automations_popover(target, cx);
                    });
                }
            }
            E::CloseEditor => {
                self.studio.update(cx, StudioPanel::close_automation_editor);
            }
        }
    }
}

fn input_field(
    window: &mut Window,
    cx: &mut Context<'_, FlowyApp>,
) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx))
}

/// Multi-line fields need their own state type; the kit keeps the single-line
/// and multi-line engines separate.
fn textarea_field(
    window: &mut Window,
    cx: &mut Context<'_, FlowyApp>,
) -> Entity<TextareaState> {
    cx.new(|cx| TextareaState::new(window, cx))
}

fn place<M: InputModeKind>(
    window: &mut Window,
    field: &Entity<InputBaseState<M>>,
    text: &str,
    cx: &mut Context<'_, FlowyApp>,
) {
    field.update(cx, |state, cx| state.set_value(text, window, cx));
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
mod test_support;
#[cfg(test)]
mod tests;
