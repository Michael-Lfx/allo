//! `FlowyApp` constructor, entity wiring, and initial startup subscriptions.

use std::time::Duration;

use flowy_library::{LibraryEvent, LibraryPanel};
use flowy_studio::{StudioEvent, StudioPanel};
use gpui::{Context, Window, prelude::*};
use gpui_kit::base::input::InputEvent;

use super::state::{PendingInputQueue, PersonaState, SkillsState};
use super::{
    FlowyApp, Screen, Section, auth, input_field, notifications,
    personalization, place, runtime, settings, shell, state, textarea_field,
};
use crate::i18n::I18n;
use crate::prefs::Preferences;
use crate::session::SessionStore;

impl FlowyApp {
    pub(super) fn new(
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
        let pending_inputs = PendingInputQueue::default();
        let store_root = store.root().to_path_buf();
        let auth_entity = {
            let root = store_root.clone();
            let pending = pending_inputs.clone();
            cx.new(|cx| {
                auth::AuthController::new(root, session, pending, window, cx)
            })
        };
        let settings_entity = {
            let root = store_root.clone();
            let font_size = prefs.font_size;
            let pending = pending_inputs.clone();
            cx.new(|cx| {
                settings::SettingsController::new(
                    root, font_size, pending, window, cx,
                )
            })
        };
        let cloud_sync =
            cx.new(|_| runtime::cloud_sync::CloudSyncRuntime::new());
        let ota = {
            let root = store_root.clone();
            cx.new(|_| runtime::ota::OtaController::new(root))
        };
        let automations = {
            let root = store_root.clone();
            cx.new(|_| {
                runtime::automation_runtime::AutomationRuntime::new(root)
            })
        };
        let saved = crate::persona::load(store.root());
        let nickname = input_field(window, cx);
        let occupation = input_field(window, cx);
        let about = textarea_field(window, cx);
        let instructions = textarea_field(window, cx);
        let import_paste = textarea_field(window, cx);
        let knowledge_name = input_field(window, cx);
        let knowledge_usage = input_field(window, cx);
        let knowledge_body = textarea_field(window, cx);
        let skills_query = input_field(window, cx);
        let quick_search_query = input_field(window, cx);
        let conversation_rename_input = input_field(window, cx);
        let mine_skills_query = input_field(window, cx);
        place(window, &nickname, &saved.nickname, cx);
        place(window, &occupation, &saved.occupation, cx);
        place(window, &about, &saved.about, cx);
        place(window, &instructions, &saved.instructions, cx);
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            "→ StudioPanel::new"
        );
        let studio = {
            let product = crate::brand::product();
            let i18n = i18n.clone();
            let model = prefs.model;
            let plan = prefs.plan;
            let model_info_version = prefs.model_info_version.clone();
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
                app.stop_automation_runtime(cx);
                let agent = app.studio.read(cx).agent.clone();
                agent.set_automation_service(None);
                agent
                    .prepare_shutdown_with_timeout(Duration::from_millis(1200));
                async {}
            }),
            cx.observe(&auth_entity, |_, _, cx| cx.notify()),
            cx.subscribe(
                &auth_entity,
                |app, _, event: &auth::AuthEvent, cx| {
                    app.on_auth_event(event, cx);
                },
            ),
            cx.observe(&settings_entity, |_, _, cx| cx.notify()),
            cx.subscribe(
                &settings_entity,
                |app, _, event: &settings::SettingsEvent, cx| {
                    app.on_settings_event(event, cx);
                },
            ),
            cx.observe(&cloud_sync, |_, _, cx| cx.notify()),
            cx.subscribe(
                &cloud_sync,
                |app, _, event: &runtime::cloud_sync::CloudSyncEvent, cx| {
                    app.on_cloud_sync_event(event, cx);
                },
            ),
            cx.observe(&ota, |_, _, cx| cx.notify()),
            cx.subscribe(
                &ota,
                |app, _, event: &runtime::ota::OtaEvent, cx| {
                    app.on_ota_event(event, cx);
                },
            ),
            cx.observe(&automations, |_, _, cx| cx.notify()),
            cx.subscribe(
                &automations,
                |app,
                 _,
                 event: &runtime::automation_runtime::AutomationRuntimeEvent,
                 cx| {
                    app.on_automation_event(event, cx);
                },
            ),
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
                    || studio.active_board_modal_scope(cx).is_some()
                {
                    app.close_dock_popovers();
                    app.session_menu = None;
                    app.skills.create_menu = false;
                    app.library
                        .update(cx, flowy_library::LibraryPanel::close_popup);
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
            auth: auth_entity,
            studio,
            library,
            library_generation: 0,
            artifact_navigation_generation: 0,
            send_to_composer_generation: 0,
            send_to_composer_in_flight_key: None,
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
            ota,
            settings: settings_entity,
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
            user_menu: false,
            notifications: notifications::NotificationCenter::default(),
            prefs,
            dock_resize: None,
            i18n,
            cloud_sync,
            workspace_picker_generation: 0,
            locale_watch: None,
            automations,
            shell_watch: None,
            subscriptions,
            custom_caption_bar,
            appearance_dirty: false,
            pending_inputs,
        };
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            "→ refresh_models / refresh_credits"
        );
        app.sync_studio_shell_nav(cx);
        app.sync_studio_knowledge_catalog(cx);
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
}
