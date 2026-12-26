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
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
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

fn check_run_target(cx: &TestAppContext, target: RunTarget, sample: usize) {
    use crate::app::Section;
    use flowy_automation::{
        Access, Action, Automation, AutomationId, AutomationStore, Run,
        RunStatus, schedule::TriggerSpec,
    };
    use flowy_studio::AutomationView;

    let root = test_root("run-target");
    let a = root.join("A");
    let b = root.join("B");
    for (dir, text) in [
        (&a, "离线重试仍然失败（A-472）"),
        (&b, "已全部通过（B-819）"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("测试记录.md"), text).unwrap();
    }
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
    settle_frames(&mut vcx);
    let (current, ids, workspace, scope_key) =
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.section = Section::Studio;
            app.stop_automation_runtime(cx);
            app.auth.update(cx, |auth, _| {
                auth.set_session_for_test(Some(test_session(1)));
            });
            app.load_account_notifications(false, cx);
            let baseline =
                i64::try_from(app.notifications.inbox_mut().baseline_ms())
                    .unwrap();
            let agent = app.studio.read(cx).agent.clone();
            let owner = agent.create_router_session().unwrap();
            let current =
                if matches!(target, RunTarget::Historical | RunTarget::Missing)
                {
                    agent.create_router_session().unwrap()
                } else {
                    owner.clone()
                };
            let mut workspace = app.studio.update(cx, |panel, cx| {
                panel.open_session(&current, cx);
                panel.bind_draft_workspace(&a, cx).unwrap()
            });
            let scope =
                flowy_agent::TurnScope::project(None, workspace.clone());
            let store = AutomationStore::open(
                &root.join("automation/automations.sqlite3"),
            )
            .unwrap();
            let ids = [1, 2].map(|i| {
                let task = Automation {
                    id: AutomationId::generate(),
                    conversation_id: owner.clone(),
                    title: "Scheduled".into(),
                    action: Action::Reminder {
                        text: "Hello".into(),
                    },
                    trigger: TriggerSpec::Once {
                        scheduled_at_ms: baseline + i * 100_000,
                    },
                    access: Access::Read,
                    enabled: matches!(target, RunTarget::Archived),
                    paused_reason: None,
                    grant: None,
                    next_run_at_ms: None,
                    created_at_ms: i,
                    updated_at_ms: i,
                    context_scope_json: (!matches!(
                        target,
                        RunTarget::LegacyScope
                    ))
                    .then(|| serde_json::to_string(&scope).unwrap()),
                };
                store.save(&task).unwrap();
                let mut run = Run::started(task.id, baseline + i * 10);
                run.finished_at_ms = Some(baseline + i * 10 + 1);
                run.status = RunStatus::Succeeded;
                run.output = Some("A-472".into());
                store.save_run(&run).unwrap();
                run.id
            });
            drop(store);
            app.start_automation(cx);
            let service = app.automations.read(cx).service().unwrap().clone();
            assert_ne!(ids[0], ids[1]);
            for id in ids {
                assert!(service.run(id).unwrap().is_some());
            }
            if matches!(target, RunTarget::AcrossProjects) {
                workspace = app.studio.update(cx, |panel, cx| {
                    let dir = panel.bind_draft_workspace(&b, cx).unwrap();
                    panel.fill_prompt("B draft", cx);
                    panel.attach_staged_file(
                        flowy_agent::AttachmentReference {
                            path: b.join("测试记录.md"),
                            display_name: "测试记录.md".into(),
                            mime: "text/markdown".into(),
                            byte_len: "已全部通过（B-819）".len() as u64,
                            staged: false,
                        },
                        cx,
                    );
                    dir
                });
            }
            // Reload from the SQLite runtime via production sync, then from the account inbox.
            app.load_account_notifications(false, cx);
            (current, ids, workspace, agent.active_context_scope_key())
        });
    settle_frames(&mut vcx);
    let keys =
        ids.map(|id| NotificationItem::automation_run_key(&id.to_string()));
    let reads = |app: &crate::app::FlowyApp| {
        keys.each_ref().map(|key| {
            let items = app.notifications.items(NotificationTab::All);
            let mut matched =
                items.into_iter().filter(|item| item.event_key == *key);
            let item =
                matched.next().expect("persisted run must reach the inbox");
            assert!(matched.next().is_none(), "duplicate run notification");
            assert_eq!(item.title, "Scheduled");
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
    let index = sample % 2;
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
                app.load_account_notifications(false, cx);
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
        match sample {
            1 => app.select_navigation("automation", Section::Automation, cx),
            2 => app.select_navigation("library", Section::Library, cx),
            3 => {
                app.stop_automation_runtime(cx);
                app.start_automation(cx);
                app.load_account_notifications(false, cx);
            }
            _ => {}
        }
        let expected = match sample {
            1 => Section::Automation,
            2 => Section::Library,
            _ => Section::Studio,
        };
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
            app.load_account_notifications(false, cx);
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
    check_run_target(cx, RunTarget::Same, 0);
}

#[gpui::test]
fn t1_same_project_from_list(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Same, 1);
}

#[gpui::test]
fn t1_same_project_from_library(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Same, 2);
}

#[gpui::test]
fn t1_same_project_runtime_restart(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Same, 3);
}

#[gpui::test]
fn t1_across_projects(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::AcrossProjects, 0);
}

#[gpui::test]
fn t1_across_projects_from_list(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::AcrossProjects, 1);
}

#[gpui::test]
fn t1_across_projects_from_library(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::AcrossProjects, 2);
}

#[gpui::test]
fn t1_across_projects_runtime_restart(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::AcrossProjects, 3);
}

#[gpui::test]
fn t1_historical(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Historical, 0);
}

#[gpui::test]
fn t1_historical_from_list(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Historical, 1);
}

#[gpui::test]
fn t1_historical_from_library(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Historical, 2);
}

#[gpui::test]
fn t1_historical_runtime_restart(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Historical, 3);
}

#[gpui::test]
fn t1_missing(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Missing, 0);
}

#[gpui::test]
fn t8a_wrong_account(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::WrongAccount, 0);
}

#[gpui::test]
fn t8a_unavailable_store(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::OfflineStore, 0);
}

#[gpui::test]
fn t8a_lost_directory(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::LostDirectory, 0);
}

#[gpui::test]
fn t8a_legacy_scope(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::LegacyScope, 0);
}

#[gpui::test]
fn review_r2_reentry_requires_valid_scope(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::StaleView, 0);
}
#[gpui::test]
fn review_r3_invalid_scope_hides_output(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::LostSummary, 0);
}
#[gpui::test]
fn review_r5_archived_task_with_stale_session(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Archived, 0);
}
#[gpui::test]
fn review_r6_same_router_has_distinct_folder_scopes(cx: &TestAppContext) {
    let root = test_root("folder-scope");
    let (app, mut vcx) = open_sized_app(cx, &root, 900., 640.);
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
