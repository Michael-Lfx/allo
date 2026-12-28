use super::*;
use gpui::{TestAppContext, VisualTestContext, accesskit};
// gpui-pre never builds the accessibility tree in tests (no platform
// adapter activates it), so `Window::a11y_tree()` has no replacement of
// that shape. `gpui-kit`'s test support reads the same native role/label
// properties, but only for elements that registered themselves with
// `.test_support()` in production code. Until the row/button builders do
// that, these label queries return nothing and the assertions below
// report the missing label.
use gpui_kit::test::TestQueryExt;
use std::sync::atomic::{AtomicU64, Ordering};

fn test_root() -> std::path::PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = std::env::temp_dir().join(format!(
            "flowy-app-notice-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return path,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            }
            Err(error) => {
                panic!("could not create test directory: {error}")
            }
        }
    }
}

#[test]
fn credits_balance_maps_to_a_ready_total_without_ui_side_effects() {
    use flowy_studio::CreditsViewState;

    assert_eq!(
        credits_state_from_balance(179_620),
        CreditsViewState::Ready {
            total: 179_620,
            free: None,
            daily: None,
        }
    );
    assert_eq!(
        credits_state_from_balance(-5),
        CreditsViewState::Ready {
            total: 0,
            free: None,
            daily: None,
        }
    );
    assert_eq!(
        credits_state_from_balance(i64::MAX),
        CreditsViewState::Ready {
            total: u64::try_from(i64::MAX).unwrap(),
            free: None,
            daily: None,
        }
    );
}

#[test]
fn catalog_refresh_gate_is_single_flight_for_idle_sessions() {
    assert!(catalog_refresh_allowed(false, true, false));
    assert!(!catalog_refresh_allowed(true, true, false));
    assert!(!catalog_refresh_allowed(false, false, false));
    assert!(!catalog_refresh_allowed(false, true, true));
}

#[gpui::test]
fn skills_and_personalization_are_direct_navigation_items(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, label: &str) {
        let bounds = cx.update(|window, _| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .unwrap_or_else(|| panic!("missing button {label:?}"))
                .bounds()
        });
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        draw(cx);
    }

    let root = test_root();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.section = Section::More;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    let (plugins, more, skills, personalization, automation, mine, explore) =
        cx.read_entity(&app, |app, _| {
            (
                app.t("dock.plugins"),
                app.t("dock.more"),
                app.t("dock.skill_market"),
                app.t("more.personal"),
                app.t("dock.automation"),
                app.t("skills.mine"),
                app.t("skills.library_explore"),
            )
        });
    draw(cx);
    cx.update(|window, _| {
        for label in [&plugins, &more, &automation, &skills, &personalization] {
            assert!(
                window.find_all_by_label(label).iter().all(|node| {
                    node.role() != Some(accesskit::Role::Button)
                        || !node.visible()
                }),
                "secondary/hidden navigation item {label:?} must not render on main top bar",
            );
        }
    });
    let open_personalization_via_settings =
        |cx: &mut VisualTestContext,
         app: &Entity<FlowyApp>,
         skills_label: &str| {
            cx.update_entity(app, |app, cx| {
                app.activate_dialog(state::ActiveDialog::Settings, cx);
            });
            draw(cx);
            click(cx, skills_label);
        };
    let open_skills_via_avatar =
        |cx: &mut VisualTestContext, personal_label: &str| {
            let avatar = cx
                .debug_bounds("user-avatar-trigger")
                .expect("user-avatar-trigger bounds");
            cx.simulate_click(avatar.center(), gpui::Modifiers::none());
            draw(cx);
            click(cx, personal_label);
        };
    open_skills_via_avatar(cx, &skills);
    cx.read_entity(&app, |app, _| assert_eq!(app.section, Section::Skills));
    click(cx, &mine);
    cx.read_entity(&app, |app, _| {
        assert_eq!(app.section, Section::MySkills);
        assert_eq!(app.active_dialog, state::ActiveDialog::None);
        assert_eq!(app.nav_back.last(), Some(&(Section::Skills, false)));
    });
    open_personalization_via_settings(cx, &app, &personalization);
    cx.update_entity(&app, super::FlowyApp::navigate_back);
    cx.read_entity(&app, |app, _| {
        assert_eq!(app.section, Section::MySkills);
    });
    cx.update_entity(&app, super::FlowyApp::navigate_back);
    cx.read_entity(&app, |app, _| assert_eq!(app.section, Section::Skills));
    cx.update_entity(&app, super::FlowyApp::navigate_forward);
    draw(cx);
    cx.read_entity(&app, |app, _| {
        assert_eq!(app.section, Section::MySkills);
    });
    click(cx, &explore);
    cx.read_entity(&app, |app, _| assert_eq!(app.section, Section::Skills));
    open_personalization_via_settings(cx, &app, &personalization);
    cx.read_entity(&app, |app, _| {
        assert_eq!(app.section, Section::More);
        assert_eq!(app.nav_back.last(), Some(&(Section::Skills, false)));
    });
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn conversation_more_button_appears_only_while_its_row_is_hovered(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    fn button_bounds(
        cx: &mut VisualTestContext,
        label: &str,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        cx.update(|window, _| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .map(|node| node.bounds())
        })
    }

    let root = test_root();
    let folder = root.join("workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    let first_id = app.update(cx, |app, cx| {
        let id = app.studio.update(cx, |panel, cx| {
            panel.bind_draft_workspace(&folder, cx).unwrap();
            let first = panel.agent.create_session().unwrap();
            panel.new_task(cx);
            panel.agent.create_session().unwrap();
            first
        });
        cx.notify();
        id
    });
    let more = cx.read_entity(&app, |app, _| app.t("library.more"));
    draw(cx);

    assert!(
        cx.debug_bounds("project-group-header").is_none(),
        "A2 shell must not render legacy project section"
    );
    assert!(
        cx.debug_bounds("project-row").is_none(),
        "A2 shell must not render legacy project rows"
    );
    assert!(
        cx.debug_bounds("task-row").is_none(),
        "A2 shell must not render legacy sidebar task-row"
    );
    assert!(
        cx.debug_bounds("task-actions").is_none(),
        "A2 shell must not render legacy sidebar task-actions"
    );
    assert!(button_bounds(cx, &more).is_none());

    // Opening a point-anchored session menu keeps the menu open until dismissed.
    app.update(cx, |app, cx| {
        app.open_session_menu_at(
            &first_id,
            gpui::point(px(200.), px(160.)),
            cx,
        );
    });
    draw(cx);
    let outside = gpui::point(px(300.), px(80.));
    cx.simulate_mouse_move(outside, None, gpui::Modifiers::default());
    draw(cx);
    cx.read_entity(&app, |app, cx| {
        assert!(app.conversation_actions.read(cx).session_menu().is_some());
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn flat_task_section_lists_bound_and_default_sessions_and_collapses_cleanly(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, label: &str) {
        let bounds = cx.update(|window, _| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .unwrap_or_else(|| panic!("missing button {label:?}"))
                .bounds()
        });
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        draw(cx);
    }

    fn has_button(cx: &mut VisualTestContext, label: &str) -> bool {
        cx.update(|window, _| {
            window.find_all_by_label(label).iter().any(|node| {
                node.role() == Some(accesskit::Role::Button) && node.visible()
            })
        })
    }

    let root = test_root();
    let folder = root.join("client-repo");
    std::fs::create_dir_all(&folder).unwrap();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    app.update(cx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.bind_draft_workspace(&folder, cx).unwrap();
            let bound_id = panel.agent.create_session().unwrap();
            panel.agent.rename_session(&bound_id, "Repo Task").unwrap();
            panel.new_task(cx);
            let default_id = panel.agent.create_session().unwrap();
            panel
                .agent
                .rename_session(&default_id, "General Task")
                .unwrap();
            // Direct AgentHandle writes bypass the Studio snapshot update.
            panel.refresh_board_now(cx);
        });
        cx.notify();
    });
    draw(cx);

    assert!(cx.debug_bounds("project-group-header").is_none());
    assert!(cx.debug_bounds("project-row").is_none());
    assert!(!has_button(cx, "Repo Task"));
    assert!(!has_button(cx, "General Task"));
    assert!(cx.debug_bounds("task-drawer-popover").is_none());

    // A2 task drawer opens and closes via a2-tasks-trigger without listing legacy root sessions inline.
    let tasks_label = cx.read_entity(&app, |app, _| app.t("dock.tasks"));
    click(cx, &tasks_label);
    cx.read_entity(&app, |app, _| assert!(app.tasks_drawer_open));
    assert!(cx.debug_bounds("task-drawer-popover").is_some());
    click(cx, &tasks_label);
    cx.read_entity(&app, |app, _| assert!(!app.tasks_drawer_open));
    assert!(cx.debug_bounds("task-drawer-popover").is_none());

    // Legacy multi-root sessions remain reachable via Quick Search `Sessions` scope.
    app.update(cx, |app, cx| {
        app.open_search(cx);
        app.quick_search.scope = shell::quick_search::SearchScope::Sessions;
        let query = app.quick_search.query.clone();
        app.set_input_text(&query, "Repo Task", cx);
        let rows = app.quick_search_results(cx);
        assert!(
            rows.iter().any(|row| row.title == "Repo Task"),
            "legacy bound session must remain searchable in Sessions scope: {rows:?}"
        );
        app.set_input_text(&query, "General Task", cx);
        let rows = app.quick_search_results(cx);
        assert!(
            rows.iter().any(|row| row.title == "General Task"),
            "legacy default session must remain searchable in Sessions scope: {rows:?}"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn home_workspace_picker_and_chat_header_path_follow_session_first_contract(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    for dark in [false, true] {
        let root = test_root();
        let folder = root.join("demo-workspace");
        std::fs::create_dir_all(&folder).unwrap();
        let (app, cx) = cx.add_window_view(|window, cx| {
            let mut app = FlowyApp::new(
                SessionStore::new(root.clone()),
                dark,
                window,
                cx,
            );
            app.screen = Screen::Main;
            app.inspecting_work = true;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            app
        });
        draw(cx);

        // 1. The unbound composer offers a folder only through the add menu.
        assert!(cx.debug_bounds("composer-workspace-trigger").is_none());
        assert!(cx.debug_bounds("composer-workspace-chip").is_none());
        for selector in ["composer-add-trigger", "composer-add-workspace"] {
            let entry = cx.debug_bounds(selector).expect("folder menu entry");
            cx.simulate_click(entry.center(), gpui::Modifiers::none());
            super::test_support::settle_frames(cx);
        }
        assert!(cx.debug_bounds("workspace-pick-folder").is_some());

        assert!(
            cx.debug_bounds("chat-workspace-path").is_none(),
            "Home top bar must not show a chat workspace path: dark={dark}"
        );

        // 2. Binding a folder preserves draft text and shows the bound pill.
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                panel.close_all_popovers();
                panel.fill_prompt("draft survives bind", cx);
                panel.bind_draft_workspace(&folder, cx).unwrap();
            });
            cx.notify();
        });
        draw(cx);
        assert!(
            cx.debug_bounds("composer-workspace-pill").is_some(),
            "Bound Home draft must show active workspace pill: dark={dark}"
        );
        cx.read_entity(&app, |app, cx| {
            let panel = app.studio.read(cx);
            assert_eq!(panel.prompt.read(cx).value(), "draft survives bind");
            assert!(panel.draft_workspace.is_some());
        });

        // 3. Starting a new task resets draft_workspace (no inheritance).
        app.update(cx, |app, cx| {
            app.studio.update(cx, flowy_studio::StudioPanel::new_task);
            cx.notify();
        });
        draw(cx);
        cx.read_entity(&app, |app, cx| {
            assert!(app.studio.read(cx).draft_workspace.is_none());
        });
        assert!(cx.debug_bounds("composer-workspace-trigger").is_none());
        assert!(cx.debug_bounds("composer-workspace-chip").is_none());
        assert!(cx.debug_bounds("composer-add-trigger").is_some());

        // 4. A locked workspace must not restore the retired chat header.
        let (bound_sid, home_sid) = app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                panel.bind_draft_workspace(&folder, cx).unwrap();
                let bound_sid = panel.agent.create_session().unwrap();
                panel
                    .agent
                    .rename_session(&bound_sid, "Bound Task")
                    .unwrap();
                panel.new_task(cx);
                let home_sid = panel.agent.create_session().unwrap();
                panel
                    .agent
                    .rename_session(&home_sid, "Default Task")
                    .unwrap();
                panel.open_session(&bound_sid, cx);
                panel.surface = StudioSurface::Chat;
                cx.notify();
                (bound_sid, home_sid)
            })
        });
        draw(cx);
        assert!(
            cx.debug_bounds("chat-workspace-path").is_none(),
            "Bound Chat session must not restore the old workspace title: dark={dark}"
        );
        assert!(
            cx.debug_bounds("composer-workspace-pill").is_some()
                && cx.debug_bounds("studio-top-bar").is_none(),
            "The hosted chat must keep the workspace selector in its composer only, dark={dark}"
        );

        // 5. Opening a default Home Chat session never shows `chat-workspace-path`
        //    (internal managed sandbox path must never leak).
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                panel.open_session(&home_sid, cx);
                panel.surface = StudioSurface::Chat;
                cx.notify();
            });
            cx.notify();
        });
        draw(cx);
        assert!(
            cx.debug_bounds("chat-workspace-path").is_none(),
            "Default Home session must never display internal sandbox path: dark={dark}"
        );
        let _ = bound_sid;

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[gpui::test]
fn startup_chat_picker_long_folder_chip_and_mru_pin_contract(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    let root = test_root();
    let long_folder =
        root.join("very-long-enterprise-workspace-directory-name-0123456789");
    let second_folder = root.join("second-workspace");
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    std::fs::create_dir_all(&long_folder).unwrap();
    std::fs::create_dir_all(&second_folder).unwrap();
    std::fs::write(
        root.join("sessions/index.json"),
        r#"{"active":"restored","sessions":[{"id":"restored","title":"Saved conversation","updated_at":1,"lines":[{"kind":"user","text":"hello"},{"kind":"assistant","text":"world"}],"status":{"kind":"completed"},"origin":{"kind":"home"}}]}"#,
    )
    .unwrap();

    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });

    // Wait for background session boot so `active_session_id` restores to
    // `Some("restored")` in the main conversation.
    let agent =
        cx.read_entity(&app, |app, cx| app.studio.read(cx).agent.clone());
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while agent.is_initializing() {
        assert!(
            std::time::Instant::now() < deadline,
            "background agent init timed out"
        );
        std::thread::sleep(Duration::from_millis(2));
        draw(cx);
    }
    draw(cx);

    cx.read_entity(&app, |app, cx| {
        let panel = app.studio.read(cx);
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some("restored")
        );
    });
    assert!(
        cx.debug_bounds("composer-workspace-trigger").is_none()
            && cx.debug_bounds("composer-workspace-chip").is_none()
            && cx.debug_bounds("composer-add-trigger").is_some(),
        "a restored unbound session should only expose the add button for folders"
    );

    // Bind a very long folder name and confirm the `x` clear button stays
    // strictly inside the bounded workspace chip (no flex-shrink overflow).
    let long_bound = app.update(cx, |app, cx| {
        let bound = app.studio.update(cx, |panel, cx| {
            panel.bind_draft_workspace(&long_folder, cx).unwrap()
        });
        cx.notify();
        bound
    });
    draw(cx);

    let chip_bounds = cx
        .debug_bounds("composer-workspace-chip")
        .expect("bound workspace chip should render");
    let clear_bounds = cx
        .debug_bounds("composer-clear-workspace")
        .expect("bound workspace clear button should render");
    assert!(
        clear_bounds.size.width >= px(16.),
        "clear button should keep its clickable width: {clear_bounds:?}"
    );
    assert!(
        clear_bounds.origin.x + clear_bounds.size.width
            <= chip_bounds.origin.x + chip_bounds.size.width + px(1.),
        "clear button must not overflow chip bounds: clear={clear_bounds:?}, chip={chip_bounds:?}"
    );

    // Bind a second folder, then pin the first folder and confirm it moves
    // back to index 0 with `pinned == true`.
    app.update(cx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.bind_draft_workspace(&second_folder, cx).unwrap();
            assert_eq!(panel.recent_workspaces.len(), 2);
            assert!(!panel.recent_workspaces[1].pinned);
            panel.toggle_recent_workspace_pinned(&long_bound, cx);
            assert!(panel.recent_workspaces[0].pinned);
            assert!(flowy_studio::workspaces::paths_equal_lexical(
                &panel.recent_workspaces[0].root,
                &long_bound
            ));
        });
        cx.notify();
    });

    drop(app);
    drop(agent);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quick_search_matches_bound_session_by_folder_name_without_projects_scope(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let folder = root.join("acme-billing-repo");
    std::fs::create_dir_all(&folder).unwrap();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                panel.bind_draft_workspace(&folder, cx).unwrap();
                let sid = panel.agent.create_session().unwrap();
                panel.agent.rename_session(&sid, "Invoice Audit").unwrap();
                panel.new_task(cx);
                let sid2 = panel.agent.create_session().unwrap();
                panel.agent.rename_session(&sid2, "Weekend Trip").unwrap();
            });
            app.open_search(cx);
            let query = app.quick_search.query.clone();
            app.set_input_text(&query, "acme-billing", cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            assert_eq!(shell::quick_search::SearchScope::ALL.len(), 6);
            let rows = app.quick_search_results(cx);
            let matched = rows
                .iter()
                .find(|row| row.title == "Invoice Audit")
                .expect("bound session should match by workspace folder name");
            assert_eq!(matched.section_key, "search.group_sessions");
            assert_eq!(matched.badge.as_deref(), Some("acme-billing-repo"));
            assert!(
                rows.iter().all(|row| row.title != "Weekend Trip"),
                "unrelated session should not match workspace folder query"
            );
        });
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn unavailable_or_locked_tiers_never_change_the_selected_route(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let app = cx
        .add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        })
        .0;
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            // Inject the session after construction so the startup refresh
            // never opens a network request in tests.
            app.auth.update(cx, |auth, _| {
                auth.set_session_for_test(Some(flowy_auth::Session {
                    access_token: "test-token".into(),
                    email: "test@example.com".into(),
                    display_name: "test".into(),
                    user_id: Some(1),
                }));
            });
            app.prefs.model = flowy_agent::Model::Lite;
            app.cloud_sync.update(cx, |rt, _| rt.set_effective_tier(0));

            // The mapped id is missing: unavailable must not move the
            // selection or pretend the route was applied.
            app.select_cloud_tier(flowy_agent::Model::Standard, cx);
            assert_eq!(app.prefs.model, flowy_agent::Model::Lite);
            assert_eq!(app.notice, Some("notice.model_unavailable"));
            assert_eq!(app.cloud_sync.read(cx).applied_tier(), None);

            app.studio.update(cx, |panel, _| {
                panel.catalog.replace(vec![flowy_agent::CatalogModel {
                    id: "AIPC-deepseek-v4.1-flash".into(),
                    name: "deepseek".into(),
                    endpoint: "https://example.com/claw/v1".into(),
                    ..flowy_agent::CatalogModel::default()
                }]);
            });
            // Present but gated: a Free account must stay on its route.
            app.select_cloud_tier(flowy_agent::Model::Max, cx);
            assert_eq!(app.prefs.model, flowy_agent::Model::Lite);
            assert_eq!(app.notice, Some("notice.upgrade_later"));
            assert_eq!(app.cloud_sync.read(cx).applied_tier(), None);
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn new_task_reconciles_deferred_studio_notice(cx: &mut TestAppContext) {
    let root = test_root();
    let app = cx
        .add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        })
        .0;
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                panel.note("notice.attach_later", cx);
            });
        });
    });
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            assert_eq!(app.notice, Some("notice.attach_later"));
            app.activate_quick_search_target(
                shell::quick_search::SearchTarget::FoldSection,
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let app = app.read(cx);
        assert_eq!(app.notice, None);
        assert_eq!(app.studio.read(cx).notice, None);
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn storage_error_survives_login_settings_and_navigation_until_dismissed(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let app = cx
        .add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        })
        .0;
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            assert_eq!(app.screen, Screen::Login);
            app.studio.update(cx, |panel, cx| {
                panel.note("notice.session_storage_failed", cx);
            });
        });
    });
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            assert!(app.storage_error);
            app.screen = Screen::Main;
            app.activate_dialog(state::ActiveDialog::Settings, cx);
            app.select_navigation("automation", Section::Automation, cx);
            app.activate_quick_search_target(
                shell::quick_search::SearchTarget::FoldSection,
                cx,
            );
        });
    });
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            assert!(app.storage_error);
            app.dismiss_storage_error(cx);
            assert!(!app.storage_error);
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn failed_new_task_is_not_hidden_by_navigation(cx: &mut TestAppContext) {
    let root = test_root();
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    // A broken index must be quarantined and rebuilt from structured history.
    std::fs::write(sessions.join("index.json"), b"{broken").unwrap();
    std::fs::write(
        sessions.join("history.json"),
        br#"{
            "active": "hist-1",
            "sessions": [
                {
                    "id": "hist-1",
                    "title": "Recovered",
                    "titled": true,
                    "updated_at": 1,
                    "status": { "kind": "idle" },
                    "messages": [],
                    "todos": []
                }
            ]
        }"#,
    )
    .unwrap();
    let app = cx
        .add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        })
        .0;
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            app.activate_quick_search_target(
                shell::quick_search::SearchTarget::FoldSection,
                cx,
            );
        });
    });
    // The storage error is delivered by the 33ms Studio pump; advance the
    // test executor until it lands instead of assuming one fixed tick.
    let mut delivered = false;
    for _ in 0..8 {
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(33));
        cx.run_until_parked();
        delivered = cx.update(|cx| app.read(cx).storage_error);
        if delivered {
            break;
        }
    }
    assert!(delivered, "storage error should reach the app via the pump");
    // Navigation after the notice arrived must not clear it.
    cx.update(|cx| {
        app.update(cx, |app, cx| {
            app.select_navigation("automation", Section::Automation, cx);
        });
    });
    assert!(cx.update(|cx| app.read(cx).storage_error));
    // The damaged original is kept under a corrupt-* name.
    let quarantined: Vec<_> = std::fs::read_dir(&sessions)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("index.corrupt-")
        })
        .collect();
    assert_eq!(quarantined.len(), 1, "broken index should be quarantined");
    assert_eq!(std::fs::read(quarantined[0].path()).unwrap(), b"{broken");
    // A fresh index is rebuilt and keeps the session recovered from history.
    let rebuilt: serde_json::Value = serde_json::from_slice(
        &std::fs::read(sessions.join("index.json")).unwrap(),
    )
    .expect("rebuilt index should be valid JSON");
    let ids: Vec<&str> = rebuilt["sessions"]
        .as_array()
        .expect("rebuilt index has sessions")
        .iter()
        .filter_map(|session| session["id"].as_str())
        .collect();
    assert!(
        ids.contains(&"hist-1"),
        "history session should survive the rebuild: {ids:?}"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quick_search_opens_modal_without_polluting_nav_history_and_matches_sessions(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        br#"{
            "active": "s-1",
            "sessions": [
                {
                    "id": "s-1",
                    "title": "Q3 Revenue Deck",
                    "titled": true,
                    "updated_at": 1700000001000,
                    "status": { "kind": "idle" },
                    "messages": [
                        {
                            "id": "m-1",
                            "role": "user",
                            "content": [
                                { "type": "text", "text": "Prepare **margin** waterfall for Board" }
                            ],
                            "source": { "kind": "user" }
                        }
                    ],
                    "todos": []
                },
                {
                    "id": "s-2",
                    "title": "Weekend Trip",
                    "titled": true,
                    "updated_at": 1700000002000,
                    "status": { "kind": "idle" },
                    "messages": [],
                    "todos": []
                }
            ]
        }"#,
    )
    .unwrap();
    let (app, cx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    cx.run_until_parked();

    // Opening Quick Search must NOT push a placeholder section onto nav_back.
    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            let prev_section = app.section;
            app.open_search(cx);
            assert_eq!(app.active_dialog, state::ActiveDialog::QuickSearch);
            assert_eq!(app.section, prev_section);
            assert_eq!(app.nav_back, Vec::new());
            let query = app.quick_search.query.clone();
            app.set_input_text(&query, "waterfall", cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            let rows = app.quick_search_results(cx);
            assert!(
                rows.iter().any(|row| {
                    row.title.to_lowercase().contains("waterfall")
                        && row.subtitle.as_deref() == Some("Q3 Revenue Deck")
                        || row.title == "Q3 Revenue Deck"
                }),
                "message body search should match Q3 Revenue Deck (via precise message hit or session): {rows:?}"
            );
            assert!(
                rows.iter().all(|row| row.title != "Weekend Trip"),
                "unrelated session should be filtered out"
            );
            app.quick_search.scope = shell::quick_search::SearchScope::Sessions;
            let session_rows = app.quick_search_results(cx);
            assert!(
                session_rows.iter().any(|row| row.title == "Q3 Revenue Deck"),
                "Sessions scope must still match Q3 Revenue Deck: {session_rows:?}"
            );
            app.quick_search.scope = shell::quick_search::SearchScope::All;
            app.confirm_quick_search(cx);
            assert_eq!(app.active_dialog, state::ActiveDialog::None);
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn session_context_menu_supports_point_anchor_pin_rename_and_archive(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        br#"{
            "active": "s-ctx",
            "sessions": [
                {
                    "id": "s-ctx",
                    "title": "Draft Plan",
                    "titled": true,
                    "updated_at": 1700000001000,
                    "status": { "kind": "idle" },
                    "messages": [],
                    "todos": []
                }
            ]
        }"#,
    )
    .unwrap();
    let (app, cx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            // Titlebar dock toggle now toggles the floating A2 task drawer.
            assert!(!app.tasks_drawer_open);
            app.toggle_dock(cx);
            assert!(app.tasks_drawer_open);
            app.toggle_dock(cx);
            assert!(!app.tasks_drawer_open);

            // Point-anchored right-click menu sets sticky anchor + state.
            app.open_session_menu_at(
                "s-ctx",
                gpui::point(px(180.), px(240.)),
                cx,
            );
            let menu = app
                .conversation_actions
                .read(cx)
                .session_menu()
                .cloned()
                .expect("task menu open");
            assert_eq!(menu.session_id, "s-ctx");
            assert!(
                app.ui
                    .overlays
                    .read(cx)
                    .anchor_bounds(&menu.anchor_id)
                    .is_some()
            );

            // Pin, rename, and archive persist through AgentHandle.
            app.toggle_session_pinned("s-ctx", true, cx);
            let list = app.studio.read(cx).agent.list_sessions();
            assert!(list.iter().find(|s| s.id == "s-ctx").unwrap().pinned);

            app.open_conversation_rename("s-ctx", cx);
            assert_eq!(
                app.active_dialog,
                state::ActiveDialog::ConversationRename
            );
            let input =
                app.conversation_actions.read(cx).rename_input().clone();
            app.set_input_text(&input, "Final Launch Plan", cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.confirm_conversation_rename(cx);
            assert_eq!(app.active_dialog, state::ActiveDialog::None);
            let list = app.studio.read(cx).agent.list_sessions();
            assert_eq!(
                list.iter().find(|s| s.id == "s-ctx").unwrap().title,
                "Final Launch Plan"
            );

            app.toggle_session_archived("s-ctx", true, cx);
            let list = app.studio.read(cx).agent.list_sessions();
            assert!(list.iter().find(|s| s.id == "s-ctx").unwrap().archived);
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn receive_invite_code_on_main_preserves_deep_link_status(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let (app, cx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.receive_invite_code("INV123".into(), cx);
            assert_eq!(app.active_dialog, state::ActiveDialog::Invite);
            assert_eq!(
                app.settings.read(cx).invite_inbound_code(),
                Some("INV123")
            );
            assert_eq!(
                app.settings.read(cx).invite_status(),
                Some("invite.deep_link_received")
            );
            assert!(!app.settings.read(cx).invite_pending_open());
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn receive_invite_code_on_login_defers_dialog_until_main(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let (app, cx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            assert_eq!(app.screen, Screen::Login);
            app.receive_invite_code("LOGIN789".into(), cx);
            assert_eq!(app.active_dialog, state::ActiveDialog::None);
            assert_eq!(
                app.settings.read(cx).invite_inbound_code(),
                Some("LOGIN789")
            );
            assert_eq!(
                app.settings.read(cx).invite_status(),
                Some("invite.deep_link_received")
            );
            assert!(app.settings.read(cx).invite_pending_open());

            app.screen = Screen::Main;
            app.flush_pending_invite(cx);
            assert_eq!(app.active_dialog, state::ActiveDialog::Invite);
            assert_eq!(
                app.settings.read(cx).invite_status(),
                Some("invite.deep_link_received")
            );
            assert!(!app.settings.read(cx).invite_pending_open());
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ux06_ux07_dock_sidebar_attention_subrows_click_locates_card_two_and_dismiss_updates_dot(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    let root = test_root();
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    let long_cmd = (0..18)
        .map(|i| format!("echo step-{i}-preparing-report-bundle-and-verifying"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-cards",
            "sessions": [
                {
                    "id": "r-cards",
                    "title": "并行两张待确认卡会话",
                    "titled": true,
                    "updated_at": 300,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "u-a",
                            "role": "user",
                            "content": [{"type": "text", "text": "检查脚本"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-c1",
                    "title": "请求A命令审批",
                    "titled": true,
                    "updated_at": 310,
                    "role": "worker",
                    "root_session_id": "r-cards",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [{
                        "kind": "tool_approval",
                        "card_id": "card-first",
                        "created_at_ms": 100,
                        "call_id": "call-first",
                        "tool_name": "powershell",
                        "target_summary": "运行脚本",
                        "args_hash": "hash-first",
                        "risk_reason": "检查并执行命令",
                        "command_preview": long_cmd
                    }],
                    "messages": [{
                        "id": "sub-c1",
                        "role": "user",
                        "content": [{"type": "text", "text": "检查脚本"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-c2",
                    "title": "请求B目标文件选择",
                    "titled": true,
                    "updated_at": 320,
                    "role": "worker",
                    "root_session_id": "r-cards",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [{
                        "kind": "disambiguation",
                        "card_id": "card-second",
                        "created_at_ms": 200,
                        "prompt": "请选择目标简报文件",
                        "impact_boundary": "仅写入所选文件",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-q1",
                                "label": "季度简报-正式版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-正式版.md"
                            }
                        ]
                    }],
                    "messages": [{
                        "id": "sub-c2",
                        "role": "user",
                        "content": [{"type": "text", "text": "导出简报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "r-err",
                    "title": "失败提醒会话",
                    "titled": true,
                    "updated_at": 200,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-err",
                        "role": "user",
                        "content": [{"type": "text", "text": "整理简报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-err",
                    "title": "错误分支",
                    "titled": true,
                    "updated_at": 205,
                    "role": "worker",
                    "root_session_id": "r-err",
                    "status": {"kind": "error", "message": "upstream 502 bad gateway"},
                    "submission_outcomes": {
                        "sub-err": {"kind": "failed", "message": "upstream 502 bad gateway"}
                    },
                    "messages": [{
                        "id": "sub-err",
                        "role": "user",
                        "content": [{"type": "text", "text": "整理简报"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(3));
    loop {
        // This legacy multi-root fixture has no personal-space binding.
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                if !panel.agent.is_initializing()
                    && panel.agent.active_session_id().is_none()
                {
                    panel.open_session("r-cards", cx);
                }
            });
        });
        // Attention is seeded synchronously. Tick the Studio pump so the
        // asynchronous board snapshot can populate the task drawer too.
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(33));
        draw(cx);
        let ready = cx.read_entity(&app, |app, cx| {
            let panel = app.studio.read(cx);
            !panel.agent.is_initializing()
                && panel.session_attention_map().contains_key("r-err")
                && panel.session_attention_map().contains_key("r-cards")
                && panel.task_drawer_badge_counts().1 > 0
        });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for attention and the task drawer snapshot"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    draw(cx);

    let (card2_nav, err_key) = cx.read_entity(&app, |app, cx| {
        let panel = app.studio.read(cx);
        let c2 = panel
            .session_attention_map()
            .get("r-cards")
            .and_then(|list| {
                list.iter()
                    .find(|i| i.card_id.as_deref() == Some("card-second"))
            })
            .cloned()
            .expect("card-second attention item");
        let key = panel
            .session_attention_map()
            .get("r-err")
            .and_then(|list| list.first())
            .map(|item| item.event_key.clone())
            .expect("r-err attention item");
        (flowy_studio::AttentionNavTarget::from_item(&c2), key)
    });

    // Under A2, the legacy sidebar is removed; verify waiting count in the A2 top bar,
    // then open the attention target for card-second -> jumps to Studio Chat + scrolls + focuses card-second.
    assert!(
        cx.debug_bounds("a2-tasks-waiting-count").is_some(),
        "A2 top bar must surface waiting badge for pending attention"
    );
    cx.update(|_, cx| super::bootstrap::install_shell(cx));
    let tag = app.update(cx, |app, cx| {
        // Unrelated failures and mismatched owners must never yield a toast.
        assert!(app.pending_card_tag("w-err", "card-second", cx).is_none());
        assert!(app.pending_card_tag("w-c1", "card-second", cx).is_none());
        let tag = app.pending_card_tag("w-c2", "card-second", cx).unwrap();
        let target = super::bootstrap::notification_target(&tag).unwrap();
        assert_eq!(target.root_session_id, card2_nav.root_session_id);
        assert_eq!(target.card_id, card2_nav.card_id);
        tag
    });
    cx.simulate_system_notification_response(
        gpui::SystemNotificationResponse {
            tag: tag.into(),
            action_id: Some("open".into()),
        },
    );
    draw(cx);

    cx.update(|window, cx| {
        let app_ref = app.read(cx);
        assert_eq!(app_ref.section, Section::Studio);
        let studio = app_ref.studio.read(cx);
        assert_eq!(studio.surface, flowy_studio::StudioSurface::Chat);
        assert_eq!(studio.pending_card_focus_id(), Some("card-second"));
        assert!(studio.is_pending_card_focused("card-second", window));
        assert!(!studio.is_pending_card_focused("card-first", window));
    });
    let stack = cx
        .debug_bounds("pending-cards-stack")
        .expect("pending-cards-stack in app");
    let card2 = cx
        .debug_bounds("chat-pending-disambig-card")
        .expect("card-second in app");
    assert!(
        card2.top() >= stack.top()
            && card2.bottom() <= stack.bottom() + gpui::px(2.),
        "sidebar entry must scroll card-second into viewport (card2={card2:?}, stack={stack:?})"
    );

    // Dismiss w-err alert -> disappears from sidebar while r-cards stays highlighted.
    app.update(cx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.dismiss_attention("w-err".into(), err_key, cx);
        });
    });
    let dismiss_deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(3));
    loop {
        draw(cx);
        let dismissed = cx.read_entity(&app, |app, cx| {
            app.studio
                .read(cx)
                .session_attention_map()
                .get("r-err")
                .is_none_or(Vec::is_empty)
        });
        if dismissed || std::time::Instant::now() >= dismiss_deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    draw(cx);

    cx.update(|_window, cx| {
        let panel = app.read(cx).studio.read(cx);
        assert!(
            panel
                .session_attention_map()
                .get("r-err")
                .is_none_or(Vec::is_empty)
        );
        assert!(
            panel
                .session_attention_map()
                .get("r-cards")
                .is_some_and(|v| v.len() == 2)
        );
        let (_, waiting, _) = panel.task_drawer_badge_counts();
        assert!(
            waiting >= 1,
            "unrelated pending card must keep waiting badge count non-zero after dismissing r-err"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s2_t3_four_entries_same_screen_with_open_sidebar_and_colliding_card_titles(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    let root = test_root();
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    let long_cmd = (0..18)
        .map(|i| format!("echo verify step-{i}-report-bundle"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-same",
            "sessions": [
                {
                    "id": "r-same",
                    "title": "同名卡片四入口消歧会话",
                    "titled": true,
                    "updated_at": 400,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "u-s1",
                            "role": "user",
                            "content": [{"type": "text", "text": "修改第一份报告"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "u-s2",
                            "role": "user",
                            "content": [{"type": "text", "text": "修改第二份报告"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-s1",
                    "title": "同名分支",
                    "titled": true,
                    "updated_at": 310,
                    "role": "worker",
                    "root_session_id": "r-same",
                    "status": {"kind": "waiting_for_user"},
                    "card_origins": {"card-same-1": "u-s1"},
                    "pending_cards": [{
                        "kind": "tool_approval",
                        "card_id": "card-same-1",
                        "created_at_ms": 100,
                        "call_id": "call-same-1",
                        "tool_name": "powershell",
                        "target_summary": "请确认目标 report.md",
                        "args_hash": "hash-same-1",
                        "risk_reason": "准备更新第一份 report.md",
                        "command_preview": long_cmd
                    }],
                    "messages": [{
                        "id": "sub-s1",
                        "role": "user",
                        "content": [{"type": "text", "text": "修改第一份报告"}],
                        "source": {"kind": "user"}
                    }],
                    "submission_attributions": {
                        "sub-s1": {"origin_message_id": "u-s1"}
                    }
                },
                {
                    "id": "w-s2",
                    "title": "同名分支",
                    "titled": true,
                    "updated_at": 320,
                    "role": "worker",
                    "root_session_id": "r-same",
                    "status": {"kind": "waiting_for_user"},
                    "card_origins": {"card-same-2": "u-s2"},
                    "pending_cards": [{
                        "kind": "disambiguation",
                        "card_id": "card-same-2",
                        "created_at_ms": 200,
                        "prompt": "请确认目标 report.md",
                        "impact_boundary": "仅修改 archive/report.md，不影响 docs/report.md",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-b1",
                                "label": "archive/report.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "archive/report.md"
                            }
                        ]
                    }],
                    "messages": [{
                        "id": "sub-s2",
                        "role": "user",
                        "content": [{"type": "text", "text": "修改第二份报告"}],
                        "source": {"kind": "user"}
                    }],
                    "submission_attributions": {
                        "sub-s2": {"origin_message_id": "u-s2"}
                    }
                },
                {
                    "id": "r-other",
                    "title": "对照其他会话",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": []
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.dock_visible = true;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(3));
    loop {
        draw(cx);
        let ready = cx.read_entity(&app, |app, cx| {
            let panel = app.studio.read(cx);
            !panel.agent.is_initializing()
                && panel.session_attention_map().contains_key("r-same")
        });
        if ready || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.update(cx, |app, cx| {
        assert!(app.dock_visible, "sidebar must stay OPEN during test");
        app.studio.update(cx, |panel, cx| {
            panel.open_session("r-same", cx);
            cx.notify();
        });
    });
    draw(cx);

    let (
        card1_nav,
        card1_title,
        card2_title,
        origin_2,
        sidebar_2,
        queue_2,
        board_2,
    ) = cx.read_entity(&app, |app, cx| {
        let panel = app.studio.read(cx);
        let items = panel
            .session_attention_map()
            .get("r-same")
            .cloned()
            .expect("r-same attention items");
        assert_eq!(items.len(), 2);
        let c1 = items
            .iter()
            .find(|i| i.card_id.as_deref() == Some("card-same-1"))
            .expect("card-same-1");
        let c2 = items
            .iter()
            .find(|i| i.card_id.as_deref() == Some("card-same-2"))
            .expect("card-same-2");
        let state = app.t("board.state_needs_approval");
        let s2_summary = format!("{state} · {}", c2.title);
        (
            flowy_studio::AttentionNavTarget::from_item(c1),
            c1.title.clone(),
            c2.title.clone(),
            app.tf(
                "a11y.origin_attention_target_titled",
                &[("title", s2_summary.as_str())],
            ),
            app.tf(
                "a11y.sidebar_attention_target_titled",
                &[("title", s2_summary.as_str())],
            ),
            app.tf(
                "a11y.queue_attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
            app.tf(
                "a11y.board_attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
        )
    });
    assert_ne!(
        card1_title, card2_title,
        "colliding cross-worker card titles must disambiguate cleanly"
    );
    let unique_labels: std::collections::BTreeSet<&str> = [
        origin_2.as_str(),
        sidebar_2.as_str(),
        queue_2.as_str(),
        board_2.as_str(),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        unique_labels.len(),
        4,
        "all 4 entrypoints must carry distinct accessible labels"
    );

    fn reset_scroll_to_card1(
        app: &Entity<FlowyApp>,
        nav: &flowy_studio::AttentionNavTarget,
        cx: &mut VisualTestContext,
    ) {
        let nav = nav.clone();
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                panel.open_attention_target(nav, cx);
                cx.notify();
            });
        });
        draw(cx);
    }
    fn assert_card2_hit(
        app: &Entity<FlowyApp>,
        cx: &mut VisualTestContext,
        ctx: &str,
    ) {
        cx.update(|window, cx| {
            let app_ref = app.read(cx);
            assert!(
                app_ref.dock_visible,
                "{ctx}: sidebar must remain OPEN throughout navigation"
            );
            let studio = app_ref.studio.read(cx);
            assert_eq!(studio.surface, flowy_studio::StudioSurface::Chat);
            assert_eq!(studio.pending_card_focus_id(), Some("card-same-2"));
            assert!(
                studio.is_pending_card_focused("card-same-2", window),
                "{ctx}: focus must land on card-same-2"
            );
            assert!(
                !studio.is_pending_card_focused("card-same-1", window),
                "{ctx}: focus must NOT stick on card-same-1"
            );
        });
        let stack = cx
            .debug_bounds("pending-cards-stack")
            .expect("pending-cards-stack bounds");
        let card2 = cx
            .debug_bounds("chat-pending-disambig-card")
            .expect("card-same-2 bounds");
        assert!(
            card2.top() >= stack.top()
                && card2.bottom() <= stack.bottom() + gpui::px(2.),
            "{ctx}: card-same-2 must scroll into stack viewport ({card2:?} vs {stack:?})"
        );
    }

    // Under A2, the legacy sidebar is retired; origin pill stays uniquely addressable.
    cx.update(|window, _| {
        let origin_hits = window
            .find_all_by_label(&origin_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        let sidebar_hits = window
            .find_all_by_label(&sidebar_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(
            origin_hits, 1,
            "same-screen origin pill must be uniquely addressable: {origin_2}"
        );
        assert_eq!(
            sidebar_hits, 0,
            "legacy sidebar subrow must be absent under A2 shell"
        );
    });

    // Entry 1: Original question pill
    reset_scroll_to_card1(&app, &card1_nav, cx);
    let b1 = cx.update(|w, _| {
        w.find_all_by_label(&origin_2)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("origin-2")
            .bounds()
    });
    cx.simulate_click(b1.center(), gpui::Modifiers::none());
    draw(cx);
    assert_card2_hit(&app, cx, "entry1-origin-pill");

    // Entry 2: A2 task drawer opens cleanly without duplicating legacy sidebar rows.
    reset_scroll_to_card1(&app, &card1_nav, cx);
    let tasks_bounds = cx
        .debug_bounds("a2-tasks-trigger")
        .expect("a2-tasks-trigger bounds");
    cx.simulate_click(tasks_bounds.center(), gpui::Modifiers::none());
    draw(cx);
    assert!(cx.debug_bounds("task-drawer-popover").is_some());
    app.update(cx, |app, cx| {
        app.close_tasks_drawer(cx);
    });
    draw(cx);

    // Entry 3: Under A2 (`host_owns_shell_top_bar = true`), the retired bottom
    // `bg-tasks-pill` is replaced by the top-bar `a2-tasks-trigger` drawer, so
    // `bg-tasks-trigger` must not duplicate it while Entry 4 (Board) remains live.
    reset_scroll_to_card1(&app, &card1_nav, cx);
    assert!(
        cx.debug_bounds("bg-tasks-trigger").is_none(),
        "A2 shell must not render duplicate bottom bg-tasks-trigger"
    );

    // Entry 4: Progress Board chip (sidebar OPEN)
    reset_scroll_to_card1(&app, &card1_nav, cx);
    app.update(cx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            panel.set_surface(flowy_studio::StudioSurface::Board, cx);
            cx.notify();
        });
    });
    draw(cx);
    let b4 = cx.update(|w, _| {
        w.find_all_by_label(&board_2)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("board-2")
            .bounds()
    });
    cx.simulate_click(b4.center(), gpui::Modifiers::none());
    draw(cx);
    assert_card2_hit(&app, cx, "entry4-board-chip");

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn activate_dialog_clears_skills_create_menu_and_library_popup(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    let root = test_root();
    std::fs::create_dir_all(&root).unwrap();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.section = Section::Skills;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.skills.update(cx, |s, cx| s.set_create_menu(true, cx));
        app
    });
    draw(cx);
    app.read_with(cx, |app, cx| {
        assert!(app.skills.read(cx).create_menu());
        assert_eq!(
            app.ui.overlays.read(cx).active_scope(),
            Some("skills-create-menu".into())
        );
    });

    app.update(cx, |app, cx| {
        app.activate_dialog(state::ActiveDialog::QuickSearch, cx);
    });
    draw(cx);
    app.read_with(cx, |app, cx| {
        assert!(!app.skills.read(cx).create_menu());
        assert_eq!(
            app.ui.overlays.read(cx).active_scope(),
            Some("quick-search".into())
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn personalization_remains_editable_with_local_notice_and_create_is_hidden(
    cx: &mut TestAppContext,
) {
    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    fn window_has_no_button(cx: &mut VisualTestContext, label: &str) -> bool {
        cx.update(|window, _| {
            window.find_all_by_label(label).iter().all(|node| {
                node.role() != Some(accesskit::Role::Button) || !node.visible()
            })
        })
    }

    let root = test_root();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.section = Section::More;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    draw(cx);

    let personal = cx.read_entity(&app, |app, _| app.t("more.personal"));
    let avatar = cx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger bounds");
    cx.simulate_click(avatar.center(), gpui::Modifiers::none());
    draw(cx);
    cx.update(|window, _| {
        assert_eq!(
            window
                .find_all_by_label(&personal)
                .iter()
                .filter(|node| {
                    node.role() == Some(accesskit::Role::Button)
                        && node.visible()
                })
                .count(),
            0,
            "personalization is only available via settings"
        );
    });
    cx.update_entity(&app, |app, cx| {
        app.user_menu = false;
        cx.notify();
    });
    draw(cx);

    let notice_bounds = cx
        .debug_bounds("personalization-local-only-notice")
        .expect("personalization local-only notice bounds");
    assert!(notice_bounds.size.width > px(100.));
    assert!(notice_bounds.size.height > px(20.));

    cx.update(|window, cx| {
        app.update(cx, |app, cx| {
            let nickname = app.personalization.read(cx).nickname().clone();
            let presentation = nickname.read(cx).presentation();
            assert!(!presentation.is_disabled());
            assert!(!presentation.is_readonly());
            nickname.update(cx, |state, cx| {
                state.set_value("Ada", window, cx);
            });
            app.personalization
                .update(cx, |ctrl, cx| ctrl.touch_profile(cx));
        });
    });
    assert_eq!(crate::persona::load(&root).nickname, "Ada");
    assert!(
        window_has_no_button(cx, "Create"),
        "retired Create placeholder entry must not render"
    );
    let creation = cx.read_entity(&app, |app, _| app.t("dock.creation"));
    cx.update_entity(&app, |app, cx| {
        app.activate_dialog(state::ActiveDialog::Settings, cx);
    });
    draw(cx);
    assert!(
        !window_has_no_button(cx, &creation),
        "shipped Creation Desk settings shortcut must render while creation_enabled is true"
    );
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.toggle_pref(settings::PrefToggle::Creation, cx);
        });
    });
    draw(cx);
    assert!(
        window_has_no_button(cx, &creation),
        "Creation Desk settings shortcut must hide when disabled in preferences"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn scheduled_automation_unread_badge_direct_open_retry_feedback_and_archive_undo_count(
    cx: &mut TestAppContext,
) {
    use crate::notifications::{
        NotificationAction, NotificationItem, NotificationKind,
        NotificationStore, NotificationTab,
    };
    use flowy_automation::schedule::{
        CalendarFrequency, CalendarRule, TriggerSpec,
    };
    use flowy_automation::{Action, AutomationInput, RunStatus};
    use flowy_studio::AutomationUiAction;

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
    }

    let root = test_root();
    let session = crate::session::Session {
        access_token: "automation-test".into(),
        email: "automation@example.com".into(),
        display_name: "Automation".into(),
        user_id: Some(42),
    };
    let key = crate::app::verified_account_key(&session).unwrap();
    SessionStore::new(root.clone()).save(&session).unwrap();
    let _ = NotificationStore::new(root.clone()).load_or_init(&key, 1_000);
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.cloud_sync.update(
            cx,
            crate::app::runtime::cloud_sync::CloudSyncRuntime::reset,
        );
        app.screen = Screen::Main;
        app.inspecting_work = true;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    draw(cx);

    let (conv_a, conv_b) = app.update(cx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        agent.set_automation_account(Some("test-account-auto".into()));
        let a = agent.create_router_session().unwrap();
        let b = agent.create_router_session().unwrap();
        // Open conv_b first so conv_a sits unselected in the sidebar.
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&b, cx);
        });
        (a, b)
    });
    draw(cx);

    // 1. Ingest 1 unread AutomationFinished -> A2 avatar trigger renders unread dot.
    app.update(cx, |app, cx| {
        let summary = app.t("notifications.automation_interrupted");
        assert!(app.notifications.inbox_mut().ingest(
            NotificationItem {
                event_key: NotificationItem::automation_run_key("run-int-1"),
                kind: NotificationKind::AutomationFinished,
                title: "Morning Digest".to_owned(),
                summary,
                created_at_ms: 2_000,
                read: false,
                root_session_id: Some(conv_a.clone()),
                action: NotificationAction::AutomationRun {
                    run_id: "run-int-1".to_owned(),
                    conversation_id: Some(conv_a.clone()),
                },
            },
            false,
        ));
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("a2-avatar-unread-dot").is_some(),
        "single unread automation result must paint avatar unread dot"
    );
    app.read_with(cx, |app, _| {
        assert_eq!(app.notifications.session_unread_summary(&conv_a).total, 1);
    });

    // 2. Ingest 2nd unread for same session -> session unread total upgrades to 2 and avatar dot stays lit.
    app.update(cx, |app, cx| {
        let summary = app.t("notifications.automation_succeeded");
        assert!(app.notifications.inbox_mut().ingest(
            NotificationItem {
                event_key: NotificationItem::automation_run_key("run-ok-2"),
                kind: NotificationKind::AutomationFinished,
                title: "Evening Digest".to_owned(),
                summary,
                created_at_ms: 3_000,
                read: false,
                root_session_id: Some(conv_a.clone()),
                action: NotificationAction::AutomationRun {
                    run_id: "run-ok-2".to_owned(),
                    conversation_id: Some(conv_a.clone()),
                },
            },
            false,
        ));
        cx.notify();
    });
    draw(cx);
    assert!(
        cx.debug_bounds("a2-avatar-unread-dot").is_some(),
        "multiple unread items must keep avatar unread dot lit"
    );
    app.read_with(cx, |app, _| {
        assert_eq!(app.notifications.session_unread_summary(&conv_a).total, 2);
    });

    // 3. An invalid run ID cannot navigate or consume either run, even in its own conversation.
    app.update(cx, |app, cx| {
        app.studio
            .update(cx, |panel, cx| panel.open_session(&conv_a, cx));
        app.section = Section::Skills;
        app.activate_notification_by_key(
            &NotificationItem::automation_run_key("run-ok-2"),
            cx,
        );
    });
    draw(cx);
    app.read_with(cx, |app, cx| {
        assert_eq!(app.section, Section::Skills);
        assert_eq!(
            app.studio.read(cx).agent.active_session_id().as_deref(),
            Some(conv_a.as_str())
        );
        assert_eq!(app.notifications.session_unread_summary(&conv_a).total, 2);
    });
    assert!(cx.debug_bounds("a2-avatar-unread-dot").is_some());
    app.update(cx, |app, cx| {
        app.select_navigation("chat", Section::Studio, cx);
    });
    draw(cx);

    // 4. Retry error mapping & Chat notice forwarding + NotVerified opens ⏰ N popover.
    let stale_run = flowy_automation::RunId::generate();
    let task_input = |title: &str| AutomationInput {
        title: title.to_owned(),
        action: Action::AgentTask {
            prompt: "summarise today".to_owned(),
        },
        trigger: TriggerSpec::Calendar(CalendarRule {
            time_zone: "Etc/UTC".parse().unwrap(),
            local_time: chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
            frequency: CalendarFrequency::Daily,
        }),
        access: flowy_automation::Access::Read,
    };
    let (
        pending_id,
        confirmed_id,
        archived_task_id,
        reminder_chat_id,
        reminder_page_id,
    ) = app.update(cx, |app, cx| {
        let service = app
            .automations
            .read(cx)
            .service()
            .cloned()
            .expect("automation service running");
        // Both fixtures are ordinary Home Router conversations. Persist the
        // complete validated scope instead of creating legacy NULL rows.
        let home_scope =
            serde_json::to_string(&flowy_agent::TurnScope::home()).unwrap();
        assert_eq!(
            app.studio
                .read(cx)
                .agent
                .active_context_scope_key()
                .as_deref(),
            Some("home")
        );
        let pending = service
            .create_pending_in_scope(
                &conv_a,
                task_input("Unconfirmed Task"),
                &home_scope,
            )
            .unwrap();
        let pending_other = service
            .create_pending_in_scope(
                &conv_b,
                task_input("Other Conv Unconfirmed"),
                &home_scope,
            )
            .unwrap();
        let confirmed = service
            .create_in_scope(&conv_a, task_input("Confirmed Task"), &home_scope)
            .unwrap();
        let archived_task = service
            .create_in_scope(&conv_b, task_input("Archived Task"), &home_scope)
            .unwrap();
        let reminder_input = |title: &str| AutomationInput {
            title: title.to_owned(),
            action: Action::Reminder {
                text: "Ping".to_owned(),
            },
            trigger: TriggerSpec::Calendar(CalendarRule {
                time_zone: "Etc/UTC".parse().unwrap(),
                local_time: chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                frequency: CalendarFrequency::Daily,
            }),
            access: flowy_automation::Access::Read,
        };
        let reminder_chat = service
            .create_in_scope(
                &conv_a,
                reminder_input("Chat Reminder"),
                &home_scope,
            )
            .unwrap();
        let reminder_page = service
            .create_in_scope(
                &conv_a,
                reminder_input("Page Reminder"),
                &home_scope,
            )
            .unwrap();
        // Put conv_a on Chat surface so top-bar ⏰ N popover mounts when opened.
        app.studio.update(cx, |panel, cx| {
            panel.set_surface(flowy_studio::StudioSurface::Chat, cx);
        });
        // Unconfirmed task belonging to another conversation (conv_b) must NOT
        // open conv_a's ⏰ N popover.
        app.handle_automation_action(
            &AutomationUiAction::Retry(pending_other.id, stale_run),
            cx,
        );
        assert_eq!(app.studio.read(cx).notice, Some("auto.needs_confirm"));
        (
            pending.id,
            confirmed.id,
            archived_task.id,
            reminder_chat.id,
            reminder_page.id,
        )
    });
    draw(cx);
    assert!(
        cx.debug_bounds("conversation-automations-popover")
            .is_none(),
        "NotVerified retry for another conversation's task must not open active popover"
    );

    app.update(cx, |app, cx| {
        app.handle_automation_action(
            &AutomationUiAction::Retry(pending_id, stale_run),
            cx,
        );
        assert_eq!(app.studio.read(cx).notice, Some("auto.needs_confirm"));
    });
    draw(cx);
    assert!(
        cx.debug_bounds("conversation-automations-popover")
            .is_some(),
        "NotVerified retry on Chat surface must open ⏰ N automations popover"
    );

    app.update(cx, |app, cx| {
        let service = app
            .automations
            .read(cx)
            .service()
            .cloned()
            .expect("automation service running");

        // RunNow from Chat surface surfaces "auto.retry_started" (not "auto.saved"),
        // whereas RunNow from Section::Automation keeps "auto.saved".
        service.set_signed_in(true);
        app.section = Section::Studio;
        // A stale card must never fall back to running the task by ID.
        app.handle_automation_action(
            &AutomationUiAction::Retry(reminder_chat_id, stale_run),
            cx,
        );
        assert_ne!(app.studio.read(cx).notice, Some("auto.retry_started"));
        assert_eq!(service.history(reminder_chat_id, 1).unwrap().len(), 0);
        app.handle_automation_action(
            &AutomationUiAction::RunNow(reminder_chat_id),
            cx,
        );
        assert_eq!(app.studio.read(cx).notice, Some("auto.retry_started"));
        app.section = Section::Automation;
        app.handle_automation_action(
            &AutomationUiAction::RunNow(reminder_page_id),
            cx,
        );
        assert_eq!(app.automations.read(cx).feedback(), Some("auto.saved"));
        app.section = Section::Studio;

        // Missing automation -> "auto.not_found".
        app.handle_automation_action(
            &AutomationUiAction::Retry(
                flowy_automation::AutomationId::generate(),
                stale_run,
            ),
            cx,
        );
        assert_eq!(app.studio.read(cx).notice, Some("auto.not_found"));

        // Signed-out retry on confirmed -> "auto.unavailable".
        service.set_signed_in(false);
        app.handle_automation_action(
            &AutomationUiAction::Retry(confirmed_id, stale_run),
            cx,
        );
        assert_eq!(app.studio.read(cx).notice, Some("auto.unavailable"));

        // Archive conv_b (1 enabled task + 1 unconfirmed) -> paused_automations == 1 in undo toast,
        // and retrying archived_task maps to "auto.archived_cannot_run".
        app.toggle_session_archived(&conv_b, true, cx);
        assert_eq!(
            app.conversation_actions
                .read(cx)
                .archive_undo_paused_automations(),
            Some(1)
        );
        app.handle_automation_action(
            &AutomationUiAction::Retry(archived_task_id, stale_run),
            cx,
        );
        assert_eq!(
            app.studio.read(cx).notice,
            Some("auto.archived_cannot_run")
        );

        // Undo archive restores the paused automation.
        app.undo_last_archive(cx);
        assert!(service.get(archived_task_id).unwrap().enabled);

        // Sync Interrupted run on conv_b (unselected) into NotificationInbox.
        let store_path =
            crate::app::runtime::automation_runtime::automation_store_path(
                &root,
                Some(&key),
            );
        let store =
            flowy_automation::AutomationStore::open(&store_path).unwrap();
        store
            .bind_host(
                service
                    .get(archived_task_id)
                    .unwrap()
                    .owner_key
                    .as_deref()
                    .unwrap(),
            )
            .unwrap();
        let mut interrupted =
            flowy_automation::Run::started(archived_task_id, 4_000);
        interrupted.status = RunStatus::Interrupted;
        interrupted.finished_at_ms = Some(5_000);
        store.save_run(&interrupted).unwrap();
        drop(store);
        app.notifications.set_last_automation_runs_rev(u64::MAX);
        app.sync_automation_notifications(cx);
        assert_eq!(
            app.notifications.session_unread_summary(&conv_b).automation,
            1,
            "sync_automation_notifications must ingest RunStatus::Interrupted"
        );
        let expected_summary = app.t("notifications.automation_interrupted");
        assert!(
            app.notifications
                .items(NotificationTab::TaskMessages)
                .iter()
                .any(|item| item.summary.contains(&expected_summary)),
            "interrupted notification must carry localized interrupted summary"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn undo_verified_mutation_event_runs_on_background_worker_and_surfaces_honest_failure(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });

    let sid_a = app.update(cx, |app, cx| {
        let sid = app
            .studio
            .read(cx)
            .agent
            .create_router_session()
            .expect("create session A");
        app.studio
            .read(cx)
            .agent
            .select_session(&sid)
            .expect("select session A");
        app.on_studio_event(
            &flowy_studio::StudioEvent::UndoVerifiedMutation {
                session_id: sid.clone(),
                run_id: "run-missing-1".into(),
                task_id: "task-missing-1".into(),
                target_wal_seq: 0,
            },
            cx,
        );
        assert_eq!(
            app.studio.read(cx).notice,
            Some("verify.summary.undo_requested"),
            "undo start must immediately surface requested notice"
        );
        assert!(
            app.undo_verify_task.is_some(),
            "undo must run asynchronously on background_worker"
        );
        sid
    });
    assert_ne!(sid_a, "");

    // Wait for the background worker (`flowy-undo-wal`) to complete and settle
    // back onto the UI thread with an honest failure notice.
    crate::app::test_support::wait_for_background_worker(
        cx,
        std::time::Duration::from_secs(5),
        "background_worker undo_failed settlement",
        || {
            cx.read_entity(&app, |app, cx| {
                app.undo_verify_task.is_none()
                    && app.studio.read(cx).notice
                        == Some("verify.summary.undo_failed")
            })
        },
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn undo_verified_mutation_fences_notice_when_switching_to_another_session_in_flight(
    cx: &mut TestAppContext,
) {
    let root = test_root();
    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.section = Section::Studio;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });

    app.update(cx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        let sid_a = agent.create_router_session().expect("create session A");
        let sid_b = agent.create_router_session().expect("create session B");
        agent.select_session(&sid_a).expect("select A");

        // Trigger undo for Session A, then immediately switch to Session B and
        // clear Session B's notice BEFORE the background worker finishes.
        app.on_studio_event(
            &flowy_studio::StudioEvent::UndoVerifiedMutation {
                session_id: sid_a,
                run_id: "run-a-1".into(),
                task_id: "task-a-1".into(),
                target_wal_seq: 0,
            },
            cx,
        );
        assert!(app.undo_verify_task.is_some());

        agent.select_session(&sid_b).expect("select B");
        app.on_studio_event(
            &flowy_studio::StudioEvent::SessionOpened(sid_b),
            cx,
        );
        app.studio
            .update(cx, |panel, cx| panel.set_notice(None, cx));
        app.notice = None;
    });

    crate::app::test_support::wait_for_background_worker(
        cx,
        std::time::Duration::from_secs(5),
        "background_worker cross-session undo fencing",
        || cx.read_entity(&app, |app, _| app.undo_verify_task.is_none()),
    );

    cx.read_entity(&app, |app, cx| {
        assert_eq!(
            app.studio.read(cx).notice,
            None,
            "Session A undo settlement must NEVER overwrite Session B's notice banner"
        );
        assert_eq!(app.notice, None);
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
