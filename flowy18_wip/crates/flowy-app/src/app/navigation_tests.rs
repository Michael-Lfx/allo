use super::*;
use crate::app::test_support::{open_sized_app, settle_frames, test_root};
use crate::session::SessionStore;
use gpui::{Modifiers, TestAppContext, point, px};
use gpui_kit::test::TestQueryExt as _;

#[test]
fn push_section_decision_handles_noop_and_board_chat_reentry() {
    assert_eq!(
        decide_push_section(
            Section::Studio,
            Section::Studio,
            StudioSurface::Home,
        ),
        PushSectionAction::NoOp
    );
    assert_eq!(
        decide_push_section(
            Section::Studio,
            Section::Studio,
            StudioSurface::Chat,
        ),
        PushSectionAction::NoOp
    );
    assert_eq!(
        decide_push_section(
            Section::Board,
            Section::Board,
            StudioSurface::Board,
        ),
        PushSectionAction::NoOp
    );
    assert_eq!(
        decide_push_section(
            Section::Library,
            Section::Library,
            StudioSurface::Board,
        ),
        PushSectionAction::NoOp
    );
    assert_eq!(
        decide_push_section(
            Section::Board,
            Section::Board,
            StudioSurface::Chat,
        ),
        PushSectionAction::Transition {
            back_entry: Section::Studio,
        }
    );
    assert_eq!(
        decide_push_section(
            Section::Board,
            Section::Board,
            StudioSurface::Home,
        ),
        PushSectionAction::Transition {
            back_entry: Section::Studio,
        }
    );
    assert_eq!(
        decide_push_section(
            Section::Board,
            Section::Studio,
            StudioSurface::Chat,
        ),
        PushSectionAction::Transition {
            back_entry: Section::Board,
        }
    );
    assert_eq!(
        decide_push_section(
            Section::Board,
            Section::Library,
            StudioSurface::Chat,
        ),
        PushSectionAction::Transition {
            back_entry: Section::Studio,
        }
    );
    assert_eq!(
        decide_push_section(
            Section::Studio,
            Section::Board,
            StudioSurface::Chat,
        ),
        PushSectionAction::Transition {
            back_entry: Section::Studio,
        }
    );
}

#[gpui::test]
fn board_chat_navigation_syncs_section_and_allows_reentry_and_back(
    cx: &mut TestAppContext,
) {
    let root = test_root("board-nav");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        br#"{
            "active": "s-board-nav",
            "sessions": [
                {
                    "id": "s-board-nav",
                    "title": "Board Jump Session",
                    "titled": true,
                    "updated_at": 1700000001000,
                    "status": { "kind": "idle" },
                    "messages": [
                        {
                            "id": "m-1",
                            "role": "user",
                            "content": [
                                { "type": "text", "text": "Prepare Q4 summary" }
                            ],
                            "source": { "kind": "user" }
                        }
                    ],
                    "todos": []
                }
            ]
        }"#,
    )
    .unwrap();

    let (app, cx) = cx.add_window_view(|window, cx| {
        let mut app =
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx);
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app
    });
    cx.run_until_parked();

    // 1. Navigate to Board from Home.
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.select_navigation("board", Section::Board, cx);
            assert_eq!(app.section, Section::Board);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
            assert_eq!(app.nav_back, vec![Section::Studio]);
        });
    });

    // 2. Open a session from Board ("打开对话" flow). Observer /
    // SessionsChanged must sync `app.section` to `Studio` and push
    // `Board` onto `nav_back`.
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.studio.update(cx, |panel, cx| {
                panel.open_session("s-board-nav", cx);
            });
        });
    });
    cx.run_until_parked();
    cx.read_entity(&app, |app, cx| {
        assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.nav_back, vec![Section::Studio, Section::Board]);
    });

    // 3. Click sidebar Progress Board again -> returns to Board and
    // pushes Studio onto nav_back.
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.select_navigation("board", Section::Board, cx);
            assert_eq!(app.section, Section::Board);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
            assert_eq!(
                app.nav_back,
                vec![Section::Studio, Section::Board, Section::Studio]
            );
        });
    });

    // 4. Back returns to Chat, then Back again returns to Board.
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.navigate_back(cx);
            assert_eq!(app.section, Section::Studio);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
            app.navigate_back(cx);
            assert_eq!(app.section, Section::Board);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
        });
    });

    // 5. Simulate desynced re-entry: `app.section == Section::Board` while
    // `studio.surface` moved to `Chat` before observer/event sync ran.
    cx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.nav_back = vec![Section::Studio];
            app.nav_forward.clear();
            app.studio.update(cx, |panel, cx| {
                panel.set_surface(StudioSurface::Chat, cx);
            });
            // Call immediately before GPUI flushes observers: `push_section`
            // must NOT no-op; it must push `Studio` and reopen Board.
            app.select_navigation("board", Section::Board, cx);
            assert_eq!(app.section, Section::Board);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Board);
            assert_eq!(app.nav_back, vec![Section::Studio, Section::Studio]);
            app.navigate_back(cx);
            assert_eq!(app.section, Section::Studio);
            assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
        });
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn p1_1_more_section_credit_pill_mounts_root_credit_card_and_dismisses(
    cx: &TestAppContext,
) {
    let root = test_root("p1-1-more-credits");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.push_section(Section::More, cx);
    });
    settle_frames(&mut vcx);

    assert!(
        vcx.debug_bounds("studio-top-bar").is_none(),
        "StudioPanel must be unmounted on Section::More"
    );
    let custom_caption_bar =
        app.read_with(&vcx, |app, _| app.custom_caption_bar);
    let shell_bar = vcx
        .debug_bounds("a2-shell-top-bar")
        .expect("a2-shell-top-bar must render on Section::More");
    let more_bar = vcx
        .debug_bounds("more-top-bar")
        .expect("more-top-bar must render on Section::More");
    assert!(
        (f32::from(more_bar.size.height) - theme::TOP_BAR_HEIGHT).abs() < 1.0,
        "more-top-bar must be 44px tall: {more_bar:?}"
    );
    assert!(
        vcx.debug_bounds("dock-top-bar").is_none(),
        "dock-top-bar must be omitted under A2 unified shell top bar"
    );
    if custom_caption_bar {
        let caption = vcx
            .debug_bounds("window-caption-bar")
            .expect("window-caption-bar must render on Section::More");
        assert_eq!(caption.size.height, px(theme::WINDOW_CAPTION_HEIGHT));
        assert!(
            caption.bottom() <= shell_bar.top() + px(0.5),
            "caption bar {caption:?} must sit above a2-shell-top-bar {shell_bar:?}"
        );
    }
    assert!(
        shell_bar.bottom() <= more_bar.top() + px(0.5),
        "a2-shell-top-bar {shell_bar:?} must sit above more-top-bar {more_bar:?}"
    );

    assert!(
        vcx.debug_bounds("credit-pill-trigger").is_none(),
        "legacy credit-pill-trigger is retired into user avatar menu"
    );
    let trigger = vcx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger must render on Section::More");
    let env_label = app.read_with(&vcx, |app, _| app.t("env.popover_title"));
    assert!(vcx.debug_bounds("account-menu-bounds").is_none());

    // Click user-avatar-trigger -> root mounts account-menu-bounds even though StudioPanel is unmounted.
    vcx.simulate_click(trigger.center(), Modifiers::none());
    settle_frames(&mut vcx);
    let menu = vcx
        .debug_bounds("account-menu-bounds")
        .expect("clicking user-avatar-trigger on Section::More must mount account-menu-bounds");
    assert!(menu.size.width > px(100.) && menu.size.height > px(40.));

    // Clicking outside dismisses account-menu-bounds cleanly.
    vcx.simulate_click(point(px(40.), px(260.)), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("account-menu-bounds").is_none(),
        "clicking outside account-menu-bounds must dismiss it"
    );

    // Re-open, then opening the A2 task drawer must dismiss account-menu-bounds.
    vcx.simulate_click(trigger.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("account-menu-bounds").is_some());
    app.update(&mut vcx, |app, cx| {
        app.toggle_tasks_drawer(cx);
    });
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("account-menu-bounds").is_none(),
        "toggle_tasks_drawer must dismiss account-menu-bounds"
    );

    // Close task drawer, re-open account menu, then verify OverlayEvent::CloseRequested("user-menu") dismisses it.
    app.update(&mut vcx, |app, cx| {
        app.close_tasks_drawer(cx);
    });
    settle_frames(&mut vcx);
    vcx.simulate_click(trigger.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("account-menu-bounds").is_some());
    app.update(&mut vcx, |app, cx| {
        app.ui.overlays.update(cx, |_, cx| {
            cx.emit(theme::OverlayEvent::CloseRequested {
                scope: "user-menu".into(),
                reason: theme::CloseReason::Outside,
            });
        });
    });
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("account-menu-bounds").is_none(),
        "OverlayEvent::CloseRequested(user-menu) must dismiss account-menu-bounds"
    );

    // Triggering EnvStatus from settings on Section::More mounts the root global status popover.
    vcx.simulate_click(trigger.center(), Modifiers::none());
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.open_settings_page(settings::Page::General, cx);
    });
    settle_frames(&mut vcx);
    let env_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&env_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("env status entry in settings")
            .bounds()
    });
    vcx.simulate_click(env_btn.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(
        app.read_with(&vcx, |app, cx| {
            app.studio.read(cx).has_global_status_popover()
        }),
        "clicking EnvStatus on Section::More must open the root global status popover"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn p1_3_collapsed_dock_studio_controls_work_with_focus_cleared(
    cx: &TestAppContext,
) {
    let root = test_root("p1-3-collapsed-nav");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        br#"{
            "active": "s-p1-3",
            "sessions": [
                {
                    "id": "s-p1-3",
                    "title": "Collapsed Dock Chat",
                    "titled": true,
                    "updated_at": 1700000001000,
                    "status": { "kind": "idle" },
                    "messages": [
                        {
                            "id": "m-1",
                            "role": "user",
                            "content": [
                                { "type": "text", "text": "Verify collapsed nav" }
                            ],
                            "source": { "kind": "user" }
                        }
                    ],
                    "todos": []
                }
            ]
        }"#,
    )
    .unwrap();

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.push_section(Section::More, cx);
        app.push_section(Section::Studio, cx);
        app.studio.update(cx, |panel, cx| {
            panel.open_session("s-p1-3", cx);
        });
    });
    settle_frames(&mut vcx);

    app.read_with(&vcx, |app, cx| {
        assert!(!app.tasks_drawer_open);
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
        assert_eq!(app.nav_back, vec![Section::Studio, Section::More]);
    });
    assert!(vcx.debug_bounds("dock-top-bar").is_none());
    assert!(vcx.debug_bounds("studio-top-bar").is_none());

    let rail = vcx
        .debug_bounds("task-drawer-rail")
        .expect("wide chat rail");
    assert_eq!(rail.size.width, px(264.));
    assert!(vcx.debug_bounds("task-drawer-popover").is_none());
    let trigger = vcx.debug_bounds("a2-tasks-trigger").unwrap().center();
    for expected in [false, true] {
        vcx.simulate_click(trigger, Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(vcx.debug_bounds("task-drawer-rail").is_some(), expected);
        assert!(vcx.debug_bounds("task-drawer-popover").is_none());
    }
    // Reverse before the spring settles, then verify one-frame reduced motion.
    for reduced in [false, true] {
        vcx.update(|_, cx| cx.set_reduce_motion(reduced));
        for visible in [false, true] {
            vcx.simulate_click(trigger, Modifiers::none());
            vcx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(vcx.debug_bounds("task-drawer-rail").is_some(), visible);
            if reduced {
                let body = vcx.debug_bounds("studio-main-body").unwrap();
                assert_eq!(
                    body.left(),
                    if visible { rail.right() } else { rail.left() }
                );
            }
        }
        settle_frames(&mut vcx);
        assert_eq!(
            vcx.debug_bounds("task-drawer-rail").unwrap().size.width,
            px(264.)
        );
    }
    vcx.update(|_, cx| cx.set_reduce_motion(false));
    for (width, visible) in
        [(1184., true), (1183., false), (1184., true), (1000., false)]
    {
        vcx.simulate_resize(gpui::size(px(width), px(700.)));
        settle_frames(&mut vcx);
        assert_eq!(
            vcx.debug_bounds("task-drawer-rail").is_some(),
            visible,
            "at {width}"
        );
        assert!(vcx.debug_bounds("task-drawer-popover").is_none());
    }

    // Explicitly clear window focus before clicking A2 tasks trigger.
    vcx.update(gpui::Window::blur);
    let tasks_bounds = vcx
        .debug_bounds("a2-tasks-trigger")
        .expect("visible a2-tasks-trigger button");
    vcx.simulate_click(tasks_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(
            app.tasks_drawer_open,
            "clicking a2-tasks-trigger without focus must open task drawer"
        );
    });
    assert!(vcx.debug_bounds("task-drawer-popover").is_some());

    vcx.simulate_resize(gpui::size(px(1010.), px(700.)));
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("task-drawer-popover").is_some());
    let avatar = vcx.debug_bounds("user-avatar-trigger").unwrap().center();
    vcx.simulate_click(avatar, Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("task-drawer-popover").is_none());
    app.read_with(&vcx, |app, _| assert!(!app.user_menu));
    vcx.simulate_resize(gpui::size(px(1000.), px(700.)));
    settle_frames(&mut vcx);
    vcx.simulate_click(tasks_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("task-drawer-popover").is_some());
    let right = vcx.debug_bounds("deliverables").unwrap().center();
    vcx.simulate_click(right, Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("task-drawer-popover").is_none());
    app.read_with(&vcx, |app, cx| {
        assert!(app.studio.read(cx).is_drawer_open(cx));
    });
    vcx.simulate_click(tasks_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("task-drawer-popover").is_some());
    vcx.simulate_resize(gpui::size(px(1280.), px(820.)));
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("task-drawer-rail").is_some());
    assert!(vcx.debug_bounds("task-drawer-popover").is_none());
    app.read_with(&vcx, |app, _| assert!(!app.tasks_drawer_open));

    // Clear focus again and click A2 search trigger -> opens QuickSearch.
    app.update(&mut vcx, super::super::FlowyApp::close_tasks_drawer);
    settle_frames(&mut vcx);
    vcx.update(gpui::Window::blur);
    let search_bounds = vcx
        .debug_bounds("a2-search-trigger")
        .expect("visible a2-search-trigger button");
    vcx.simulate_click(search_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.active_dialog,
            crate::app::state::ActiveDialog::QuickSearch,
            "clicking a2-search-trigger without focus must open QuickSearch"
        );
    });
    app.update(&mut vcx, |app, cx| {
        app.active_dialog = crate::app::state::ActiveDialog::None;
        cx.notify();
    });
    settle_frames(&mut vcx);

    // Back / forward history roundtrip remains intact under A2.
    app.update(&mut vcx, super::super::FlowyApp::navigate_back);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.section, Section::More);
        assert_eq!(app.nav_back, vec![Section::Studio]);
    });
    app.update(&mut vcx, super::super::FlowyApp::navigate_forward);
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.studio.read(cx).surface, StudioSurface::Chat);
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn login_screen_omits_dock_and_studio_top_bars(cx: &TestAppContext) {
    let root = test_root("login-no-topbars");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    settle_frames(&mut vcx);

    let nav_labels = app.read_with(&vcx, |app, _| {
        assert_eq!(app.screen, Screen::Login);
        [
            app.t("titlebar.toggle_dock"),
            app.t("titlebar.search"),
            app.t("titlebar.back"),
            app.t("titlebar.forward"),
            app.t("dock.tasks"),
            app.t("dock.chat"),
            app.t("dock.memory"),
            app.t("dock.library"),
        ]
    });
    for selector in [
        "dock-top-bar",
        "studio-top-bar",
        "more-top-bar",
        "a2-shell-top-bar",
        "a2-tasks-trigger",
        "a2-search-trigger",
        "user-avatar-trigger",
    ] {
        assert!(
            vcx.debug_bounds(selector).is_none(),
            "Screen::Login must not render {selector}"
        );
    }
    for label in &nav_labels {
        let has_visible = vcx.update(|window, _| {
            window
                .find_all_by_label(label)
                .iter()
                .any(gpui_kit::test::ElementSnapshot::visible)
        });
        assert!(
            !has_visible,
            "Screen::Login must not render shell toolbar control {label:?}"
        );
    }
    #[cfg(target_os = "windows")]
    {
        let caption = vcx.debug_bounds("window-caption-bar").expect(
            "Screen::Login on Windows must render 36px window-caption-bar",
        );
        assert_eq!(caption.size.height, px(theme::WINDOW_CAPTION_HEIGHT));
    }

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dock_top_bar_nav_is_symmetrical_at_248px_and_sits_below_caption_bar(
    cx: &TestAppContext,
) {
    let root = test_root("dock-nav-symmetry");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (tasks_label, search_label) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        (app.t("dock.tasks"), app.t("titlebar.search"))
    });
    settle_frames(&mut vcx);

    let custom_caption_bar =
        app.read_with(&vcx, |app, _| app.custom_caption_bar);
    assert!(
        vcx.debug_bounds("dock-top-bar").is_none(),
        "dock-top-bar must be omitted under A2 unified shell top bar"
    );
    let shell_bar = vcx
        .debug_bounds("a2-shell-top-bar")
        .expect("a2-shell-top-bar must render on Screen::Main");
    let tasks = vcx
        .debug_bounds("a2-tasks-trigger")
        .expect("a2-tasks-trigger must render");
    let search = vcx
        .debug_bounds("a2-search-trigger")
        .expect("a2-search-trigger must render");
    let avatar = vcx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger must render");
    assert!(
        tasks.right() <= search.left() && search.right() < avatar.left(),
        "A2 top-bar controls must stay ordered left-to-right: tasks={tasks:?}, search={search:?}, avatar={avatar:?}"
    );
    assert!(
        shell_bar.right() - avatar.right() <= px(24.0),
        "user-avatar-trigger {avatar:?} must sit near right edge of a2-shell-top-bar {shell_bar:?}"
    );
    if custom_caption_bar {
        for removed_menu in [
            "caption-menu-file",
            "caption-menu-edit",
            "caption-menu-view",
        ] {
            assert!(
                vcx.debug_bounds(removed_menu).is_none(),
                "{removed_menu} must be removed from custom caption bar"
            );
        }
        let caption = vcx
            .debug_bounds("window-caption-bar")
            .expect("window-caption-bar must render on Screen::Main");
        assert_eq!(caption.size.height, px(theme::WINDOW_CAPTION_HEIGHT));
        assert!(
            caption.bottom() <= shell_bar.top() + px(0.5),
            "a2-shell-top-bar {shell_bar:?} must sit below caption bar {caption:?}"
        );
    } else {
        #[cfg(target_os = "macos")]
        assert!(
            tasks.left() - shell_bar.left() >= px(75.5),
            "a2-tasks-trigger {tasks:?} must clear macOS 76px inset on {shell_bar:?}"
        );
    }

    // Clicking a2-search-trigger opens Quick Search.
    vcx.simulate_click(search.center(), Modifiers::none());
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(
            app.active_dialog,
            crate::app::state::ActiveDialog::QuickSearch,
            "clicking a2-search-trigger must open QuickSearch"
        );
    });
    app.update(&mut vcx, |app, cx| {
        app.active_dialog = crate::app::state::ActiveDialog::None;
        cx.notify();
    });
    settle_frames(&mut vcx);

    // Switching across Studio, Automation, and More must keep exactly one tasks & search button.
    for (name, section) in [
        ("Studio", Section::Studio),
        ("Automation", Section::Automation),
        ("More", Section::More),
    ] {
        app.update(&mut vcx, |app, cx| {
            app.push_section(section, cx);
        });
        settle_frames(&mut vcx);
        let (tasks_count, search_count) = vcx.update(|window, _| {
            let count = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .filter(|n| {
                        n.visible() && n.role() == Some(gpui::Role::Button)
                    })
                    .count()
            };
            (count(&tasks_label), count(&search_label))
        });
        assert_eq!(
            tasks_count, 1,
            "{name} must keep exactly one visible tasks trigger"
        );
        assert_eq!(
            search_count, 1,
            "{name} must keep exactly one visible search trigger"
        );
    }

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn all_main_sections_converge_onto_44px_top_bar_and_reach_credit_pill(
    cx: &TestAppContext,
) {
    let root = test_root("all-sections-top-bar");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        br#"{
            "active": "s-topbar-all",
            "sessions": [
                {
                    "id": "s-topbar-all",
                    "title": "TopBar Convergence Session",
                    "titled": true,
                    "updated_at": 1700000001000,
                    "status": { "kind": "idle" },
                    "messages": [
                        {
                            "id": "m-1",
                            "role": "user",
                            "content": [
                                { "type": "text", "text": "Check 44px top bar" }
                            ],
                            "source": { "kind": "user" }
                        }
                    ],
                    "todos": []
                }
            ]
        }"#,
    )
    .unwrap();

    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (mine_label, create_label, explore_label, import_label) =
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            (
                app.t("skills.mine"),
                app.t("skills.create"),
                app.t("skills.library_explore"),
                app.t("skills.import"),
            )
        });

    let sections: [(&str, Section, Option<StudioSurface>, &'static str); 10] = [
        (
            "Home",
            Section::Studio,
            Some(StudioSurface::Home),
            "studio-top-bar",
        ),
        (
            "Chat",
            Section::Studio,
            Some(StudioSurface::Chat),
            "studio-top-bar",
        ),
        (
            "Board",
            Section::Board,
            Some(StudioSurface::Board),
            "studio-top-bar",
        ),
        (
            "Automation",
            Section::Automation,
            None,
            "automation-top-bar",
        ),
        (
            "AI Hardware",
            Section::AiHardware,
            None,
            "ai-hardware-top-bar",
        ),
        ("Library", Section::Library, None, "library-top-bar"),
        ("Creation", Section::Creation, None, "creation-top-bar"),
        ("Skills", Section::Skills, None, "skills-top-bar"),
        ("MySkills", Section::MySkills, None, "my-skills-top-bar"),
        ("More", Section::More, None, "more-top-bar"),
    ];

    for (width, height) in [(1280., 820.), (900., 640.)] {
        vcx.simulate_resize(gpui::size(px(width), px(height)));
        settle_frames(&mut vcx);

        for (name, section, studio_surface, bar_selector) in sections {
            app.update(&mut vcx, |app, cx| {
                app.push_section(section, cx);
                if let Some(surface) = studio_surface {
                    app.studio.update(cx, |panel, cx| {
                        if surface == StudioSurface::Chat {
                            panel.open_session("s-topbar-all", cx);
                        } else {
                            panel.set_surface(surface, cx);
                        }
                    });
                }
            });
            settle_frames(&mut vcx);

            let custom_caption_bar =
                app.read_with(&vcx, |app, _| app.custom_caption_bar);
            let shell_bar =
                vcx.debug_bounds("a2-shell-top-bar").unwrap_or_else(|| {
                    panic!("{width}x{height} {name}: missing a2-shell-top-bar")
                });
            assert!(
                vcx.debug_bounds("dock-top-bar").is_none(),
                "{width}x{height} {name}: dock-top-bar must be omitted under A2"
            );
            if custom_caption_bar {
                let caption = vcx
                    .debug_bounds("window-caption-bar")
                    .unwrap_or_else(|| {
                        panic!("{width}x{height} {name}: missing window-caption-bar")
                    });
                assert_eq!(
                    caption.size.height,
                    px(theme::WINDOW_CAPTION_HEIGHT)
                );
                assert!(
                    caption.bottom() <= shell_bar.top() + px(0.5),
                    "{width}x{height} {name}: caption bar {caption:?} must sit above a2-shell-top-bar {shell_bar:?}"
                );
            }
            let avatar =
                vcx.debug_bounds("user-avatar-trigger").unwrap_or_else(|| {
                    panic!(
                        "{width}x{height} {name}: missing user-avatar-trigger"
                    )
                });
            assert!(
                avatar.top() >= shell_bar.top() - px(0.5)
                    && avatar.bottom() <= shell_bar.bottom() + px(0.5)
                    && avatar.right() <= shell_bar.right() + px(0.5),
                "{width}x{height} {name}: user-avatar-trigger {avatar:?} outside {shell_bar:?}"
            );
            if section == Section::Studio {
                assert!(
                    vcx.debug_bounds(bar_selector).is_none(),
                    "{width}x{height} {name}: chat must not restore the second title bar"
                );
                continue;
            }
            let section_bar =
                vcx.debug_bounds(bar_selector).unwrap_or_else(|| {
                    panic!("{width}x{height} {name}: missing {bar_selector}")
                });
            assert!(
                (f32::from(section_bar.size.height) - theme::TOP_BAR_HEIGHT)
                    .abs()
                    < 1.0,
                "{width}x{height} {name}: {bar_selector} not 44px: {section_bar:?}"
            );
            assert!(
                shell_bar.bottom() <= section_bar.top() + px(0.5),
                "{width}x{height} {name}: a2-shell-top-bar {shell_bar:?} must sit above {bar_selector} {section_bar:?}"
            );

            if section == Section::Library {
                for id in
                    ["library-sort", "library-view-grid", "library-view-list"]
                {
                    let bounds = vcx.debug_bounds(id).unwrap_or_else(|| {
                        panic!("{width}x{height} Library: missing {id}")
                    });
                    assert!(
                        bounds.top() >= section_bar.top() - px(0.5)
                            && bounds.bottom()
                                <= section_bar.bottom() + px(0.5)
                            && bounds.right() <= section_bar.right() + px(0.5),
                        "{width}x{height} Library: {id} {bounds:?} clipped outside 44px {section_bar:?}"
                    );
                }
                let search = vcx
                    .debug_bounds("library-search")
                    .expect("library-search bounds");
                assert!(
                    search.top() >= section_bar.bottom(),
                    "{width}x{height} Library: library-search {search:?} must sit below {section_bar:?}"
                );
            }

            if section == Section::Skills {
                for label in [&mine_label, &create_label] {
                    let btn = vcx.update(|window, _| {
                        window
                            .find_all_by_label(label)
                            .into_iter()
                            .find(|n| {
                                n.visible()
                                    && n.role()
                                        == Some(gpui::Role::Button)
                            })
                            .unwrap_or_else(|| {
                                panic!("{width}x{height} Skills: missing button {label}")
                            })
                            .bounds()
                    });
                    assert!(
                        btn.top() >= section_bar.top() - px(0.5)
                            && btn.bottom() <= section_bar.bottom() + px(0.5)
                            && btn.right() <= section_bar.right() + px(0.5),
                        "{width}x{height} Skills: {label} {btn:?} clipped outside 44px {section_bar:?}"
                    );
                }
                let search = vcx
                    .debug_bounds("skills-search")
                    .expect("skills-search bounds");
                assert!(
                    search.top() >= section_bar.bottom(),
                    "{width}x{height} Skills: skills-search {search:?} must sit below {section_bar:?}"
                );
            }

            if section == Section::MySkills {
                let explore_btn = vcx.update(|window, _| {
                    window
                        .find_all_by_label(&explore_label)
                        .into_iter()
                        .find(|n| {
                            n.visible() && n.role() == Some(gpui::Role::Button)
                        })
                        .expect("my-skills-explore visible")
                        .bounds()
                });
                assert!(
                    explore_btn.top() >= section_bar.top() - px(0.5)
                        && explore_btn.bottom()
                            <= section_bar.bottom() + px(0.5)
                        && explore_btn.right() <= section_bar.right() + px(0.5),
                    "{width}x{height} MySkills: explore {explore_btn:?} clipped outside 44px {section_bar:?}"
                );
                let search = vcx
                    .debug_bounds("my-skills-search")
                    .expect("my-skills-search bounds");
                assert!(
                    search.top() >= section_bar.bottom(),
                    "{width}x{height} MySkills: my-skills-search {search:?} must sit below {section_bar:?}"
                );
            }
        }
    }

    // Verify user-avatar-trigger mounts `account-menu-bounds` on both `Library`
    // and `Skills`, and hosted Library/Skills top-bar popovers still open.
    for section in [Section::Library, Section::Skills] {
        app.update(&mut vcx, |app, cx| {
            app.push_section(section, cx);
        });
        settle_frames(&mut vcx);

        let trigger = vcx
            .debug_bounds("user-avatar-trigger")
            .expect("user-avatar-trigger measured");
        vcx.simulate_click(trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("account-menu-bounds").is_some(),
            "{section:?}: clicking user-avatar-trigger must mount account-menu-bounds"
        );
        vcx.simulate_click(point(px(40.), px(260.)), Modifiers::none());
        settle_frames(&mut vcx);
        assert!(
            vcx.debug_bounds("account-menu-bounds").is_none(),
            "{section:?}: clicking outside must dismiss account-menu-bounds"
        );
    }

    // Hosted Library sort menu opens from `library-top-bar` and closes cleanly.
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Library, cx);
    });
    settle_frames(&mut vcx);
    let sort_bounds = vcx
        .debug_bounds("library-sort")
        .expect("library-sort in library-top-bar");
    vcx.simulate_click(sort_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("library-sort-newest").is_some(),
        "clicking library-sort in host top bar must open sort popover"
    );
    app.update(&mut vcx, |app, cx| {
        app.library
            .update(cx, flowy_library::LibraryPanel::close_popup);
    });
    settle_frames(&mut vcx);

    // Skills create menu opens from `skills-top-bar`.
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Skills, cx);
    });
    settle_frames(&mut vcx);
    let create_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&create_label)
            .into_iter()
            .find(|n| n.visible() && n.role() == Some(gpui::Role::Button))
            .expect("skills-create visible")
            .bounds()
    });
    vcx.simulate_click(create_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    // Import is always available. New Skill requires an installed skill-creator.
    let has_create_menu_item = vcx.update(|window, _| {
        window
            .find_all_by_label(&import_label)
            .iter()
            .any(gpui_kit::test::ElementSnapshot::visible)
    });
    assert!(
        has_create_menu_item,
        "clicking skills-create in skills-top-bar must open create menu"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn popover_mutual_exclusion_library_skills_credits_and_section_switch(
    cx: &TestAppContext,
) {
    let root = test_root("popover-mutual-exclusion");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (create_label, env_label) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.push_section(Section::Library, cx);
        (app.t("skills.create"), app.t("env.popover_title"))
    });
    settle_frames(&mut vcx);

    // 1. On Library, open library-sort-menu and hover a2-tasks-trigger / user-avatar-trigger:
    //    hover MUST NOT open either floating popover while library-sort-menu is open.
    let sort_bounds = vcx
        .debug_bounds("library-sort")
        .expect("library-sort in library-top-bar");
    vcx.simulate_click(sort_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("library-sort-newest").is_some());

    let tasks_trigger = vcx
        .debug_bounds("a2-tasks-trigger")
        .expect("a2-tasks-trigger on Library");
    vcx.simulate_mouse_move(tasks_trigger.center(), None, Modifiers::none());
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert!(
            !app.tasks_drawer_open,
            "hovering a2-tasks-trigger must not open task drawer"
        );
        assert!(
            !app.studio.read(cx).has_global_status_popover(),
            "hovering a2-tasks-trigger while library-sort-menu is open must not arm status popover"
        );
    });

    vcx.simulate_mouse_move(point(px(40.), px(260.)), None, Modifiers::none());
    settle_frames(&mut vcx);

    // 2. Switching section clears library-sort-menu cleanly.
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Skills, cx);
    });
    settle_frames(&mut vcx);
    assert!(
        app.read_with(&vcx, |app, cx| {
            app.library.read(cx).popup_scope().is_none()
        }),
        "apply_section must clear stale Library popup"
    );

    // 3. On Skills, open user-menu and dismiss it via outside click; then open
    //    the left-anchored task drawer and click right-side skills-create ->
    //    task drawer closes, 2nd click opens skills-create-menu, and hovering
    //    avatar/tasks must not arm zombie popovers.
    let avatar_trigger = vcx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger on Skills");
    vcx.simulate_click(avatar_trigger.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("account-menu-bounds").is_some());
    vcx.simulate_click(point(px(40.), px(260.)), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("account-menu-bounds").is_none(),
        "outside click on Skills must dismiss account-menu"
    );

    let skills_tasks_trigger = vcx
        .debug_bounds("a2-tasks-trigger")
        .expect("a2-tasks-trigger on Skills");
    vcx.simulate_click(skills_tasks_trigger.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(vcx.debug_bounds("task-drawer-popover").is_some());

    let create_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&create_label)
            .into_iter()
            .find(|n| n.visible() && n.role() == Some(gpui::Role::Button))
            .expect("skills-create visible")
            .bounds()
    });
    vcx.simulate_click(create_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("task-drawer-popover").is_none(),
        "clicking skills-create while task-drawer-popover is open must dismiss task drawer"
    );
    vcx.simulate_click(create_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(app.read_with(&vcx, |app, cx| app.skills.read(cx).create_menu()));

    vcx.simulate_mouse_move(avatar_trigger.center(), None, Modifiers::none());
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert!(!app.user_menu);
        assert!(!app.studio.read(cx).has_global_status_popover());
    });
    vcx.simulate_mouse_move(point(px(40.), px(260.)), None, Modifiers::none());
    settle_frames(&mut vcx);

    // 4. Closing skills-create-menu via section switch clears skills.create_menu and stale popovers.
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::More, cx);
    });
    settle_frames(&mut vcx);
    assert!(
        !app.read_with(&vcx, |app, cx| app.skills.read(cx).create_menu()),
        "apply_section must clear skills.create_menu"
    );
    assert!(vcx.debug_bounds("account-menu-bounds").is_none());

    // 5. Open EnvStatus from settings on More, then switch to Board -> must clear studio popover.
    let more_avatar = vcx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger on More");
    vcx.simulate_click(more_avatar.center(), Modifiers::none());
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.open_settings_page(settings::Page::General, cx);
    });
    settle_frames(&mut vcx);
    let env_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&env_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("env status entry in settings")
            .bounds()
    });
    vcx.simulate_click(env_btn.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert!(app.read_with(&vcx, |app, cx| {
        app.studio.read(cx).has_global_status_popover()
    }));
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Board, cx);
        assert!(
            !app.studio.read(cx).has_global_status_popover(),
            "apply_section(Board) must clear stale global status popover immediately"
        );
    });
    settle_frames(&mut vcx);
    assert!(app.read_with(&vcx, |app, cx| {
        !app.studio.read(cx).has_global_status_popover()
    }));

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn top_bar_controls_respect_32px_ceiling_at_comfortable_16px_font(
    cx: &TestAppContext,
) {
    let root = test_root("topbar-32px-ceiling");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (mine_label, create_label, explore_label) = vcx.update(|window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            app.prefs.density = crate::prefs::Density::Comfortable;
            app.prefs.font_size = 16;
            app.apply_appearance(window, cx);
            app.push_section(Section::Skills, cx);
            (
                app.t("skills.mine"),
                app.t("skills.create"),
                app.t("skills.library_explore"),
            )
        })
    });
    settle_frames(&mut vcx);

    let find_button_height =
        |vcx: &mut gpui::VisualTestContext, label: &str| -> f32 {
            vcx.update(|window, _| {
                f32::from(
                    window
                        .find_all_by_label(label)
                        .into_iter()
                        .find(|n| {
                            n.visible() && n.role() == Some(gpui::Role::Button)
                        })
                        .unwrap_or_else(|| panic!("missing button {label:?}"))
                        .bounds()
                        .size
                        .height,
                )
            })
        };

    let mine_h = find_button_height(&mut vcx, &mine_label);
    let create_h = find_button_height(&mut vcx, &create_label);
    assert!(
        mine_h <= 32.5,
        "skills-mine must stay <= 32px at Comfortable/16px, got {mine_h}"
    );
    assert!(
        create_h <= 32.5,
        "skills-create must stay <= 32px at Comfortable/16px, got {create_h}"
    );

    // MySkills explore button must also respect <= 32px ceiling.
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::MySkills, cx);
    });
    settle_frames(&mut vcx);
    let explore_h = find_button_height(&mut vcx, &explore_label);
    assert!(
        explore_h <= 32.5,
        "my-skills-explore must stay <= 32px at Comfortable/16px, got {explore_h}"
    );

    // Library sort button & icon_segment_group must stay aligned and <= 32px.
    app.update(&mut vcx, |app, cx| {
        app.push_section(Section::Library, cx);
    });
    settle_frames(&mut vcx);
    let sort_h = f32::from(
        vcx.debug_bounds("library-sort")
            .expect("library-sort bounds")
            .size
            .height,
    );
    let grid_h = f32::from(
        vcx.debug_bounds("library-view-grid")
            .expect("library-view-grid bounds")
            .size
            .height,
    );
    assert!(
        sort_h <= 32.5 && grid_h <= 32.5,
        "library top-bar controls must stay <= 32px: sort={sort_h}, grid={grid_h}"
    );
    assert!(
        (sort_h - grid_h).abs() <= 6.0,
        "library sort and segment height should stay aligned: sort={sort_h}, grid={grid_h}"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn automation_welcome_and_manager_scroll_render_without_collapsing(
    cx: &TestAppContext,
) {
    let root = test_root("automation-scroll-bounds");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.push_section(Section::Automation, cx);
        app.automation_view.update(cx, |view, cx| {
            view.set_page(None, std::collections::HashMap::new(), cx);
        });
    });
    settle_frames(&mut vcx);
    let welcome_bounds = vcx
        .debug_bounds("automation-welcome")
        .expect("automation-welcome bounds");
    assert!(
        welcome_bounds.size.height >= px(200.)
            && welcome_bounds.size.width >= px(300.),
        "automation-welcome collapsed: {:?}",
        welcome_bounds.size
    );

    app.update(&mut vcx, |app, cx| {
        app.automation_view.update(cx, |view, cx| {
            view.set_page(
                Some(flowy_studio::AutomationPage::default()),
                std::collections::HashMap::new(),
                cx,
            );
        });
        cx.notify();
    });
    settle_frames(&mut vcx);
    let manager_bounds = vcx
        .debug_bounds("automation-manager-scroll")
        .expect("automation-manager-scroll bounds");
    assert!(
        manager_bounds.size.height >= px(200.)
            && manager_bounds.size.width >= px(300.),
        "automation-manager-scroll collapsed: {:?}",
        manager_bounds.size
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn narrow_shell_picks_a_page_without_a_second_row(cx: &TestAppContext) {
    let root = test_root("narrow-shell-pages");
    let (app, mut vcx) = open_sized_app(cx, &root, 640., 720.);
    let (pages, library) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        cx.notify();
        (app.t("dock.pages"), app.t("dock.library"))
    });
    settle_frames(&mut vcx);
    let bar = vcx.debug_bounds("a2-shell-top-bar").expect("shell");
    assert!(bar.size.height <= px(theme::TOP_BAR_HEIGHT + 1.));
    let visible = |vcx: &mut gpui::VisualTestContext, label: &str| {
        vcx.update(|window, _| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("page navigation")
                .bounds()
        })
    };
    let picker = visible(&mut vcx, &pages);
    assert!(
        picker.left() >= vcx.debug_bounds("a2-search-trigger").unwrap().right()
    );
    assert!(picker.right() <= vcx.debug_bounds("deliverables").unwrap().left());
    vcx.simulate_click(picker.center(), Modifiers::none());
    settle_frames(&mut vcx);
    let item = visible(&mut vcx, &library);
    vcx.simulate_click(item.center(), Modifiers::none());
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.section, Section::Library);
        assert!(!app.pages_open);
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
