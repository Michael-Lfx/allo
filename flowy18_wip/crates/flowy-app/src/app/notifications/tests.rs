mod os_toast_tests;
mod run_fixture;

use super::popover_view::{
    NOTIFICATION_POPOVER_HEIGHT, NOTIFICATION_POPOVER_WIDTH,
};
use crate::app::{
    Screen,
    settings::Page,
    test_support::{open_sized_app, settle_frames, test_root},
};
use crate::notifications::{
    NotificationAction, NotificationItem, NotificationKind, NotificationTab,
};
use gpui::{TestAppContext, px};

#[gpui::test]
fn notification_popover_stays_fixed_372x440_across_tabs_and_narrow_max_dock(
    cx: &TestAppContext,
) {
    let root = test_root("notif-popover-bounds");
    crate::session::SessionStore::new(root.clone())
        .save(&test_session(1))
        .unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_notification_boot(&app, &mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.ota.update(cx, |ota, _| ota.set_checked(true));
        app.notifications.inbox_mut().ingest(
            NotificationItem {
                event_key: NotificationItem::session_result_key("s1", "m1"),
                kind: NotificationKind::SessionCompleted,
                title: "Q4 PPT".into(),
                summary: "Delivered 2 files".into(),
                created_at_ms: 9_000_000_000_000,
                read: false,
                root_session_id: Some("s1".into()),
                action: NotificationAction::Session {
                    root_session_id: "s1".into(),
                },
            },
            false,
        );
        app.notifications.set_popover_open(true);
        cx.notify();
    });
    settle_frames(&mut vcx);

    let all_bounds = vcx
        .debug_bounds("notification-popover-bounds")
        .expect("notification popover must render on All tab");
    let all_header = vcx
        .debug_bounds("notification-popover-header")
        .expect("header bounds on All tab");
    let avatar = vcx
        .debug_bounds("user-avatar-trigger")
        .expect("user-avatar-trigger must render");
    assert_eq!(all_bounds.size.width, px(NOTIFICATION_POPOVER_WIDTH));
    assert_eq!(all_bounds.size.height, px(NOTIFICATION_POPOVER_HEIGHT));
    assert!(
        all_bounds.left() >= px(0.) && all_bounds.right() <= px(900.),
        "372px popover anchored to right avatar must stay inside 900px viewport: {all_bounds:?}"
    );
    assert!(
        all_bounds.top() >= avatar.bottom() - px(1.)
            && all_bounds.bottom() <= px(640.),
        "440px popover must sit below user-avatar-trigger and inside 640px viewport: {all_bounds:?} vs {avatar:?}"
    );

    // Switch to empty SystemNotices tab: outer dimensions & header Y must not shift.
    app.update(&mut vcx, |app, cx| {
        app.select_notification_tab(NotificationTab::SystemNotices, cx);
    });
    settle_frames(&mut vcx);

    let empty_bounds = vcx
        .debug_bounds("notification-popover-bounds")
        .expect("notification popover must render on empty SystemNotices tab");
    let empty_header = vcx
        .debug_bounds("notification-popover-header")
        .expect("header bounds on SystemNotices tab");
    assert_eq!(empty_bounds.size, all_bounds.size);
    assert_eq!(empty_header.origin, all_header.origin);
    assert_eq!(empty_header.size, all_header.size);

    // Opening the floating A2 task drawer immediately closes the popover.
    app.update(&mut vcx, |app, cx| {
        app.toggle_tasks_drawer(cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(!app.notifications.popover_open());
        assert!(!app.user_menu);
        assert!(app.tasks_drawer_open);
    });

    // At 900px overlay width, opening notifications closes the right-hand drawer (R-11).
    app.update(&mut vcx, |app, cx| {
        app.close_tasks_drawer(cx);
        app.studio
            .update(cx, flowy_studio::StudioPanel::open_workbench_drawer);
    });
    settle_frames(&mut vcx);
    let was_overlay =
        app.read_with(&vcx, |app, cx| app.studio.read(cx).is_drawer_overlay());
    app.update(&mut vcx, |app, cx| {
        app.toggle_notification_popover(cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert!(app.notifications.popover_open());
        if was_overlay {
            assert!(
                !app.studio.read(cx).is_drawer_open(cx),
                "opening notification popover in narrow overlay mode must close the right-hand drawer"
            );
        }
    });

    // Navigate via section switch: popover must close.
    app.update(&mut vcx, |app, cx| {
        app.select_navigation("library", crate::app::Section::Library, cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(!app.notifications.popover_open());
    });

    // Reopen popover, then open Settings modal: popover must close cleanly.
    app.update(&mut vcx, |app, cx| {
        app.notifications.set_popover_open(true);
        app.open_settings_page(Page::About, cx);
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, _| {
        assert!(!app.notifications.popover_open());
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn historical_notifications_and_search_never_replace_the_active_root(
    cx: &TestAppContext,
) {
    let root = test_root("historical-notification");
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_frames(&mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        let agent = app.studio.read(cx).agent.clone();
        let old = agent.create_router_session().unwrap();
        let current = agent.create_router_session().unwrap();
        app.studio
            .update(cx, |panel, cx| panel.open_session(&current, cx));
        let key = NotificationItem::session_result_key(&old, "msg");
        app.notifications.inbox_mut().ingest(
            NotificationItem {
                event_key: key.clone(),
                kind: NotificationKind::SessionCompleted,
                title: "Previous".into(),
                summary: "Done".into(),
                created_at_ms: 9_000_000_000_000,
                read: false,
                root_session_id: Some(old.clone()),
                action: NotificationAction::Session {
                    root_session_id: old.clone(),
                },
            },
            false,
        );
        app.activate_notification_by_key(&key, cx);
        assert_eq!(app.notice, Some("notice.history_outside_chat"));
        assert_eq!(app.notifications.session_unread_summary(&old).total, 1);
        assert_eq!(
            agent.active_session_id().as_deref(),
            Some(current.as_str())
        );
        app.notice = None;
        app.activate_quick_search_target(
            crate::app::shell::quick_search::SearchTarget::Session(old.clone()),
            cx,
        );
        assert_eq!(app.notice, Some("notice.history_outside_chat"));
        assert_eq!(
            agent.active_session_id().as_deref(),
            Some(current.as_str())
        );
        let run = flowy_automation::RunId::generate().to_string();
        let run_key = NotificationItem::automation_run_key(&run);
        assert!(app.notifications.inbox_mut().ingest(
            NotificationItem {
                event_key: run_key.clone(),
                kind: NotificationKind::AutomationFinished,
                title: "Scheduled".into(),
                summary: "Finished".into(),
                created_at_ms: 9_000_000_000_001,
                read: false,
                root_session_id: Some(old.clone()),
                action: NotificationAction::AutomationRun {
                    run_id: run,
                    conversation_id: Some(old.clone())
                },
            },
            false
        ));
        let before = app.section;
        app.activate_notification_by_key(&run_key, cx);
        assert_eq!(app.section, before);
        assert_eq!(
            agent.active_session_id().as_deref(),
            Some(current.as_str())
        );
        assert_eq!(app.notifications.session_unread_summary(&old).total, 2);
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[derive(Clone, Copy, Debug)]
enum RunTarget {
    Same,
    AcrossProjects,
    Historical,
    Missing,
    WrongAccount,
    OfflineStore,
    LostDirectory,
    LegacyScope,
    StaleView,
    LostSummary,
    Archived,
}

fn test_session(user_id: i64) -> flowy_auth::Session {
    flowy_auth::Session {
        access_token: "test-token".into(),
        email: format!("test-{user_id}@example.com"),
        display_name: "test".into(),
        user_id: Some(user_id),
    }
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Seed(&'a std::path::Path),
    Studio,
    List,
    Library,
    RuntimeRestart,
}

#[derive(Clone, Copy)]
enum FirstClick {
    Earlier,
    Later,
}

// Boot can restore the active Router asynchronously. Let the studio consume
// Initialized before selecting the test conversation or checking restored state.
fn settle_notification_boot(
    app: &gpui::Entity<crate::app::FlowyApp>,
    vcx: &mut gpui::VisualTestContext,
) {
    use std::time::{Duration, Instant};
    // A synthetic local session cannot authenticate to the cloud. Cancel the
    // unrelated startup requests before processing their asynchronous replies.
    app.update(vcx, |app, cx| {
        app.cloud_sync.update(
            cx,
            crate::app::runtime::cloud_sync::CloudSyncRuntime::reset,
        );
    });
    let agent = app.read_with(vcx, |app, cx| app.studio.read(cx).agent.clone());
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(10));
    while agent.is_initializing() {
        assert!(Instant::now() < deadline, "agent boot timed out");
        std::thread::sleep(Duration::from_millis(2));
        settle_frames(vcx);
    }
    vcx.executor().advance_clock(Duration::from_millis(33));
    settle_frames(vcx);
}

fn check_run_target(
    cx: &TestAppContext,
    target: RunTarget,
    entry: Entry<'_>,
    first: FirstClick,
) {
    use crate::app::Section;
    use flowy_studio::AutomationView;

    let root = if let Entry::Seed(path) = entry {
        path.to_path_buf()
    } else {
        test_root("run-target")
    };
    let a = root.join("A");
    let b = root.join("B");
    for (dir, text) in [
        (&a, "离线重试仍然失败（A-472）"),
        (&b, "已全部通过（B-819）"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("测试记录.md"), text).unwrap();
    }
    crate::session::SessionStore::new(root.clone())
        .save(&test_session(1))
        .unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_notification_boot(&app, &mut vcx);
    let run_fixture::Seed {
        current,
        ids,
        control,
        workspace,
        scope_key,
    } = app.update(&mut vcx, |app, cx| {
        assert_eq!(app.screen, Screen::Main);
        assert_eq!(app.section, Section::Studio);
        app.open_work_inspector(cx);
        run_fixture::seed(app, cx, &root, target)
    });
    settle_frames(&mut vcx);
    let keys =
        ids.map(|id| NotificationItem::automation_run_key(&id.to_string()));
    let reads = |app: &crate::app::FlowyApp| {
        if let Some(control) = control {
            let key =
                NotificationItem::automation_run_key(&control.to_string());
            assert!(app.notifications.items(NotificationTab::All).iter().any(
                |item| item.event_key == key
                    && item.root_session_id.as_deref()
                        == Some(current.as_str())
                    && !item.read
            ));
        }
        keys.each_ref().map(|key| {
            let items = app.notifications.items(NotificationTab::All);
            let mut matched =
                items.into_iter().filter(|item| item.event_key == *key);
            let item =
                matched.next().expect("persisted run must reach the inbox");
            assert!(matched.next().is_none(), "duplicate run notification");
            assert!(!item.summary.contains("A-472"));
            item.read
        })
    };
    let assert_context = |app: &crate::app::FlowyApp, cx: &gpui::App| {
        let panel = app.studio.read(cx);
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(current.as_str())
        );
        if matches!(target, RunTarget::AcrossProjects) {
            assert_eq!(panel.draft_workspace.as_ref(), Some(&workspace));
            assert_eq!(
                flowy_core::fs::canonicalize(&workspace).unwrap(),
                flowy_core::fs::canonicalize(&b).unwrap()
            );
            assert_eq!(panel.agent.active_context_scope_key(), scope_key);
            let draft = panel.compiled_draft_submission(cx);
            assert_eq!(draft.text, "B draft");
            assert_eq!(draft.attachments.len(), 1);
            assert_eq!(draft.attachments[0].path, b.join("测试记录.md"));
        }
    };
    if matches!(target, RunTarget::StaleView) {
        app.update(&mut vcx, |app, cx| {
            app.activate_notification_by_key(&keys[0], cx);
            assert_eq!(
                app.automation_view.read(cx).test_page().unwrap().view,
                AutomationView::Run(ids[0])
            );
            app.select_navigation("chat", Section::Studio, cx);
            std::fs::rename(&a, root.join("moved")).unwrap();
            app.select_navigation("automation", Section::Automation, cx);
            app.refresh_automation(cx);
            assert_eq!(app.section, Section::Automation);
            assert_eq!(reads(app), [true, false]);
            assert!(!app.automation_view.read(cx).test_page().is_some_and(
                |page| page.runs.iter().any(|run| run.id == ids[0])
            ));
        });
        drop(app);
        let _ = std::fs::remove_dir_all(root);
        return;
    }
    if matches!(entry, Entry::Seed(_)) {
        app.read_with(&vcx, |app, _| assert_eq!(reads(app), [false, false]));
        crate::session::SessionStore::new(root.clone())
            .save(&test_session(1))
            .unwrap();
        let runs = [ids[0], ids[1], control.unwrap()];
        std::fs::write(
            root.join("expected-runs.json"),
            serde_json::to_vec(&runs).unwrap(),
        )
        .unwrap();
        return;
    }
    let index = match first {
        FirstClick::Earlier => 0,
        FirstClick::Later => 1,
    };
    let success = matches!(
        target,
        RunTarget::Same | RunTarget::AcrossProjects | RunTarget::Historical
    );
    let before = app.update(&mut vcx, |app, cx| {
        assert_eq!(reads(app), [false, false]);
        match target {
            RunTarget::Archived => {
                let service = app.automations.read(cx).service().unwrap();
                assert_eq!(service.archive_conversation(&current).unwrap(), 2);
                assert!(
                    app.studio
                        .read(cx)
                        .agent
                        .list_sessions()
                        .iter()
                        .any(|session| session.id == current
                            && !session.archived)
                );
            }
            RunTarget::LostSummary => {
                std::fs::rename(&a, root.join("moved")).unwrap();
                app.load_account_notifications(cx);
                assert!(
                    app.notifications
                        .items(NotificationTab::All)
                        .iter()
                        .all(|item| !item.summary.contains("A-472"))
                );
            }
            RunTarget::Missing => {
                let service =
                    app.automations.read(cx).service().unwrap().clone();
                service
                    .delete(service.run(ids[0]).unwrap().unwrap().automation_id)
                    .unwrap();
                assert!(service.run(ids[0]).unwrap().is_none());
            }
            RunTarget::WrongAccount => app.auth.update(cx, |auth, _| {
                auth.set_session_for_test(Some(test_session(2)));
            }),
            RunTarget::OfflineStore => app.stop_automation_runtime(cx),
            RunTarget::LostDirectory => {
                std::fs::rename(&a, root.join("moved")).unwrap();
            }
            _ => {}
        }
        let expected = match entry {
            Entry::Studio | Entry::Seed(_) => Section::Studio,
            Entry::List => {
                app.select_navigation("automation", Section::Automation, cx);
                Section::Automation
            }
            Entry::Library => {
                app.select_navigation("library", Section::Library, cx);
                Section::Library
            }
            Entry::RuntimeRestart => {
                app.stop_automation_runtime(cx);
                app.start_automation(cx);
                app.load_account_notifications(cx);
                Section::Studio
            }
        };
        let displayed =
            app.notification_items_for_display(NotificationTab::All, cx);
        if matches!(target, RunTarget::WrongAccount) {
            assert!(
                displayed.is_empty(),
                "account transition exposed old inbox"
            );
            assert_eq!(app.visible_notification_count(cx), 0);
            app.mark_all_notifications_read(cx);
            assert_eq!(reads(app), [false, false]);
        }
        if success {
            for key in &keys {
                let item = displayed
                    .iter()
                    .find(|item| item.event_key == *key)
                    .unwrap();
                assert_eq!(item.title, "Scheduled");
                assert_eq!(
                    item.summary,
                    app.t("notifications.automation_succeeded")
                );
            }
        } else {
            assert!(
                displayed.iter().all(|item| !item.summary.contains("A-472"))
            );
            assert!(
                displayed
                    .iter()
                    .filter(|item| item.event_key == keys[index])
                    .all(|item| item.title != "Scheduled")
            );
        }
        assert_eq!(app.section, expected);
        assert_context(app, cx);
        assert_eq!(reads(app), [false, false]);
        let before = app.automation_view.read(cx).test_page().cloned();
        app.activate_notification_by_key(&keys[index], cx);
        before
    });
    settle_frames(&mut vcx);
    app.read_with(&vcx, |app, cx| {
        assert_context(app, cx);
        let delivered = app.automation_view.read(cx).test_page();
        if !success {
            assert_eq!(
                (app.section, reads(app)),
                (Section::Studio, [false, false])
            );
            assert_eq!(delivered, before.as_ref());
            return;
        }
        let page = app.automations.read(cx).test_page();
        assert_eq!(
            delivered,
            Some(&page),
            "PageUpdated must reach the manager"
        );
        assert_eq!(app.section, Section::Automation);
        assert_eq!(page.view, AutomationView::Run(ids[index]));
        assert_eq!(page.runs[0].output.as_deref(), Some("A-472"));
        assert_eq!(page.error, None);
        assert!(!page.loading);
        assert_eq!(
            page.runs.iter().map(|run| run.id).collect::<Vec<_>>(),
            vec![ids[index]]
        );
        assert_eq!(reads(app), [index == 0, index == 1]);
    });
    if success {
        app.update(&mut vcx, |app, cx| {
            app.load_account_notifications(cx);
            assert_eq!(reads(app), [index == 0, index == 1]);
            app.activate_notification_by_key(&keys[index], cx);
            app.reconcile_notifications(cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, cx| {
            assert_context(app, cx);
            assert_eq!(reads(app), [index == 0, index == 1]);
            assert_eq!(
                app.automation_view.read(cx).test_page().unwrap().view,
                AutomationView::Run(ids[index])
            );
            let service = app.automations.read(cx).service().unwrap();
            for id in ids {
                let run = service.run(id).unwrap().unwrap();
                assert_eq!(
                    service.history(run.automation_id, 2).unwrap(),
                    vec![run]
                );
            }
        });
        let other = 1 - index;
        app.update(&mut vcx, |app, cx| {
            app.activate_notification_by_key(&keys[other], cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, cx| {
            assert_context(app, cx);
            assert_eq!(app.section, Section::Automation);
            let page = app.automation_view.read(cx).test_page().unwrap();
            assert_eq!(page.view, AutomationView::Run(ids[other]));
            assert_eq!(page.runs.len(), 1);
            assert_eq!(page.runs[0].id, ids[other]);
            assert_eq!(reads(app), [true, true]);
        });
    }
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn t1_same_project(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Same, Entry::Studio, FirstClick::Earlier);
}

#[gpui::test]
fn t1_same_project_from_list(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Same, Entry::List, FirstClick::Later);
}

#[gpui::test]
fn t1_same_project_from_library(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Same, Entry::Library, FirstClick::Earlier);
}

#[gpui::test]
fn t1_same_project_runtime_restart(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::Same,
        Entry::RuntimeRestart,
        FirstClick::Later,
    );
}

#[gpui::test]
fn t1_across_projects(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::AcrossProjects,
        Entry::Studio,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t1_across_projects_from_list(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::AcrossProjects,
        Entry::List,
        FirstClick::Later,
    );
}

#[gpui::test]
fn t1_across_projects_from_library(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::AcrossProjects,
        Entry::Library,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t1_across_projects_runtime_restart(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::AcrossProjects,
        Entry::RuntimeRestart,
        FirstClick::Later,
    );
}

#[gpui::test]
fn t1_historical(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::Historical,
        Entry::Studio,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t1_historical_from_list(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Historical, Entry::List, FirstClick::Later);
}

#[gpui::test]
fn t1_historical_from_library(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::Historical,
        Entry::Library,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t1_historical_runtime_restart(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::Historical,
        Entry::RuntimeRestart,
        FirstClick::Later,
    );
}

#[gpui::test]
fn t1_missing(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::Missing,
        Entry::Studio,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t8a_wrong_account(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::WrongAccount,
        Entry::Studio,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t8a_unavailable_store(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::OfflineStore,
        Entry::Studio,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t8a_lost_directory(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::LostDirectory,
        Entry::Studio,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn t8a_legacy_scope(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::LegacyScope,
        Entry::Studio,
        FirstClick::Earlier,
    );
}

#[gpui::test]
fn review_r2_reentry_requires_valid_scope(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::StaleView,
        Entry::Studio,
        FirstClick::Earlier,
    );
}
#[gpui::test]
fn review_r3_invalid_scope_hides_output(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::LostSummary,
        Entry::Studio,
        FirstClick::Earlier,
    );
}
#[gpui::test]
fn review_r5_archived_task_with_stale_session(cx: &TestAppContext) {
    check_run_target(
        cx,
        RunTarget::Archived,
        Entry::Studio,
        FirstClick::Earlier,
    );
}
#[gpui::test]
fn review_r6_same_router_has_distinct_folder_scopes(cx: &TestAppContext) {
    let root = test_root("folder-scope");
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_notification_boot(&app, &mut vcx);
    app.update(&mut vcx, |app, cx| {
        app.studio.update(cx, |panel, cx| {
            let owner = panel.agent.create_router_session().unwrap();
            panel.open_session(&owner, cx);
            let keys = ["A", "B"].map(|name| {
                let dir = root.join(name);
                std::fs::create_dir_all(&dir).unwrap();
                let bound = panel.bind_draft_workspace(&dir, cx).unwrap();
                let expected = flowy_agent::turn_context_scope_key(
                    &flowy_agent::TurnScope::project(None, bound),
                )
                .unwrap();
                assert_eq!(
                    panel.agent.active_context_scope_key(),
                    Some(expected.clone())
                );
                expected
            });
            assert_ne!(keys[0], keys[1]);
        });
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

/// Seed the actual GPUI host in a separate process. No runtime, `AgentHandle` or
/// in-memory inbox survives from the writer to the reader.
#[gpui::test]
fn t1_historical_process_restart(cx: &TestAppContext) {
    use flowy_automation::RunId;
    use flowy_studio::AutomationView;
    const ROOT: &str = "FLOWY_TEST_868_RESTART_ROOT";
    if let Some(path) = std::env::var_os(ROOT) {
        let path = std::path::PathBuf::from(path);
        assert_eq!(path.parent(), Some(std::env::temp_dir().as_path()));
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("flowy-app-notification-restart-")
        );
        check_run_target(
            cx,
            RunTarget::Historical,
            Entry::Seed(&path),
            FirstClick::Earlier,
        );
        return;
    }
    let root = test_root("notification-restart");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "app::notifications::tests::t1_historical_process_restart",
            "--test-threads=1",
        ])
        .env(ROOT, &root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let ids: [RunId; 3] = serde_json::from_slice(
        &std::fs::read(root.join("expected-runs.json")).unwrap(),
    )
    .unwrap();
    let keys =
        ids.map(|id| NotificationItem::automation_run_key(&id.to_string()));
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_notification_boot(&app, &mut vcx);
    app.update(&mut vcx, |app, cx| {
        let reads = |app: &crate::app::FlowyApp| {
            keys.each_ref().map(|key| {
                app.notifications
                    .items(NotificationTab::All)
                    .into_iter()
                    .find(|item| item.event_key == *key)
                    .unwrap()
                    .read
            })
        };
        assert_eq!(reads(app), [false; 3]);
        let agent = app.studio.read(cx).agent.clone();
        let current = agent.active_session_id();
        app.activate_notification_by_key(&keys[0], cx);
        let page = app.automation_view.read(cx).test_page().unwrap();
        assert_eq!(page.view, AutomationView::Run(ids[0]));
        assert_eq!(page.runs.len(), 1);
        assert_eq!(page.runs[0].id, ids[0]);
        assert_eq!(agent.active_session_id(), current);
        assert_eq!(reads(app), [true, false, false]);
        app.load_account_notifications(cx);
        assert_eq!(reads(app), [true, false, false]);
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

fn check_p07_backlog(cx: &TestAppContext, skipped: bool) {
    use flowy_automation::{AutomationStore, Run, RunStatus};
    use flowy_studio::AutomationView;

    let root = test_root("p07-backlog");
    std::fs::create_dir_all(root.join("A")).unwrap();
    let session = test_session(1);
    crate::session::SessionStore::new(root.clone())
        .save(&session)
        .unwrap();
    let key = crate::app::verified_account_key(&session).unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_notification_boot(&app, &mut vcx);
    app.update(&mut vcx, |app, cx| {
        let seed = run_fixture::seed(app, cx, &root, RunTarget::Same);
        app.stop_automation_runtime(cx);
        let store = AutomationStore::open(
            &crate::app::runtime::automation_runtime::automation_store_path(
                &root,
                Some(&key),
            ),
        )
        .unwrap();
        store
            .bind_host(
                &app.studio
                    .read(cx)
                    .agent
                    .automation_executor()
                    .account_key()
                    .unwrap(),
            )
            .unwrap();
        let first = store.run(seed.ids[0]).unwrap().unwrap();
        let baseline =
            i64::try_from(app.notifications.inbox_mut().baseline_ms()).unwrap();
        let old =
            Run::not_run(first.automation_id, RunStatus::Missed, baseline);
        store.save_run(&old).unwrap();
        let mut pending =
            Run::not_run(first.automation_id, RunStatus::Missed, baseline);
        pending.scheduled_at_ms = Some(baseline - 1);
        store.save_run(&pending).unwrap();
        let mut keys = Vec::new();
        for i in 1..=7 {
            let mut run = Run::started(
                first.automation_id,
                first.created_at_ms + i * 100,
            );
            run.status = if i == 7 {
                RunStatus::Skipped
            } else {
                RunStatus::Missed
            };
            run.started_at_ms = None;
            run.finished_at_ms = Some(run.created_at_ms);
            run.scheduled_at_ms = Some(run.created_at_ms);
            run.previous_run_id = (i == 7).then_some(first.id);
            store.save_run(&run).unwrap();
            keys.push((
                NotificationItem::automation_run_key(&run.id.to_string()),
                run.id,
            ));
        }
        drop(store);
        app.start_automation(cx);
        app.load_account_notifications(cx);
        app.load_account_notifications(cx);
        let inbox = app.notifications.items(NotificationTab::TaskMessages);
        for (id, expected) in [(old.id, false), (pending.id, true)] {
            let key = NotificationItem::automation_run_key(&id.to_string());
            assert_eq!(
                inbox.iter().any(|item| item.event_key == key),
                expected
            );
        }
        for (key, id) in if skipped { &keys[6..] } else { &keys[..6] } {
            let items = app.notifications.items(NotificationTab::TaskMessages);
            let mut matches =
                items.into_iter().filter(|item| item.event_key == *key);
            let item =
                matches.next().expect("offline occurrence must reach inbox");
            assert!(!item.read);
            assert!(matches.next().is_none());
            app.activate_notification_by_key(key, cx);
            assert_eq!(
                app.automation_view.read(cx).test_page().unwrap().view,
                AutomationView::Run(*id)
            );
            assert_eq!(
                app.automation_view
                    .read(cx)
                    .test_page()
                    .unwrap()
                    .previous_run,
                skipped.then_some(first.id),
            );
            assert!(
                app.automations
                    .read(cx)
                    .service()
                    .unwrap()
                    .run(*id)
                    .unwrap()
                    .unwrap()
                    .delivered_at_ms
                    .is_some()
            );
        }
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn p07_t5b_skipped_reaches_inbox(cx: &TestAppContext) {
    check_p07_backlog(cx, true);
}

#[gpui::test]
fn p07_t5h_missed_beyond_five_reaches_inbox(cx: &TestAppContext) {
    check_p07_backlog(cx, false);
}

#[gpui::test]
fn p07_recovery_detail_rejects_stale_authorization(cx: &TestAppContext) {
    use crate::app::Section;
    use flowy_automation::{
        Access, Action, AutomationInput, schedule::TriggerSpec,
    };
    use flowy_studio::{AutomationUiAction, AutomationView};
    let root = test_root("p07-recovery");
    std::fs::create_dir_all(root.join("A")).unwrap();
    crate::session::SessionStore::new(root.clone())
        .save(&test_session(1))
        .unwrap();
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_notification_boot(&app, &mut vcx);
    app.update(&mut vcx, |app, cx| {
        let seed = run_fixture::seed(app, cx, &root, RunTarget::Same);
        let service = app.automations.read(cx).service().unwrap().clone();
        let scope = flowy_agent::TurnScope::project(None, seed.workspace);
        let mut input = AutomationInput {
            title: "Reminder".to_owned(),
            action: Action::Reminder {
                text: "Check".to_owned(),
            },
            access: Access::Read,
            trigger: TriggerSpec::Once {
                scheduled_at_ms: 4_102_444_800_000,
            },
        };
        let task = service
            .create_in_scope(
                &seed.current,
                input.clone(),
                &serde_json::to_string(&scope).unwrap(),
            )
            .unwrap();
        assert!(task.recovery_timezone().is_none());
        app.select_navigation("automation", Section::Automation, cx);
        app.handle_automation_action(
            &AutomationUiAction::Navigate(AutomationView::Detail(task.id)),
            cx,
        );
        let card = app
            .automation_view
            .read(cx)
            .test_page()
            .unwrap()
            .automations[0]
            .clone();
        assert_eq!(card, task);
        let enable = AutomationUiAction::Recovery(Box::new(card), true);
        app.handle_automation_action(&enable, cx);
        let authorized = service.get(task.id).unwrap();
        assert_eq!(authorized.recovery_timezone(), Some("UTC"));
        app.handle_automation_action(
            &AutomationUiAction::Recovery(Box::new(authorized), false),
            cx,
        );
        assert!(service.get(task.id).unwrap().recovery_timezone().is_none());
        input.trigger = TriggerSpec::Once {
            scheduled_at_ms: 4_102_444_900_000,
        };
        let edited = service.update(task.id, input).unwrap();
        app.handle_automation_action(&enable, cx);
        assert_eq!(service.get(task.id).unwrap(), edited);
        assert!(edited.recovery_timezone().is_none());
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn review_r4_unchanged_refresh_retries_dirty_inbox() {
    let root = test_root("retry-locked-inbox");
    let store = crate::notifications::NotificationStore::new(root.clone());
    let mut center = super::NotificationCenter::default();
    *center.inbox_mut() = store.load_or_init("a", 1);
    center.inbox_mut().ingest(
        NotificationItem {
            event_key: NotificationItem::session_result_key("s", "m"),
            kind: NotificationKind::SessionCompleted,
            title: "Task".into(),
            summary: "Done".into(),
            created_at_ms: 2,
            read: false,
            root_session_id: Some("s".into()),
            action: NotificationAction::Session {
                root_session_id: "s".into(),
            },
        },
        false,
    );
    store.save_if_dirty(center.inbox_mut()).unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(store.path_for_account("a").with_added_extension("lock"))
        .unwrap();
    lock.lock().unwrap();
    assert!(center.mark_all_read(&root));
    assert!(center.inbox_mut().is_dirty());
    drop(lock);
    assert!(!center.mark_all_read(&root));
    assert!(!center.inbox_mut().is_dirty());
    assert_eq!(store.load_or_init("a", 3).unread_count(), 0);
    let _ = std::fs::remove_dir_all(root);
}
