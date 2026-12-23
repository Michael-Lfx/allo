//! `FlowyApp` constructor, entity wiring, and initial startup subscriptions.

use std::rc::Rc;
use std::time::Duration;

use flowy_library::{LibraryEvent, LibraryPanel};
use flowy_studio::{StudioEvent, StudioPanel};
use gpui::{Context, Window, prelude::*, px};
use gpui_kit::base::input::InputEvent;

use super::state::PendingInputQueue;
use super::{
    FlowyApp, Screen, Section, auth, creation, input_field, notifications,
    personalization, runtime, settings, shell, skills, state,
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
            let local_engine = &prefs.local_engine;
            let pending = pending_inputs.clone();
            cx.new(|cx| {
                settings::SettingsController::new(
                    root,
                    font_size,
                    local_engine,
                    pending,
                    window,
                    cx,
                )
            })
        };
        let cloud_sync = {
            let root = store_root.clone();
            cx.new(|_| runtime::cloud_sync::CloudSyncRuntime::new(root))
        };
        let local_engine = cx.new(|_| {
            runtime::local_engine::LocalEngineRuntime::new(&store_root)
        });
        let herdsman = cx.new(runtime::herdsman::HerdsmanRuntime::new);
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
        let quick_search_query = input_field(window, cx);
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            "→ StudioPanel::new"
        );
        let creation_enabled = prefs.creation_enabled;
        let studio = {
            let config = flowy_studio::StudioConfig {
                product: crate::brand::product(),
                i18n: i18n.clone(),
                model: prefs.model,
                plan: prefs.plan,
                model_info_version: prefs.model_info_version.clone(),
                model_info_open,
                store_root: store_root.clone(),
                llm: Self::disconnected_config(),
                drawer_width: prefs.drawer_width,
            };
            let ui = ui.clone();
            cx.new(|cx| {
                let mut panel = if cfg!(test) {
                    StudioPanel::new(config, ui, window, cx)
                } else {
                    StudioPanel::new_background(config, ui, window, cx)
                };
                panel.set_host_owns_global_popovers(true);
                panel.set_host_owns_shell_top_bar(true, cx);
                panel.agent.set_creation_enabled(creation_enabled);
                panel.agent.set_guardian_enabled(!prefs.guardian_opt_out);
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
        let creation = cx.new(|_| creation::CreationDesk::new());
        let automation_view = {
            let i18n = i18n.clone();
            cx.new(|_| flowy_studio::AutomationManagerView::new(i18n))
        };
        let ai_hardware = cx.new(|_| flowy_studio::AiHardwareView::new());
        let agent = studio.read(cx).agent.clone();
        // Cold boot MUST start fail-closed (`DestinationUnverified`) until the
        // host applies a verified cloud or local engine service route.
        let _ = agent.set_service_route(None);
        let initial_installed_skills = studio.read(cx).skill_catalog();
        let skills_entity = {
            let root = store_root.clone();
            let pending = pending_inputs.clone();
            cx.new(|cx| {
                skills::SkillsController::new(
                    root,
                    initial_installed_skills,
                    pending,
                    window,
                    cx,
                )
            })
        };
        let memory_db_path =
            flowy_memory::MemoryService::default_db_path(&store_root);
        let memory_service_result =
            flowy_memory::MemoryService::open(&memory_db_path);
        let personalization_entity = {
            let root = store_root.clone();
            let pending = pending_inputs.clone();
            cx.new(|cx| {
                personalization::PersonalizationController::new(
                    root,
                    memory_service_result,
                    pending,
                    window,
                    cx,
                )
            })
        };
        let conversation_actions = {
            let agent = agent.clone();
            let pending = pending_inputs.clone();
            cx.new(|cx| {
                shell::conversation_actions::ConversationActionController::new(
                    agent, pending, window, cx,
                )
            })
        };
        let artifact_library = {
            let library = library.clone();
            cx.new(|_| {
                shell::artifact_library::ArtifactLibraryCoordinator::new(
                    agent, store_root, library,
                )
            })
        };
        let subscriptions = vec![
            cx.on_app_quit(|app, cx| {
                app.local_engine.update(cx, |rt, _| rt.stop());
                app.herdsman.update(cx, |rt, _| rt.stop());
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
            cx.subscribe(
                &local_engine,
                |app,
                 _,
                 event: &runtime::local_engine::LocalEngineEvent,
                 cx| {
                    app.on_local_engine_event(event, cx);
                },
            ),
            cx.subscribe(
                &herdsman,
                |app, _, _event: &runtime::herdsman::HerdsmanEvent, cx| {
                    app.on_herdsman_event(cx);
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
            cx.observe(&automation_view, |_, _, cx| cx.notify()),
            cx.observe(&ai_hardware, |_, _, cx| cx.notify()),
            cx.subscribe(
                &automation_view,
                |app, _, action: &flowy_studio::AutomationUiAction, cx| {
                    app.handle_automation_action(action, cx);
                },
            ),
            cx.observe(&skills_entity, |_, _, cx| cx.notify()),
            cx.subscribe(
                &skills_entity,
                |app, _, event: &skills::SkillsEvent, cx| {
                    app.on_skills_event(event, cx);
                },
            ),
            cx.observe(&personalization_entity, |app, _, cx| {
                app.sync_studio_memory_service(cx);
                cx.notify();
            }),
            cx.subscribe(
                &personalization_entity,
                |app, _, event: &personalization::PersonalizationEvent, cx| {
                    app.on_personalization_event(event, cx);
                },
            ),
            cx.observe(&conversation_actions, |_, _, cx| cx.notify()),
            cx.subscribe(
                &conversation_actions,
                |app,
                 _,
                 event: &shell::conversation_actions::ConversationActionEvent,
                 cx| {
                    app.on_conversation_action_event(event, cx);
                },
            ),
            cx.observe(&artifact_library, |_, _, cx| cx.notify()),
            cx.subscribe(
                &artifact_library,
                |app,
                 _,
                 event: &shell::artifact_library::ArtifactLibraryEvent,
                 cx| {
                    app.on_artifact_library_event(event, cx);
                },
            ),
            cx.subscribe(&library, |app, _, event: &LibraryEvent, cx| {
                app.library_event(event, cx);
            }),
            cx.observe(&creation, |_, _, cx| cx.notify()),
            cx.subscribe(
                &creation,
                |app, _, event: &creation::CreationEvent, cx| {
                    app.on_creation_event(event, cx);
                },
            ),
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
                    app.conversation_actions.update(
                        cx,
                        shell::conversation_actions::ConversationActionController::close_session_menu,
                    );
                    app.skills.update(cx, |skills, cx| {
                        let _ = skills.close_create_menu(cx);
                    });
                    app.library
                        .update(cx, flowy_library::LibraryPanel::close_popup);
                }
                cx.notify();
            }),
            cx.observe(&library, |app, _, cx| {
                if app.library.read(cx).popup_scope().is_some() {
                    app.close_dock_popovers();
                    app.conversation_actions.update(
                        cx,
                        shell::conversation_actions::ConversationActionController::close_session_menu,
                    );
                    app.skills.update(cx, |skills, cx| {
                        let _ = skills.close_create_menu(cx);
                    });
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
            cx.subscribe(
                &quick_search_query,
                |app, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        app.quick_search.selected = 0;
                        app.quick_search.scroll.scroll_to_item(0);
                        app.maybe_refresh_quick_search(cx);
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
                        EscapeStudioLayer,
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
                        "escape" if !ks.modifiers.shift => {
                            QuickSearchKey::EscapeStudioLayer
                        }
                        _ => return,
                    };
                    let handled = weak
                        .update(cx, |app, cx| {
                            if matches!(
                                action,
                                QuickSearchKey::EscapeStudioLayer
                            ) {
                                if app.screen == Screen::Main
                                    && app.section == Section::Studio
                                    && app.active_dialog
                                        == state::ActiveDialog::None
                                    && app
                                        .ui
                                        .overlays
                                        .read(cx)
                                        .active_scope()
                                        .is_none()
                                {
                                    if app.studio.update(cx, |panel, cx| {
                                        panel.dismiss_top_studio_layer(cx)
                                    }) {
                                        return true;
                                    }
                                    if !app.tasks_rail_collapsed
                                        && app.uses_task_rail(cx)
                                        && !app.studio.read(cx).is_composer_completion_open(cx)
                                    {
                                        app.tasks_rail_collapsed = true;
                                        cx.notify();
                                        return true;
                                    }
                                }
                                return false;
                            }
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
                                QuickSearchKey::EscapeStudioLayer => {}
                            }
                            true
                        })
                        .unwrap_or(false);
                    if handled {
                        cx.stop_propagation();
                    }
                })
            },
            cx.subscribe(&studio, |app, _, event: &StudioEvent, cx| {
                app.on_studio_event(event, cx);
            }),
        ];
        let setup = runtime::setup::Setup::new(store.root())
            .map(|state| cx.new(|_| state));
        if let Some(setup) = &setup {
            studio
                .read(cx)
                .agent
                .bind_managed_runtime(setup.read(cx).service.clone());
        }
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
            automation_view,
            ai_hardware,
            library,
            creation,
            artifact_library,
            conversation_actions,
            quick_search: shell::quick_search::QuickSearchState::new(
                quick_search_query,
            ),
            skills: skills_entity,
            ota,
            setup,
            settings: settings_entity,
            tasks_drawer_open: false,
            tasks_rail_collapsed: false,
            tasks_drawer_show_all: false,
            tasks_drawer_page_limit: 50,
            shell_width_px: 0.0,
            shell_height_px: 0.0,
            personalization: personalization_entity,
            user_menu: false,
            notifications: notifications::NotificationCenter::default(),
            pages_open: false,
            prefs,
            i18n,
            cloud_sync,
            local_engine,
            herdsman,
            service_epoch: 1,
            workspace_picker_generation: 0,
            opus_watch: 0,
            opus_prompt: None,
            locale_watch: None,
            automations,
            shell_watch: None,
            undo_verify_task: None,
            subscriptions,
            custom_caption_bar,
            appearance_dirty: false,
            pending_inputs,
            memory_return_context: None,
        };
        tracing::debug!(
            target: "flowy.boot",
            stage = "FlowyApp::new",
            "→ refresh_models / refresh_credits"
        );
        let weak_for_library = cx.entity().downgrade();
        app.studio.update(cx, |panel, cx| {
            panel.set_drawer_open_library_handler(
                Some(Rc::new(move |_window, cx| {
                    let _ = weak_for_library.update(cx, |app, cx| {
                        app.push_section(Section::Library, cx);
                    });
                })),
                cx,
            );
        });
        app.sync_studio_shell_nav(cx);
        app.sync_studio_knowledge_catalog(cx);
        app.sync_studio_memory_service(cx);
        app.sync_billing_mode(cx);
        app.refresh_models(cx);
        app.refresh_credits(cx);
        app.trigger_daily_checkin(false, cx);
        app.start_credits_poll(cx);
        if let Some(setup) = &app.setup {
            app.subscriptions
                .push(cx.observe(setup, |_, _, cx| cx.notify()));
            setup.update(cx, |state, cx| state.start_environment(None, cx));
        }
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

    pub(super) const fn theme_options(
        prefs: &Preferences,
    ) -> flowy_ui::ThemeOptions {
        flowy_ui::ThemeOptions {
            mode: prefs.theme,
            accent: prefs.accent,
            density: prefs.density,
            font_size: prefs.font_size,
        }
    }

    pub(super) fn apply_appearance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let mode = self.prefs.theme;
        let dark = self.settings.update(cx, |settings, cx| {
            settings.sync_window_appearance(mode, window, cx)
        });
        let options = Self::theme_options(&self.prefs);
        self.ui
            .theme
            .update(cx, |state, cx| state.update(options, dark, cx));
        self.theme = self.ui.theme.read(cx).resolved();
        flowy_ui::sync_native_titlebar_appearance(window, &self.theme);
        let scrollbar_policy = if cx.reduce_motion() {
            flowy_ui::MotionPolicy::Reduced
        } else {
            self.theme.motion_policy()
        };
        flowy_ui::install_scrollbar_motion(cx, scrollbar_policy);
        window.set_rem_size(px(f32::from(self.prefs.font_size) / 0.875));
    }
}
