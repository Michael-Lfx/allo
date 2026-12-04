#![allow(clippy::derive_partial_eq_without_eq)]

mod auth;
mod bootstrap;
mod notifications;
mod personalization;
mod runtime;
mod settings;
mod shell;
mod skills;
mod state;

use crate::i18n::I18n;
use crate::prefs::Preferences;
use crate::session::SessionStore;
pub use bootstrap::run;
use flowy_studio::library::{LibraryEvent, LibraryPanel};
use flowy_studio::{StudioEvent, StudioPanel, StudioSurface};
use gpui::{
    Context, Entity, Focusable, SharedString, Subscription, Task, Window,
    WindowAppearance, actions, div, prelude::*, px,
};
use gpui_kit::base::input::{
    Copy, InputBaseState, InputEvent, InputModeKind, InputState, TextareaState,
};
use state::{
    AppearanceState, AuthState, InviteState, LoginPhase, LoginStep,
    PersonaState, SettingsState, SkillsState,
};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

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

/// Horizontal offset from the bell trigger's outer edge: clears the 15px dock
/// footer inset + resize handle + sidebar divider while leaving ~7px breathing room.
const BELL_POPOVER_GAP: gpui::Pixels = px(22.);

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

    fn activate_dialog(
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

    fn close_overlay(&mut self, scope: &str, cx: &mut Context<'_, Self>) {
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

    fn new(
        store: SessionStore,
        system_dark: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let app_window_id = window.window_handle().window_id();
        let custom_caption_bar = flowy_ui::should_render_custom_caption_bar(
            cfg!(target_os = "macos"),
            cfg!(target_os = "windows"),
            window.window_decorations(),
        );
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            system_dark,
            "enter"
        );
        let session = store.load();
        let screen = if session.is_some() {
            Screen::Main
        } else {
            Screen::Login
        };
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new::SessionStore::load",
            signed_in = session.is_some(),
            ?screen,
            "session"
        );
        let prefs = Preferences::load(store.root());
        let ui = flowy_ui::UiContext::new(
            Self::theme_options(&prefs),
            system_dark,
            cx,
        );
        let theme = ui.theme.read(cx).resolved();
        let model_info_open =
            screen == Screen::Main && prefs.shows_model_info();
        let mut i18n = I18n::embedded(crate::brand::product());
        i18n.set_locale(prefs.locale);
        if let Some(dir) = I18n::dev_dir() {
            i18n.reload_dir(&dir);
        }
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            locale = %prefs.locale.code(),
            "ui + i18n ready"
        );
        let email = input_field(window, cx);
        let code = input_field(window, cx);
        let settings_query = input_field(window, cx);
        let invite_email = input_field(window, cx);
        let invite_book = settings::invite::load(store.root());
        let saved = crate::persona::load(store.root());
        let nickname = input_field(window, cx);
        let occupation = input_field(window, cx);
        let about = textarea_field(window, cx);
        let instructions = textarea_field(window, cx);
        let import_paste = textarea_field(window, cx);
        let knowledge_name = input_field(window, cx);
        let knowledge_usage = input_field(window, cx);
        let knowledge_body = textarea_field(window, cx);
        let font_size_field = input_field(window, cx);
        let skills_query = input_field(window, cx);
        let quick_search_query = input_field(window, cx);
        let conversation_rename_input = input_field(window, cx);
        let mine_skills_query = input_field(window, cx);
        place(window, &nickname, &saved.nickname, cx);
        place(window, &occupation, &saved.occupation, cx);
        place(window, &about, &saved.about, cx);
        place(window, &instructions, &saved.instructions, cx);
        place(window, &font_size_field, &prefs.font_size.to_string(), cx);
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            "→ StudioPanel::new"
        );
        let studio = {
            let product = crate::brand::product();
            let store_root = store.root().to_path_buf();
            let i18n = i18n.clone();
            let model = prefs.model;
            let plan = prefs.plan;
            let model_info_version = prefs.model_info_version.clone();
            // The cloud model catalog owns the live LLM config. Never fall back
            // to environment/BYOK configuration here.
            let llm = Self::disconnected_config();
            let drawer_width = prefs.drawer_width;
            let ui = ui.clone();
            cx.new(move |cx| {
                let config = flowy_studio::StudioConfig {
                    product,
                    i18n,
                    model,
                    plan,
                    model_info_version,
                    model_info_open,
                    store_root,
                    llm,
                    drawer_width,
                };
                let mut panel = if cfg!(test) {
                    // The deterministic GPUI harness uses the synchronous
                    // constructor; production restores storage in the background.
                    StudioPanel::new(config, ui, window, cx)
                } else {
                    StudioPanel::new_background(config, ui, window, cx)
                };
                panel.set_host_owns_global_popovers(true);
                panel
            })
        };
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            "→ LibraryPanel::new"
        );
        let library = {
            let i18n = i18n.clone();
            let ui = ui.clone();
            cx.new(move |cx| {
                let mut panel = LibraryPanel::new(Vec::new(), i18n, ui, cx);
                panel.set_host_top_bar(true);
                panel.set_loading(true, cx);
                panel
            })
        };
        let subscriptions = vec![
            cx.on_app_quit(|app, cx| {
                // Stop scheduled automation runs and drop the worker before
                // flushing agent state so no background run races shutdown.
                app.stop_automation_runtime();
                // Run bounded graceful shutdown synchronously inside `on_app_quit`
                // so GPUI's 200ms async `SHUTDOWN_TIMEOUT` does not abort
                // `persist_index()` or finalizing delivery commits mid-flight.
                let agent = app.studio.read(cx).agent.clone();
                agent.set_automation_service(None);
                agent
                    .prepare_shutdown_with_timeout(Duration::from_millis(1200));
                async {}
            }),
            cx.subscribe(&library, |app, _, event: &LibraryEvent, cx| {
                app.library_event(event, cx);
            }),
            cx.subscribe(
                &ui.overlays,
                |app, _, event: &flowy_ui::OverlayEvent, cx| {
                    let flowy_ui::OverlayEvent::CloseRequested {
                        scope, ..
                    } = event;
                    app.close_overlay(scope.as_ref(), cx);
                },
            ),
            cx.observe(&studio, |app, _, cx| {
                app.sync_section_from_studio(cx);
                let studio = app.studio.read(cx);
                if studio.has_global_status_popover()
                    || studio.active_board_modal_scope().is_some()
                {
                    app.close_dock_popovers();
                    app.session_menu = None;
                    app.skills.create_menu = false;
                    app.library.update(
                        cx,
                        flowy_studio::library::LibraryPanel::close_popup,
                    );
                }
                cx.notify();
            }),
            cx.observe(&library, |app, _, cx| {
                if app.library.read(cx).popup_scope().is_some() {
                    app.close_dock_popovers();
                    app.session_menu = None;
                    app.skills.create_menu = false;
                    if app.studio.read(cx).has_global_status_popover() {
                        app.studio.update(cx, |panel, cx| {
                            panel.close_all_popovers();
                            cx.notify();
                        });
                    }
                }
                cx.notify();
            }),
            cx.observe(&ui.overlays, |_, _, cx| cx.notify()),
            cx.observe(&ui.theme, |app, _, cx| {
                app.theme = app.ui.theme.read(cx).resolved();
                cx.notify();
            }),
            cx.subscribe(&email, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&code, |app, _, _: &InputEvent, cx| {
                app.on_otp_changed(cx);
            }),
            cx.subscribe(&settings_query, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&invite_email, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&nickname, |app, _, _: &InputEvent, cx| {
                app.touch_profile(cx);
            }),
            cx.subscribe(&occupation, |app, _, _: &InputEvent, cx| {
                app.touch_profile(cx);
            }),
            cx.subscribe(&about, |app, _, _: &InputEvent, cx| {
                app.touch_profile(cx);
            }),
            cx.subscribe(&instructions, |app, _, _: &InputEvent, cx| {
                app.touch_profile(cx);
            }),
            cx.subscribe(&import_paste, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&knowledge_name, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&knowledge_usage, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&knowledge_body, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&font_size_field, |app, _, _: &InputEvent, cx| {
                app.touch_font_size(cx);
            }),
            cx.subscribe(&skills_query, |app, _, _: &InputEvent, cx| {
                app.touch_skills_query(cx);
            }),
            cx.subscribe(
                &quick_search_query,
                |app, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        app.quick_search.selected = 0;
                        app.quick_search.scroll.scroll_to_item(0);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe(
                &conversation_rename_input,
                |app, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        app.conversation_rename.error = None;
                        cx.notify();
                    }
                },
            ),
            {
                let weak = cx.entity().downgrade();
                cx.intercept_keystrokes(move |event, window, cx| {
                    if window.window_handle().window_id() != app_window_id
                        || event.input_preference
                            == gpui::InputPreference::CharacterInput
                    {
                        return;
                    }
                    let ks = &event.keystroke;
                    if ks.modifiers.control
                        || ks.modifiers.alt
                        || ks.modifiers.platform
                        || ks.modifiers.function
                    {
                        return;
                    }
                    enum QuickSearchKey {
                        Move(isize),
                        Scope(isize),
                    }
                    let action = match ks.key.as_str() {
                        "up" if !ks.modifiers.shift => QuickSearchKey::Move(-1),
                        "down" if !ks.modifiers.shift => {
                            QuickSearchKey::Move(1)
                        }
                        "tab" => QuickSearchKey::Scope(if ks.modifiers.shift {
                            -1
                        } else {
                            1
                        }),
                        _ => return,
                    };
                    let handled = weak
                        .update(cx, |app, cx| {
                            if app.active_dialog
                                != state::ActiveDialog::QuickSearch
                            {
                                return false;
                            }
                            match action {
                                QuickSearchKey::Move(delta) => {
                                    app.move_quick_search_selection(delta, cx);
                                }
                                QuickSearchKey::Scope(delta) => {
                                    app.cycle_quick_search_scope(
                                        delta, window, cx,
                                    );
                                }
                            }
                            true
                        })
                        .unwrap_or(false);
                    if handled {
                        cx.stop_propagation();
                    }
                })
            },
            cx.subscribe(&mine_skills_query, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&studio, |app, _, event: &StudioEvent, cx| {
                app.on_studio_event(event, cx);
            }),
        ];
        let initial_installed_skills = studio.read(cx).skill_catalog();
        let mut app = Self {
            active_dialog: state::ActiveDialog::None,
            ui,
            theme,
            store,
            screen,
            section: Section::Studio,
            dock_visible: true,
            nav_back: Vec::new(),
            nav_forward: Vec::new(),
            notice: None,
            storage_error: false,
            auth: AuthState {
                session,
                email,
                code,
                step: LoginStep::Email,
                phase: LoginPhase::Idle,
                message: None,
                pending_req_no: None,
                attempted_code: String::new(),
                cooldown_left: 0,
                generation: 0,
                task: None,
                cooldown_task: None,
            },
            studio,
            library,
            library_generation: 0,
            artifact_navigation_generation: 0,
            artifact_preview:
                shell::artifact_preview::ArtifactPreviewState::default(),
            session_menu: None,
            archive_undo:
                shell::conversation_actions::ArchiveUndoController::default(),
            conversation_delete:
                shell::conversation_actions::SessionDeleteState::default(),
            conversation_rename:
                shell::conversation_actions::SessionRenameState::new(
                    conversation_rename_input,
                ),
            quick_search: shell::quick_search::QuickSearchState::new(
                quick_search_query,
            ),
            skills: SkillsState {
                create_menu: false,
                importing: false,
                import_error: None,
                category: None,
                query: skills_query,
                cards: Vec::new(),
                cursor: None,
                loading: false,
                unavailable: false,
                exhausted: false,
                generation: 0,
                task: None,
                search_task: None,
                opened: None,
                scroll: gpui::ScrollHandle::new(),
                auto_pages: 0,
                follow_armed: std::cell::Cell::new(false),
                empty_follows: 0,
                follow_mark: 0,
                installed: initial_installed_skills,
                mine_query: mine_skills_query,
                mine_tab: state::MySkillsTab::default(),
                mine_selected: None,
                install: None,
                install_task: None,
                catalog_task: None,
                script_confirm: None,
            },
            ota: runtime::ota::OtaController::new(),
            settings: SettingsState {
                page: settings::Page::General,
                picker: settings::Picker::None,
                query: settings_query,
            },
            invite: InviteState {
                panel: settings::invite::InviteTab::Share,
                status: None,
                code: invite_book.code,
                inbound_code: None,
                pending_open: false,
                emails: invite_book.emails,
                email: invite_email,
            },
            tasks_open: true,
            persona: PersonaState {
                tab: personalization::Tab::Profile,
                status: None,
                knowledge: saved.knowledge,
                nickname,
                occupation,
                about,
                instructions,
                import_paste,
                knowledge_name,
                knowledge_usage,
                knowledge_body,
            },
            appearance: AppearanceState {
                known: false,
                forced: None,
                font_size_field,
            },
            user_menu: false,
            notification_popover: false,
            notification_tab: crate::notifications::NotificationTab::All,
            notifications: crate::notifications::NotificationInbox::default(),
            last_automation_runs_rev: 0,
            prefs,
            dock_resize: None,
            i18n,
            catalog_task: None,
            catalog_generation: 0,
            workspace_picker_generation: 0,
            catalog_loading: false,
            effective_tier: 0,
            applied_tier: None,
            credits_task: None,
            credits_generation: 0,
            credits_poll: None,
            board_credits_task: None,
            board_credits_generation: 0,
            board_credits_dim: flowy_studio::ConsumptionDim::Day,
            checkin_task: None,
            checkin_generation: 0,
            checkin_completed_day: None,
            turn_usage_generation: 0,
            turn_usage_tasks: std::collections::HashMap::new(),
            locale_watch: None,
            automations: runtime::automation::AutomationState::default(),
            shell_watch: None,
            subscriptions,
            custom_caption_bar,
            pending_input_text: std::cell::RefCell::new(Vec::new()),
        };
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            "→ refresh_models / refresh_credits"
        );
        app.sync_studio_shell_nav(cx);
        app.sync_billing_mode(cx);
        app.refresh_models(cx);
        app.refresh_credits(cx);
        app.trigger_daily_checkin(false, cx);
        app.start_credits_poll(cx);
        app.start_automation(cx);
        app.load_account_notifications(cx);
        app.load_library(cx);
        app.sync_studio_skills(cx);
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            ?screen,
            "done"
        );
        app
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
    fn insert_line_break(
        &self,
        state: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        state.update(cx, |state, cx| state.insert("\n", window, cx));
    }

    /// Installs input text queued by [`FlowyApp::set_input_text`].
    fn apply_pending_input_text(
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

    fn sync_studio_surface(&mut self, cx: &mut Context<'_, Self>) {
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

    fn on_studio_event(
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
            }
            StudioEvent::PreviewArtifact(id) => {
                self.open_artifact_preview(id, cx);
            }
            StudioEvent::PreviewLocalFile(path) => {
                self.open_local_file_preview(path, cx);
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

    fn dock_display_width(&self) -> f32 {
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

    fn main_canvas(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let mut canvas = div()
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .bg(self.theme.canvas())
            .text_color(self.theme.ink());
        if self.dock_visible {
            canvas = canvas.child(self.dock(window, cx));
        }
        canvas = if self.section == Section::More {
            canvas.child(self.more_canvas(window, cx))
        } else if self.section == Section::Skills {
            canvas.child(self.skills_canvas(window, cx))
        } else if self.section == Section::MySkills {
            canvas.child(self.my_skills_canvas(window, cx))
        } else if self.section == Section::Library {
            let library_actions = self
                .library
                .update(cx, |panel, cx| panel.render_top_bar_actions(cx));
            canvas.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.section_top_bar(
                        "library-top-bar",
                        self.t("dock.library"),
                        Some(library_actions),
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(self.library.clone()),
                    ),
            )
        } else {
            canvas.child(self.studio.clone())
        };
        if self.dock_resize.is_some() {
            canvas = canvas.child(flowy_ui::panel_resize_capture(
                cx.listener(|app, event, _, cx| {
                    app.update_dock_resize(event, cx);
                }),
                cx.listener(|app, _event, _, cx| {
                    app.finish_dock_resize(cx);
                }),
            ));
        }
        canvas
    }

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

impl Render for FlowyApp {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let custom_caption_bar = flowy_ui::should_render_custom_caption_bar(
            cfg!(target_os = "macos"),
            cfg!(target_os = "windows"),
            window.window_decorations(),
        );
        if self.custom_caption_bar != custom_caption_bar {
            self.custom_caption_bar = custom_caption_bar;
            self.sync_studio_shell_nav(cx);
        }
        self.apply_pending_input_text(window, cx);
        let board_modal_scope = (self.screen == Screen::Main
            && matches!(self.section, Section::Board | Section::Studio))
        .then(|| self.studio.read(cx).active_board_modal_scope())
        .flatten()
        .map(gpui::SharedString::from);
        let dialog_modal = self
            .active_dialog
            .scope()
            .map(gpui::SharedString::from)
            .or_else(|| {
                (self.screen == Screen::Main
                    && self.section == Section::Library)
                    .then(|| self.library.read(cx).modal_scope())
                    .flatten()
            })
            .or_else(|| board_modal_scope.clone());
        let drawer_modal = (self.screen == Screen::Main
            && self.section != Section::More
            && self.section != Section::Library
            && self.studio.read(cx).has_board_drawer())
        .then(|| gpui::SharedString::from("board-inspector-drawer"));
        let (modal, capture_backdrop) = if let Some(scope) = dialog_modal {
            (Some(scope), true)
        } else if let Some(scope) = drawer_modal {
            (Some(scope), false)
        } else {
            (None, true)
        };
        let modal_open = modal.is_some();
        let studio_popup_scope = self.studio.read(cx).active_popup_scope();
        let studio_surface_active =
            !matches!(
                self.section,
                Section::More
                    | Section::Skills
                    | Section::MySkills
                    | Section::Library
            ) && !self.studio.read(cx).has_board_drawer()
                && self.studio.read(cx).surface != StudioSurface::Automation;
        let popup = match self.settings.picker {
            settings::Picker::Language => Some("language-menu"),
            settings::Picker::Accent => Some("accent-menu"),
            settings::Picker::Density => Some("density-menu"),
            settings::Picker::None if !modal_open && self.user_menu => {
                Some("user-menu")
            }
            settings::Picker::None
                if !modal_open && self.notification_popover =>
            {
                Some("notification-popover")
            }
            settings::Picker::None if self.session_menu.is_some() => {
                Some("task-menu")
            }
            settings::Picker::None
                if !modal_open && self.skills.create_menu =>
            {
                Some("skills-create-menu")
            }
            settings::Picker::None
                if !modal_open
                    && self.screen == Screen::Main
                    && (studio_surface_active
                        || studio_popup_scope
                            == Some("env-status-popover")) =>
            {
                studio_popup_scope
            }
            settings::Picker::None => None,
        }
        .map(gpui::SharedString::from)
        .or_else(|| {
            (!modal_open
                && self.screen == Screen::Main
                && self.section == Section::Library)
                .then(|| self.library.read(cx).popup_scope())
                .flatten()
        });
        let modal_restore = (self.active_dialog
            == state::ActiveDialog::ArtifactPreview
            || (modal.is_none() && self.artifact_preview.has_view()))
        .then(|| self.artifact_preview.return_focus())
        .flatten();
        self.ui.overlays.update(cx, |host, cx| {
            host.begin_frame(window);
            host.set_modal_with_options(
                modal,
                modal_restore,
                capture_backdrop,
                window,
                cx,
            );
            host.set_popup(popup, window, cx);
        });
        self.reconcile_artifact_preview(window, cx);
        window.set_rem_size(px(f32::from(self.prefs.font_size) / 0.875));
        if self.screen == Screen::Main && !self.ota.checked {
            self.ota.checked = true;
            if !flowy_shell::is_isolated_e2e() {
                self.start_update_check(cx);
            }
        }
        // Window-scoped text selection / copy for `SelectableText` (gpui-base).
        // Mount as the root's first child, matching `gpui_kit::Root`. The
        // desktop shell owns its own window instead of using `open_window`.
        let mut root = div()
            .id("flowy")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(self.theme.canvas())
            .font(flowy_ui::ui_font_for_locale(self.i18n.locale().code()))
            .child(gpui_kit::base::TextSelectionLayer)
            .on_action(|_: &Copy, window, cx| {
                let text =
                    gpui_kit::base::TextSelection::selected_text(window, cx)
                        .trim()
                        .to_string();
                if text.is_empty() {
                    cx.propagate();
                    return;
                }
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            })
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|app, _: &InsertIndent, window, cx| {
                // Reached from every "Input" context, so find the focused
                // field explicitly. A single-line field falls through to the
                // usual focus move instead of swallowing the key.
                let focused = window.focused(cx);
                for field in [
                    &app.persona.about,
                    &app.persona.instructions,
                    &app.persona.import_paste,
                    &app.persona.knowledge_body,
                ] {
                    let presentation = field.read(cx).presentation();
                    if Some(presentation.focus_handle()) == focused.as_ref() {
                        if presentation.is_disabled()
                            || presentation.is_readonly()
                        {
                            return;
                        }
                        field.update(cx, |state, cx| {
                            state.insert("    ", window, cx);
                        });
                        cx.notify();
                        return;
                    }
                }
                window.focus_next(cx);
            }))
            .on_action(cx.listener(|app, _: &ToggleDock, _, cx| {
                if app.ui.overlays.read(cx).modal_active() {
                    return;
                }
                app.toggle_dock(cx);
            }))
            .on_action(cx.listener(|app, _: &NavigateBack, _, cx| {
                if app.ui.overlays.read(cx).modal_active() {
                    return;
                }
                app.navigate_back(cx);
            }))
            .on_action(cx.listener(|app, _: &NavigateForward, _, cx| {
                if app.ui.overlays.read(cx).modal_active() {
                    return;
                }
                app.navigate_forward(cx);
            }))
            .on_action(cx.listener(|app, _: &OpenSearch, _, cx| {
                if app.active_dialog != state::ActiveDialog::None
                    && app.active_dialog != state::ActiveDialog::QuickSearch
                {
                    return;
                }
                app.open_search(cx);
            }));
        if self.custom_caption_bar {
            root = root.child(self.window_caption_bar(window, cx));
        }
        let background = if self.screen == Screen::Login {
            let login_root = div()
                .id("login-root")
                .flex_1()
                .min_h_0()
                .w_full()
                .relative();
            #[cfg(target_os = "macos")]
            let login_root = login_root
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("login-drag-strip")
                        .w_full()
                        .h(px(flowy_ui::TOP_BAR_HEIGHT))
                        .flex_shrink_0()
                        .window_control_area(gpui::WindowControlArea::Drag)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            |event, window, _cx| {
                                if event.click_count == 2 {
                                    window.titlebar_double_click();
                                }
                            },
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(self.login_canvas(window, cx)),
                );
            #[cfg(not(target_os = "macos"))]
            let login_root = login_root.child(self.login_canvas(window, cx));
            login_root
        } else {
            div()
                .id("main-background")
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.main_canvas(window, cx))
        };
        // gpui-pre has no `aria_hidden`; the modal layer still covers the
        // background, it just cannot hide it from the accessibility tree.
        root = root.child(background);
        root = match self.active_dialog {
            state::ActiveDialog::None => root,
            state::ActiveDialog::Settings => {
                root.child(self.settings_layer(window, cx))
            }
            state::ActiveDialog::RemoteSkill => {
                root.child(self.skill_shelf_layer(window, cx))
            }
            state::ActiveDialog::Skill(_)
            | state::ActiveDialog::SkillUnlock(_)
            | state::ActiveDialog::SkillDocs(_) => {
                let mut root = root.child(self.skill_layer(window, cx));
                if matches!(
                    self.active_dialog,
                    state::ActiveDialog::SkillUnlock(_)
                ) {
                    root = root.child(self.skill_unlock_layer(window, cx));
                }
                if matches!(
                    self.active_dialog,
                    state::ActiveDialog::SkillDocs(_)
                ) {
                    root = root.child(self.skill_docs_layer(window, cx));
                }
                root
            }
            state::ActiveDialog::SkillScriptConfirm => {
                root.child(self.skill_script_confirm_layer(window, cx))
            }
            state::ActiveDialog::Invite => {
                root.child(self.invite_layer(window, cx))
            }
            state::ActiveDialog::Import | state::ActiveDialog::Knowledge => {
                root.child(self.more_layer(window, cx))
            }
            state::ActiveDialog::Legal(_) => {
                root.child(self.legal_layer(window, cx))
            }
            state::ActiveDialog::ArtifactPreview => {
                root.child(self.artifact_preview_layer(cx))
            }
            state::ActiveDialog::ConversationDelete => {
                root.child(self.conversation_delete_layer(window, cx))
            }
            state::ActiveDialog::ConversationRename => {
                root.child(self.conversation_rename_layer(window, cx))
            }
            state::ActiveDialog::QuickSearch => {
                root.child(self.quick_search_layer(window, cx))
            }
        };
        if self.active_dialog == state::ActiveDialog::None
            && board_modal_scope.is_some()
            && let Some(board_modal) =
                self.studio.read(cx).board_modal_layer(&self.studio, cx)
        {
            root = root.child(board_modal);
        }
        let menu = match self.settings.picker {
            settings::Picker::Language => Some((
                "language-menu",
                "language-button",
                self.language_menu(cx).into_any_element(),
            )),
            settings::Picker::Accent => Some((
                "accent-menu",
                "accent-button",
                self.accent_menu(cx).into_any_element(),
            )),
            settings::Picker::Density => Some((
                "density-menu",
                "density-button",
                self.density_menu(cx).into_any_element(),
            )),
            settings::Picker::None if !modal_open && self.user_menu => Some((
                "user-menu",
                "dock-user",
                self.user_menu_content(cx).into_any_element(),
            )),
            settings::Picker::None
                if !modal_open && self.notification_popover =>
            {
                Some((
                    "notification-popover",
                    "dock-bell",
                    self.notification_popover_content(cx).into_any_element(),
                ))
            }
            settings::Picker::None
                if !modal_open && self.skills.create_menu =>
            {
                Some((
                    "skills-create-menu",
                    "skills-create",
                    self.skills_create_menu(cx).into_any_element(),
                ))
            }
            settings::Picker::None => None,
        };
        let library_popup_open = self.section == Section::Library
            && self.library.read(cx).popup_scope().is_some();
        let app_popover_open =
            menu.is_some() || self.session_menu.is_some() || library_popup_open;
        if let Some((id, anchor, content)) = menu {
            let popover = if id == "user-menu" {
                flowy_ui::popover_above(
                    id,
                    anchor,
                    content,
                    &self.ui,
                    window,
                    cx,
                    self.i18n.locale().is_rtl(),
                )
            } else if id == "notification-popover" {
                flowy_ui::popover_beside(
                    id,
                    anchor,
                    content,
                    BELL_POPOVER_GAP,
                    &self.ui,
                    window,
                    cx,
                    self.i18n.locale().is_rtl(),
                )
            } else {
                flowy_ui::popover(
                    id,
                    anchor,
                    content,
                    &self.ui,
                    window,
                    cx,
                    self.i18n.locale().is_rtl(),
                )
            };
            root = root.child(popover);
        }
        if let Some(menu) = &self.session_menu {
            root = root.child(flowy_ui::popover(
                "task-menu",
                menu.anchor_id.clone(),
                self.session_menu_content(&menu.session_id, window, cx),
                &self.ui,
                window,
                cx,
                self.i18n.locale().is_rtl(),
            ));
        }
        if self.screen == Screen::Main
            && !modal_open
            && !app_popover_open
            && let Some(popover) = self.studio.update(cx, |panel, cx| {
                panel.render_global_status_popover(window, cx)
            })
        {
            root = root.child(popover);
        }
        if self.prefs.activity && self.screen == Screen::Main {
            root = root.child(self.activity_floater());
        }
        if self.screen == Screen::Main
            && !self.ui.overlays.read(cx).modal_active()
            && let Some(banner) = self.archive_undo_banner(cx)
        {
            root = root.child(banner);
        }
        if self.storage_error
            && self.screen == Screen::Main
            && !self.ui.overlays.read(cx).modal_active()
        {
            let dismiss = self.t("model.got_it");
            root = root.child(
                div()
                    .id("session-storage-error")
                    .role(gpui::Role::Alert)
                    .absolute()
                    .top(px(16.))
                    .right(px(16.))
                    .max_w(px(480.))
                    .p_3()
                    .rounded(self.theme.radius_card())
                    .bg(self.theme.card())
                    .border_1()
                    .border_color(self.theme.danger())
                    .font(flowy_ui::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.control_line_height())
                    .text_color(self.theme.ink())
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .child(self.t("notice.session_storage_failed")),
                    )
                    .child(
                        flowy_ui::Button::new(
                            "dismiss-session-storage-error",
                            dismiss,
                        )
                        .variant(flowy_ui::ControlVariant::Secondary)
                        .size(flowy_ui::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(|app, _, _, cx| {
                                app.dismiss_storage_error(cx);
                            }),
                        ),
                    ),
            );
        }
        root
    }
}

impl FlowyApp {
    const fn theme_options(prefs: &Preferences) -> flowy_ui::ThemeOptions {
        flowy_ui::ThemeOptions {
            mode: prefs.theme,
            accent: prefs.accent,
            density: prefs.density,
            font_size: prefs.font_size,
        }
    }

    fn apply_appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let forced = match self.prefs.theme {
            crate::prefs::ThemeMode::Light => Some(WindowAppearance::Light),
            crate::prefs::ThemeMode::Dark => Some(WindowAppearance::Dark),
            crate::prefs::ThemeMode::Auto => None,
        };
        if !self.appearance.known || self.appearance.forced != forced {
            self.appearance.known = true;
            self.appearance.forced = forced;
            cx.set_window_appearance(forced);
        }
        let system_dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let dark = match self.prefs.theme {
            crate::prefs::ThemeMode::Dark => true,
            crate::prefs::ThemeMode::Light => false,
            crate::prefs::ThemeMode::Auto => system_dark,
        };
        let options = Self::theme_options(&self.prefs);
        self.ui
            .theme
            .update(cx, |state, cx| state.update(options, dark, cx));
        self.theme = self.ui.theme.read(cx).resolved();
        flowy_ui::sync_native_titlebar_appearance(window, &self.theme);
        flowy_ui::install_scrollbar_motion(cx, self.theme.motion_policy());
        window.set_rem_size(px(f32::from(self.prefs.font_size) / 0.875));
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
use runtime::cloud_sync::{
    catalog_refresh_allowed, credits_state_from_balance,
};

#[cfg(test)]
mod artifact_tests;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests;
