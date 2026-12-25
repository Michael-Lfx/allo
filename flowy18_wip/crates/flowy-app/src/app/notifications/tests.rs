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
        app.activate_notification_by_key(&run_key, cx);
        assert_eq!(app.section, crate::app::Section::Automation);
        assert_eq!(
            agent.active_session_id().as_deref(),
            Some(current.as_str())
        );
        assert_eq!(app.notifications.session_unread_summary(&old).total, 1);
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
}

fn check_run_target(cx: &TestAppContext, target: RunTarget) {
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
    let (owner, current, ids, cross) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.section = Section::Studio;
        app.stop_automation_runtime(cx);
        let agent = app.studio.read(cx).agent.clone();
        let owner = agent.create_router_session().unwrap();
        let current =
            if matches!(target, RunTarget::Historical | RunTarget::Missing) {
                agent.create_router_session().unwrap()
            } else {
                owner.clone()
            };
        app.studio.update(cx, |panel, cx| {
            panel.open_session(&current, cx);
            panel.bind_draft_workspace(&a, cx).unwrap();
        });
        let scope = flowy_agent::TurnScope::project(None, a.clone());
        let store =
            AutomationStore::open(&root.join("automation/automations.sqlite3"))
                .unwrap();
        let ids = [1, 2].map(|i| {
            let task = Automation {
                id: AutomationId::generate(),
                conversation_id: owner.clone(),
                title: "Scheduled".into(),
                action: Action::Reminder {
                    text: "Hello".into(),
                },
                trigger: TriggerSpec::Once { scheduled_at_ms: i },
                access: Access::Read,
                enabled: false,
                paused_reason: None,
                grant: None,
                next_run_at_ms: None,
                created_at_ms: i,
                updated_at_ms: i,
                context_scope_json: Some(
                    serde_json::to_string(&scope).unwrap(),
                ),
            };
            store.save(&task).unwrap();
            let mut run = Run::started(task.id, i * 10);
            run.finished_at_ms = Some(i * 10 + 1);
            run.status = RunStatus::Succeeded;
            if i != 1 || !matches!(target, RunTarget::Missing) {
                store.save_run(&run).unwrap();
            }
            run.id
        });
        drop(store);
        app.start_automation(cx);
        let service = app.automations.read(cx).service().unwrap().clone();
        assert_eq!(
            service.run(ids[0]).unwrap().is_none(),
            matches!(target, RunTarget::Missing)
        );
        assert!(service.run(ids[1]).unwrap().is_some());
        let cross = matches!(target, RunTarget::AcrossProjects);
        if cross {
            app.studio.update(cx, |panel, cx| {
                panel.bind_draft_workspace(&b, cx).unwrap();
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
            });
        }
        (owner, current, ids, cross)
    });
    settle_frames(&mut vcx);
    let (section, page, reads, preserved) = app.update(&mut vcx, |app, cx| {
        let agent = app.studio.read(cx).agent.clone();
        let keys =
            ids.map(|id| NotificationItem::automation_run_key(&id.to_string()));
        for (i, key) in keys.iter().enumerate() {
            assert!(app.notifications.inbox_mut().ingest(
                NotificationItem {
                    event_key: key.clone(),
                    kind: NotificationKind::AutomationFinished,
                    title: "Scheduled".into(),
                    summary: "Finished".into(),
                    created_at_ms: 9_000_000_000_000
                        + u64::try_from(i).unwrap(),
                    read: false,
                    root_session_id: Some(owner.clone()),
                    action: NotificationAction::AutomationRun {
                        run_id: ids[i].to_string(),
                        conversation_id: Some(owner.clone())
                    }
                },
                false
            ));
        }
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
        if cross {
            let draft = app.studio.read(cx).compiled_draft_submission(cx);
            assert_eq!(draft.text, "B draft", "before activation");
            assert_eq!(draft.attachments.len(), 1);
            assert_eq!(draft.attachments[0].path, b.join("测试记录.md"));
        }
        assert_eq!(reads(app), [false, false]);
        app.activate_notification_by_key(&keys[0], cx);
        assert_eq!(
            agent.active_session_id().as_deref(),
            Some(current.as_str())
        );
        let draft = app.studio.read(cx).compiled_draft_submission(cx);
        let preserved = !cross
            || (draft.text == "B draft"
                && draft.attachments.len() == 1
                && draft.attachments[0].path == b.join("测试记录.md"));
        (
            app.section,
            app.automations.read(cx).test_page(),
            reads(app),
            preserved,
        )
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
    if matches!(target, RunTarget::Missing) {
        assert_eq!((section, reads), (Section::Studio, [false, false]));
        return;
    }
    let loaded = page.runs.iter().map(|run| run.id).collect::<Vec<_>>();
    assert_eq!(
        (section, page.view, loaded, reads, preserved),
        (
            Section::Automation,
            AutomationView::Run(ids[0]),
            vec![ids[0]],
            [true, false],
            true
        )
    );
}

#[gpui::test]
fn t1_same_project(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Same);
}

#[gpui::test]
fn t1_across_projects(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::AcrossProjects);
}

#[gpui::test]
fn t1_historical(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Historical);
}

#[gpui::test]
fn t1_missing(cx: &TestAppContext) {
    check_run_target(cx, RunTarget::Missing);
}
