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

use crate::i18n::I18n;
use crate::prefs::Preferences;
use crate::session::SessionStore;
pub use bootstrap::run;
use flowy_studio::StudioPanel;
use flowy_studio::library::LibraryPanel;
use gpui::{
    Context, Entity, SharedString, Subscription, Task, Window, actions,
    prelude::*, px,
};
use gpui_kit::base::input::{
    InputBaseState, InputModeKind, InputState, TextareaState,
};
use state::{
    AppearanceState, AuthState, InviteState, PersonaState, SettingsState,
    SkillsState,
};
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

/// One field's programmatic text, waiting for the window that `set_value` needs.
///
/// Single-line and multi-line fields carry distinct editing states in the kit,
/// so the queue keeps both shapes rather than duplicating the drain loop.
enum PendingText {
    Single(Entity<InputState>, SharedString),
    Multi(Entity<TextareaState>, SharedString),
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
    auth: AuthState,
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
    pub ota: runtime::ota::OtaController,
    pub(crate) settings: SettingsState,
    pub(crate) invite: InviteState,
    pub(crate) tasks_open: bool,
    pub(crate) persona: PersonaState,
    pub(crate) appearance: AppearanceState,
    pub user_menu: bool,
    pub(crate) notification_popover: bool,
    pub(crate) notification_tab: crate::notifications::NotificationTab,
    pub(crate) notifications: crate::notifications::NotificationInbox,
    pub(crate) last_automation_runs_rev: u64,
    pub prefs: Preferences,
    pub(crate) dock_resize: Option<flowy_ui::PanelResizeDrag>,
    pub i18n: I18n,
    catalog_task: Option<Task<()>>,
    catalog_generation: u64,
    workspace_picker_generation: u64,
    catalog_loading: bool,
    /// Highest unexpired plan tier from the cloud catalog (`effectiveModelTier`).
    effective_tier: u8,
    applied_tier: Option<flowy_agent::Model>,
    credits_task: Option<Task<()>>,
    credits_generation: u64,
    credits_poll: Option<Task<()>>,
    board_credits_task: Option<Task<()>>,
    board_credits_generation: u64,
    board_credits_dim: flowy_studio::ConsumptionDim,
    checkin_task: Option<Task<()>>,
    checkin_generation: u64,
    checkin_completed_day: Option<(i32, u32, u32)>,
    turn_usage_generation: u64,
    turn_usage_tasks: std::collections::HashMap<String, Task<()>>,
    locale_watch: Option<Task<()>>,
    automations: runtime::automation::AutomationState,
    shell_watch: Option<Task<()>>,
    subscriptions: Vec<Subscription>,
    pub(super) custom_caption_bar: bool,
    /// Programmatic input text waiting for a window; see [`FlowyApp::set_input_text`].
    pending_input_text: std::cell::RefCell<Vec<PendingText>>,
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

pub(super) fn product_mark(size: f32) -> gpui::Img {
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
