//! End-to-end automated verification for Issue #864 P0-06b:
//! - T7b: app mute, system mute degradation, autostart default-off, in-app fallback
//! - T7c: Windows toast classification (reminder/fail/partial/interrupted/missed
//!   vs normal success/skip) and strict lock-screen redaction
//! - T8a: deleted target, account switch, sign-out, offline store, lost dir,
//!   toast click replay, re-sync, and zero re-execution
//! - T8b: real cross-process atomic dedup race, process restart, batch &
//!   alternating ordering, and per-account ledger isolation

use std::collections::HashSet;
use std::path::Path;

use flowy_automation::{
    Access, Action, Automation, AutomationId, AutomationStore, Run, RunId,
    RunStatus, schedule::TriggerSpec,
};
use flowy_studio::AutomationView;
use gpui::{SystemNotificationResponse, TestAppContext};

use super::super::toast_ledger::{
    ToastLedger, format_automation_run_tag, parse_automation_run_tag,
};
use super::{settle_notification_boot, test_session};
use crate::app::{
    FlowyApp, Screen, Section,
    bootstrap::install_shell,
    runtime::automation_runtime::automation_store_path,
    test_support::{open_sized_app, settle_frames, test_root},
};
use crate::notifications::{NotificationItem, NotificationTab};
use crate::prefs::Preferences;
use crate::session::SessionStore;

struct SeededAutomationRun {
    automation_id: AutomationId,
    run_id: RunId,
}

#[expect(
    clippy::too_many_arguments,
    reason = "test fixture helper seeding explicit automation run fields"
)]
fn save_seeded_run(
    store: &AutomationStore,
    owner_key: &str,
    conversation_id: &str,
    scope: &flowy_agent::TurnScope,
    title: &str,
    action: Action,
    status: RunStatus,
    error: Option<&str>,
    output: Option<&str>,
    ts: i64,
) -> SeededAutomationRun {
    let task = Automation {
        id: AutomationId::generate(),
        owner_key: Some(owner_key.to_owned()),
        conversation_id: conversation_id.to_owned(),
        title: title.to_owned(),
        action,
        trigger: TriggerSpec::Once {
            scheduled_at_ms: ts,
        },
        access: Access::Read,
        enabled: false,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        context_scope_json: Some(serde_json::to_string(scope).unwrap()),
    };
    store.save(&task).unwrap();
    let mut run = Run::started(task.id, ts);
    run.status = status;
    run.finished_at_ms = Some(ts + 5);
    run.scheduled_at_ms = Some(ts);
    run.error = error.map(ToOwned::to_owned);
    run.output = output.map(ToOwned::to_owned);
    store.save_run(&run).unwrap();
    SeededAutomationRun {
        automation_id: task.id,
        run_id: run.id,
    }
}

fn setup_signed_in_app(
    cx: &TestAppContext,
    root: &Path,
    user_id: i64,
    notify_browser: bool,
) -> (
    gpui::Entity<FlowyApp>,
    gpui::VisualTestContext,
    String,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let dir_a = root.join("A");
    let dir_b = root.join("B");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    std::fs::write(dir_a.join("测试记录.md"), "离线重试仍然失败（A-472）")
        .unwrap();
    std::fs::write(dir_b.join("测试记录.md"), "已全部通过（B-819）").unwrap();

    let prefs = Preferences {
        notify_browser,
        ..Preferences::default()
    };
    prefs.save_checked(root).unwrap();

    let session = test_session(user_id);
    let account_key = crate::app::verified_account_key(&session).unwrap();
    SessionStore::new(root.to_path_buf())
        .save(&session)
        .unwrap();

    cx.update(|cx| {
        cx.set_app_identity(crate::brand::bundle_id(), crate::brand::product());
    });
    let (app, mut vcx) = open_sized_app(cx, root, 960., 680.);
    settle_notification_boot(&app, &mut vcx);
    (app, vcx, account_key, dir_a, dir_b)
}

#[gpui::test]
fn p06b_t7c_classification_matrix_and_lockscreen_redaction(
    cx: &TestAppContext,
) {
    let root = test_root("p06b-t7c-matrix");
    let (app, mut vcx, account_key, dir_a, _dir_b) =
        setup_signed_in_app(cx, &root, 1, true);

    let (reminder, failed, partial, interrupted, agent_ok, skipped, missed) =
        app.update(&mut vcx, |app, cx| {
            app.stop_automation_runtime(cx);
            let baseline =
                i64::try_from(app.notifications.inbox_mut().baseline_ms())
                    .unwrap();
            let agent = app.studio.read(cx).agent.clone();
            let conv = agent.create_router_session().unwrap();
            let workspace = app.studio.update(cx, |panel, cx| {
                panel.open_session(&conv, cx);
                panel.bind_draft_workspace(&dir_a, cx).unwrap()
            });
            let scope = flowy_agent::TurnScope::project(None, workspace);
            let owner_key = agent.automation_executor().account_key().unwrap();
            let store = AutomationStore::open(&automation_store_path(
                &root,
                Some(&account_key),
            ))
            .unwrap();
            store.bind_host(&owner_key).unwrap();

            let reminder = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "PRIVATE-TASK-TITLE-REMINDER",
                Action::Reminder {
                    text: "PRIVATE-REMINDER-BODY-777".into(),
                },
                RunStatus::Succeeded,
                None,
                Some("PRIVATE-REMINDER-OUTPUT-777"),
                baseline + 100,
            );
            let failed = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "PRIVATE-TASK-TITLE-FAIL",
                Action::AgentTask {
                    prompt: "PRIVATE-PROMPT-FAIL-888".into(),
                },
                RunStatus::Failed,
                Some("SECRET-STACK-TRACE-666"),
                Some("离线重试仍然失败（A-472）"),
                baseline + 200,
            );
            let partial = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "PRIVATE-TASK-TITLE-PARTIAL",
                Action::AgentTask {
                    prompt: "PRIVATE-PROMPT-PARTIAL-888".into(),
                },
                RunStatus::Failed,
                Some("partial"),
                Some("PARTIAL-OUTPUT-A-472"),
                baseline + 300,
            );
            let interrupted = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "PRIVATE-TASK-TITLE-INTERRUPTED",
                Action::AgentTask {
                    prompt: "PRIVATE-PROMPT-INT-888".into(),
                },
                RunStatus::Interrupted,
                None,
                Some("INT-OUTPUT-A-472"),
                baseline + 400,
            );
            let agent_ok = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "PRIVATE-TASK-TITLE-OK",
                Action::AgentTask {
                    prompt: "PRIVATE-PROMPT-OK-888".into(),
                },
                RunStatus::Succeeded,
                None,
                Some("OK-OUTPUT-A-472"),
                baseline + 500,
            );
            let skipped = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "PRIVATE-TASK-TITLE-SKIP",
                Action::AgentTask {
                    prompt: "PRIVATE-PROMPT-SKIP-888".into(),
                },
                RunStatus::Skipped,
                None,
                None,
                baseline + 600,
            );
            let missed = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "PRIVATE-TASK-TITLE-MISSED",
                Action::AgentTask {
                    prompt: "PRIVATE-PROMPT-MISSED-888".into(),
                },
                RunStatus::Missed,
                None,
                None,
                baseline + 700,
            );
            drop(store);

            app.start_automation(cx);
            app.load_account_notifications(cx);
            // Repeated syncs must never emit duplicates.
            app.reconcile_notifications(cx);
            app.sync_automation_notifications(cx);
            (
                reminder,
                failed,
                partial,
                interrupted,
                agent_ok,
                skipped,
                missed,
            )
        });
    settle_frames(&mut vcx);

    let shown = cx.shown_system_notifications();
    assert_eq!(
        shown.len(),
        5,
        "only fixed reminder, failed, partial, interrupted, and missed may emit OS toasts; got {shown:?}"
    );
    let toasted_runs: HashSet<RunId> = shown
        .iter()
        .map(|toast| {
            let (acct, run_id) = parse_automation_run_tag(toast.tag.as_ref())
                .expect("valid automation toast tag");
            assert_eq!(acct, account_key);
            run_id
        })
        .collect();
    for expected in [
        reminder.run_id,
        failed.run_id,
        partial.run_id,
        interrupted.run_id,
        missed.run_id,
    ] {
        assert!(
            toasted_runs.contains(&expected),
            "expected run {expected} to pop an OS toast"
        );
    }
    for suppressed in [agent_ok.run_id, skipped.run_id] {
        assert!(
            !toasted_runs.contains(&suppressed),
            "ordinary completion / skip run {suppressed} must stay in-app only"
        );
    }

    // Lock-screen privacy: zero private titles, prompts, outputs, errors, paths, or emails.
    let forbidden_fragments = [
        "PRIVATE-TASK-TITLE",
        "PRIVATE-REMINDER",
        "PRIVATE-PROMPT",
        "A-472",
        "SECRET-STACK-TRACE",
        "test-1@example.com",
        "测试记录.md",
    ];
    for toast in &shown {
        let combined = format!(
            "{} | {} | {}",
            toast.tag.as_ref(),
            toast.title.as_ref(),
            toast.body.as_ref()
        );
        for secret in forbidden_fragments {
            assert!(
                !combined.contains(secret),
                "lock-screen redaction violation: toast leaked `{secret}` in `{combined}`"
            );
        }
    }

    // All 7 runs (including normal success & skip) must be visible in-app.
    app.read_with(&vcx, |app, _| {
        let inbox = app.notifications.items(NotificationTab::TaskMessages);
        for id in [
            reminder.run_id,
            failed.run_id,
            partial.run_id,
            interrupted.run_id,
            agent_ok.run_id,
            skipped.run_id,
            missed.run_id,
        ] {
            let key = NotificationItem::automation_run_key(&id.to_string());
            assert!(
                inbox.iter().any(|item| item.event_key == key && !item.read),
                "run {id} must remain unread in in-app inbox"
            );
        }
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn p06b_t7b_app_mute_system_mute_autostart_and_inapp_fallback(
    cx: &TestAppContext,
) {
    // Subprocess probe for T7b system mute env degradation (zero process-global env race).
    const SYS_MUTE_ROOT: &str = "FLOWY_TEST_P06B_SYS_MUTE_ROOT";
    if let Some(root_os) = std::env::var_os(SYS_MUTE_ROOT) {
        let root = std::path::PathBuf::from(root_os);
        let (app, mut vcx, account_key, dir_a, _dir_b) =
            setup_signed_in_app(cx, &root, 1, true);
        let run = app.update(&mut vcx, |app, cx| {
            app.stop_automation_runtime(cx);
            let baseline =
                i64::try_from(app.notifications.inbox_mut().baseline_ms())
                    .unwrap();
            let agent = app.studio.read(cx).agent.clone();
            let conv = agent.create_router_session().unwrap();
            let workspace = app.studio.update(cx, |panel, cx| {
                panel.open_session(&conv, cx);
                panel.bind_draft_workspace(&dir_a, cx).unwrap()
            });
            let scope = flowy_agent::TurnScope::project(None, workspace);
            let owner_key = agent.automation_executor().account_key().unwrap();
            let store = AutomationStore::open(&automation_store_path(
                &root,
                Some(&account_key),
            ))
            .unwrap();
            store.bind_host(&owner_key).unwrap();
            let run = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "Muted Reminder",
                Action::Reminder {
                    text: "Check".into(),
                },
                RunStatus::Succeeded,
                None,
                None,
                baseline + 100,
            );
            drop(store);
            app.start_automation(cx);
            app.load_account_notifications(cx);
            run
        });
        settle_frames(&mut vcx);
        assert!(
            cx.shown_system_notifications().is_empty(),
            "system mute must suppress OS toast without error"
        );
        app.update(&mut vcx, |app, cx| {
            let key =
                NotificationItem::automation_run_key(&run.run_id.to_string());
            assert_eq!(app.notifications.unread_count(), 1);
            app.activate_notification_by_key(&key, cx);
            assert_eq!(
                app.automation_view.read(cx).test_page().unwrap().view,
                AutomationView::Run(run.run_id)
            );
        });
        drop(app);
        return;
    }

    // 1. Autostart stays off by default.
    assert!(
        !Preferences::default().launch_at_login,
        "T7b: launch_at_login must default to false (user opt-in only)"
    );

    // 2. App mute (`notify_browser = false`): 0 OS toasts, inbox still works,
    //    re-enabling never bursts muted history, only new runs pop toasts.
    let root = test_root("p06b-t7b-app-mute");
    let (app, mut vcx, account_key, dir_a, _dir_b) =
        setup_signed_in_app(cx, &root, 1, false);
    let (muted_run, conv, scope, owner_key, baseline) =
        app.update(&mut vcx, |app, cx| {
            assert!(!app.prefs.notify_browser);
            assert!(!app.prefs.launch_at_login);
            app.stop_automation_runtime(cx);
            let baseline =
                i64::try_from(app.notifications.inbox_mut().baseline_ms())
                    .unwrap();
            let agent = app.studio.read(cx).agent.clone();
            let conv = agent.create_router_session().unwrap();
            let workspace = app.studio.update(cx, |panel, cx| {
                panel.open_session(&conv, cx);
                panel.bind_draft_workspace(&dir_a, cx).unwrap()
            });
            let scope = flowy_agent::TurnScope::project(None, workspace);
            let owner_key = agent.automation_executor().account_key().unwrap();
            let store = AutomationStore::open(&automation_store_path(
                &root,
                Some(&account_key),
            ))
            .unwrap();
            store.bind_host(&owner_key).unwrap();
            let muted_run = save_seeded_run(
                &store,
                &owner_key,
                &conv,
                &scope,
                "App Muted Reminder",
                Action::Reminder {
                    text: "Check".into(),
                },
                RunStatus::Succeeded,
                None,
                None,
                baseline + 100,
            );
            drop(store);
            app.start_automation(cx);
            app.load_account_notifications(cx);
            (muted_run, conv, scope, owner_key, baseline)
        });
    settle_frames(&mut vcx);

    assert!(
        cx.shown_system_notifications().is_empty(),
        "app mute must emit 0 OS toasts"
    );

    // In-app Notification Center remains fully usable while muted.
    app.update(&mut vcx, |app, cx| {
        let key =
            NotificationItem::automation_run_key(&muted_run.run_id.to_string());
        assert_eq!(app.notifications.unread_count(), 1);
        app.activate_notification_by_key(&key, cx);
        assert_eq!(
            app.automation_view.read(cx).test_page().unwrap().view,
            AutomationView::Run(muted_run.run_id)
        );
        assert_eq!(app.notifications.unread_count(), 0);
    });

    // Re-enable desktop notifications: old muted event must NOT burst,
    // while a brand-new post-unmute failure emits strictly 1 OS toast.
    app.update(&mut vcx, |app, cx| {
        app.prefs.notify_browser = true;
        app.load_account_notifications(cx);
    });
    assert!(
        cx.shown_system_notifications().is_empty(),
        "re-enabling notifications must not burst muted history"
    );
    let fresh_run = app.update(&mut vcx, |app, cx| {
        app.stop_automation_runtime(cx);
        let store = AutomationStore::open(&automation_store_path(
            &root,
            Some(&account_key),
        ))
        .unwrap();
        store.bind_host(&owner_key).unwrap();
        let fresh_run = save_seeded_run(
            &store,
            &owner_key,
            &conv,
            &scope,
            "Fresh Failure",
            Action::AgentTask {
                prompt: "Run check".into(),
            },
            RunStatus::Failed,
            Some("network timeout"),
            None,
            baseline + 200,
        );
        drop(store);
        app.start_automation(cx);
        app.load_account_notifications(cx);
        fresh_run
    });
    settle_frames(&mut vcx);

    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    assert_eq!(
        parse_automation_run_tag(shown[0].tag.as_ref()),
        Some((account_key, fresh_run.run_id))
    );
    drop(app);
    let _ = std::fs::remove_dir_all(root);

    // 3. System mute degradation via child process env `FLOWY_SYSTEM_NOTIFICATIONS_MUTED=1`.
    let sys_root = test_root("p06b-t7b-sys-mute");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "app::notifications::tests::os_toast_tests::p06b_t7b_app_mute_system_mute_autostart_and_inapp_fallback",
            "--test-threads=1",
        ])
        .env(SYS_MUTE_ROOT, &sys_root)
        .env("FLOWY_SYSTEM_NOTIFICATIONS_MUTED", "1")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&sys_root);
    assert!(
        output.status.success(),
        "system mute subprocess failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[gpui::test]
fn p06b_t8a_toast_click_guards_invalid_target_account_switch_replay_and_no_rerun(
    cx: &TestAppContext,
) {
    let root = test_root("p06b-t8a-guards");
    let (app, mut vcx, acct_a, dir_a, dir_b) =
        setup_signed_in_app(cx, &root, 1, true);

    let (r1, r2, r_del, r_lost, draft_ws) = app.update(&mut vcx, |app, cx| {
        app.stop_automation_runtime(cx);
        let baseline =
            i64::try_from(app.notifications.inbox_mut().baseline_ms()).unwrap();
        let agent = app.studio.read(cx).agent.clone();
        let conv = agent.create_router_session().unwrap();
        let workspace_a = app.studio.update(cx, |panel, cx| {
            panel.open_session(&conv, cx);
            panel.bind_draft_workspace(&dir_a, cx).unwrap()
        });
        let scope_a = flowy_agent::TurnScope::project(None, workspace_a);
        let owner_key = agent.automation_executor().account_key().unwrap();
        let store =
            AutomationStore::open(&automation_store_path(&root, Some(&acct_a)))
                .unwrap();
        store.bind_host(&owner_key).unwrap();
        let r1 = save_seeded_run(
            &store,
            &owner_key,
            &conv,
            &scope_a,
            "Reminder 1",
            Action::Reminder { text: "One".into() },
            RunStatus::Succeeded,
            None,
            Some("A-472"),
            baseline + 100,
        );
        let r2 = save_seeded_run(
            &store,
            &owner_key,
            &conv,
            &scope_a,
            "Reminder 2",
            Action::Reminder { text: "Two".into() },
            RunStatus::Succeeded,
            None,
            Some("A-472"),
            baseline + 200,
        );
        let r_del = save_seeded_run(
            &store,
            &owner_key,
            &conv,
            &scope_a,
            "To Delete",
            Action::Reminder {
                text: "Deleted".into(),
            },
            RunStatus::Succeeded,
            None,
            None,
            baseline + 300,
        );
        let lost_dir = root.join("LOST");
        std::fs::create_dir_all(&lost_dir).unwrap();
        let scope_lost = flowy_agent::TurnScope::project(None, lost_dir);
        let r_lost = save_seeded_run(
            &store,
            &owner_key,
            &conv,
            &scope_lost,
            "Lost Dir",
            Action::Reminder {
                text: "Lost".into(),
            },
            RunStatus::Succeeded,
            None,
            None,
            baseline + 400,
        );
        drop(store);

        // User moves active composer to Project B with unsent draft & attachment.
        app.open_work_inspector(cx);
        let draft_ws = app.studio.update(cx, |panel, cx| {
            let ws = panel.bind_draft_workspace(&dir_b, cx).unwrap();
            panel.fill_prompt("B draft preserved", cx);
            panel.attach_staged_file(
                flowy_agent::AttachmentReference {
                    path: dir_b.join("测试记录.md"),
                    display_name: "测试记录.md".into(),
                    mime: "text/markdown".into(),
                    byte_len: 12,
                    staged: false,
                },
                cx,
            );
            ws
        });
        app.start_automation(cx);
        app.load_account_notifications(cx);
        (r1, r2, r_del, r_lost, draft_ws)
    });
    settle_frames(&mut vcx);

    let tag_r1 = format_automation_run_tag(&acct_a, r1.run_id).unwrap();
    let tag_r2 = format_automation_run_tag(&acct_a, r2.run_id).unwrap();
    let tag_del = format_automation_run_tag(&acct_a, r_del.run_id).unwrap();
    let tag_lost = format_automation_run_tag(&acct_a, r_lost.run_id).unwrap();
    assert_eq!(cx.shown_system_notifications().len(), 4);

    // Sample 1 (T8a deleted target): deleting automation makes toast click a safe no-op.
    app.update(&mut vcx, |app, cx| {
        app.automations
            .read(cx)
            .service()
            .unwrap()
            .delete(r_del.automation_id)
            .unwrap();
        app.open_task_notification(&tag_del, cx);
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.notifications.unread_count(), 4);
    });

    // Sample 2 (T8a lost workspace directory): click fails closed & does not consume.
    std::fs::rename(root.join("LOST"), root.join("LOST_MOVED")).unwrap();
    app.update(&mut vcx, |app, cx| {
        app.open_task_notification(&tag_lost, cx);
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.notifications.unread_count(), 4);
    });

    // Sample 3 (T8a offline store): stopping automation runtime fails closed & does not consume.
    app.update(&mut vcx, |app, cx| {
        app.stop_automation_runtime(cx);
        app.open_task_notification(&tag_r1, cx);
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.notifications.unread_count(), 4);
        app.start_automation(cx);
    });

    // Sample 4 (T8a account switch + signed-out screen): Account A tag ignored when on B or Login.
    app.update(&mut vcx, |app, cx| {
        app.auth.update(cx, |auth, _| {
            auth.set_session_for_test(Some(test_session(2)));
        });
        app.open_task_notification(&tag_r1, cx);
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.notifications.unread_count(), 4);

        app.screen = Screen::Login;
        app.open_task_notification(&tag_r1, cx);
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.notifications.unread_count(), 4);

        // Restore Account A & Main screen.
        app.auth.update(cx, |auth, _| {
            auth.set_session_for_test(Some(test_session(1)));
        });
        app.screen = Screen::Main;
    });

    // Sample 5 (T8a valid click + replay + re-sync + zero re-runs + draft protection).
    app.update(&mut vcx, |app, cx| {
        app.open_task_notification(&tag_r1, cx);
        assert_eq!(app.section, Section::Automation);
        let page = app.automation_view.read(cx).test_page().unwrap();
        assert_eq!(page.view, AutomationView::Run(r1.run_id));
        assert_eq!(page.runs.len(), 1);
        assert_eq!(page.runs[0].id, r1.run_id);
        assert_eq!(app.notifications.unread_count(), 3);

        // Replay the same toast tag twice: idempotent, R2 stays unread, zero re-runs.
        app.open_task_notification(&tag_r1, cx);
        app.open_task_notification(&tag_r1, cx);
        app.load_account_notifications(cx);
        app.reconcile_notifications(cx);

        let r2_key =
            NotificationItem::automation_run_key(&r2.run_id.to_string());
        assert!(
            app.notifications
                .items(NotificationTab::All)
                .iter()
                .any(|item| item.event_key == r2_key && !item.read),
            "sibling reminder R2 must remain unread after R1 click & replay"
        );
        // Zero re-runs: history count for both tasks remains strictly 1.
        let service = app.automations.read(cx).service().unwrap().clone();
        assert_eq!(service.history(r1.automation_id, 5).unwrap().len(), 1);
        assert_eq!(service.history(r2.automation_id, 5).unwrap().len(), 1);

        // Project B draft & attachment must remain completely intact.
        let panel = app.studio.read(cx);
        assert_eq!(panel.draft_workspace.as_ref(), Some(&draft_ws));
        let draft = panel.compiled_draft_submission(cx);
        assert_eq!(draft.text, "B draft preserved");
        assert_eq!(draft.attachments.len(), 1);
        assert_eq!(draft.attachments[0].path, dir_b.join("测试记录.md"));

        // Now open R2 via its toast tag and verify exact switch.
        app.open_task_notification(&tag_r2, cx);
        assert_eq!(
            app.automation_view.read(cx).test_page().unwrap().view,
            AutomationView::Run(r2.run_id)
        );
        assert_eq!(app.notifications.unread_count(), 2);
        assert_eq!(service.history(r2.automation_id, 5).unwrap().len(), 1);
    });
    assert_eq!(
        cx.shown_system_notifications().len(),
        4,
        "re-sync & replay must emit 0 additional OS toasts"
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn p06b_t8b_cross_process_atomic_dedup_restart_and_batch_order(
    cx: &TestAppContext,
) {
    const ROLE: &str = "FLOWY_TEST_P06B_T8B_ROLE";
    const ROOT: &str = "FLOWY_TEST_P06B_T8B_ROOT";
    const OUT: &str = "FLOWY_TEST_P06B_T8B_OUT";
    const GO: &str = "FLOWY_TEST_P06B_T8B_GO";

    if let Ok(role) = std::env::var(ROLE) {
        let root = std::path::PathBuf::from(std::env::var_os(ROOT).unwrap());
        let out_file = std::path::PathBuf::from(std::env::var_os(OUT).unwrap());
        let go_file = std::path::PathBuf::from(std::env::var_os(GO).unwrap());
        match role.as_str() {
            "contender-forward" | "contender-reverse" => {
                let mut keys: Vec<String> = serde_json::from_slice(
                    &std::fs::read(root.join("batch-keys.json")).unwrap(),
                )
                .unwrap();
                if role == "contender-reverse" {
                    keys.reverse();
                }
                let acct = std::fs::read_to_string(root.join("acct-a.txt"))
                    .unwrap()
                    .trim()
                    .to_owned();
                std::fs::write(root.join(format!("ready-{role}")), b"ready")
                    .unwrap();
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_secs(15);
                while !flowy_core::fs::exists(&go_file).unwrap_or(false) {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed out waiting for cross-process start gate"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let claimed =
                    ToastLedger::new(root).claim_batch(&acct, &keys, 50_000);
                std::fs::write(
                    &out_file,
                    serde_json::to_vec(&claimed).unwrap(),
                )
                .unwrap();
                return;
            }
            "restart-seed" | "restart-verify" => {
                let (app, mut vcx, acct_a, dir_a, _dir_b) =
                    setup_signed_in_app(cx, &root, 1, true);
                if role == "restart-seed" {
                    let ids = app.update(&mut vcx, |app, cx| {
                        app.stop_automation_runtime(cx);
                        let baseline = i64::try_from(
                            app.notifications.inbox_mut().baseline_ms(),
                        )
                        .unwrap();
                        let agent = app.studio.read(cx).agent.clone();
                        let conv = agent.create_router_session().unwrap();
                        let workspace = app.studio.update(cx, |panel, cx| {
                            panel.open_session(&conv, cx);
                            panel.bind_draft_workspace(&dir_a, cx).unwrap()
                        });
                        let scope =
                            flowy_agent::TurnScope::project(None, workspace);
                        let owner_key =
                            agent.automation_executor().account_key().unwrap();
                        let store = AutomationStore::open(
                            &automation_store_path(&root, Some(&acct_a)),
                        )
                        .unwrap();
                        store.bind_host(&owner_key).unwrap();
                        let r1 = save_seeded_run(
                            &store,
                            &owner_key,
                            &conv,
                            &scope,
                            "Batch 1",
                            Action::Reminder {
                                text: "Batch 1".into(),
                            },
                            RunStatus::Succeeded,
                            None,
                            None,
                            baseline + 100,
                        );
                        let r2 = save_seeded_run(
                            &store,
                            &owner_key,
                            &conv,
                            &scope,
                            "Batch 2",
                            Action::AgentTask {
                                prompt: "Batch 2".into(),
                            },
                            RunStatus::Failed,
                            Some("err"),
                            None,
                            baseline + 200,
                        );
                        let r3 = save_seeded_run(
                            &store,
                            &owner_key,
                            &conv,
                            &scope,
                            "Batch 3",
                            Action::AgentTask {
                                prompt: "Batch 3".into(),
                            },
                            RunStatus::Interrupted,
                            None,
                            None,
                            baseline + 300,
                        );
                        drop(store);
                        std::fs::write(
                            root.join("restart-meta.json"),
                            serde_json::to_vec(&(
                                conv, owner_key, baseline, scope,
                            ))
                            .unwrap(),
                        )
                        .unwrap();
                        app.start_automation(cx);
                        app.load_account_notifications(cx);
                        vec![r1.run_id, r2.run_id, r3.run_id]
                    });
                    settle_frames(&mut vcx);
                    assert_eq!(cx.shown_system_notifications().len(), 3);
                    std::fs::write(
                        &out_file,
                        serde_json::to_vec(&ids).unwrap(),
                    )
                    .unwrap();
                } else {
                    // Restarted process: zero duplicate toasts for existing 3 runs.
                    app.update(&mut vcx, |app, cx| {
                        app.load_account_notifications(cx);
                        app.reconcile_notifications(cx);
                    });
                    settle_frames(&mut vcx);
                    assert!(
                        cx.shown_system_notifications().is_empty(),
                        "process restart must emit 0 duplicate OS toasts"
                    );
                    // Now add a 4th distinct run in the restarted process -> strictly 1 toast.
                    let (conv, owner_key, baseline, scope): (
                        String,
                        String,
                        i64,
                        flowy_agent::TurnScope,
                    ) = serde_json::from_slice(
                        &std::fs::read(root.join("restart-meta.json")).unwrap(),
                    )
                    .unwrap();
                    let r4 = app.update(&mut vcx, |app, cx| {
                        app.stop_automation_runtime(cx);
                        let store = AutomationStore::open(
                            &automation_store_path(&root, Some(&acct_a)),
                        )
                        .unwrap();
                        store.bind_host(&owner_key).unwrap();
                        let r4 = save_seeded_run(
                            &store,
                            &owner_key,
                            &conv,
                            &scope,
                            "Batch 4",
                            Action::Reminder {
                                text: "Batch 4".into(),
                            },
                            RunStatus::Succeeded,
                            None,
                            None,
                            baseline + 400,
                        );
                        drop(store);
                        app.start_automation(cx);
                        app.load_account_notifications(cx);
                        r4
                    });
                    settle_frames(&mut vcx);
                    let shown = cx.shown_system_notifications();
                    assert_eq!(shown.len(), 1);
                    assert_eq!(
                        parse_automation_run_tag(shown[0].tag.as_ref()),
                        Some((acct_a, r4.run_id))
                    );
                    std::fs::write(
                        &out_file,
                        serde_json::to_vec(&vec![r4.run_id]).unwrap(),
                    )
                    .unwrap();
                }
                drop(app);
                return;
            }
            other => panic!("unexpected subprocess role: {other}"),
        }
    }

    let root = test_root("p06b-t8b-cross-proc");
    let acct_a = crate::app::verified_account_key(&test_session(1)).unwrap();
    let acct_b = crate::app::verified_account_key(&test_session(2)).unwrap();
    let batch_keys: Vec<String> = (0..6)
        .map(|idx| format!("auto:0193a5b6-7c8d-7e9f-a0b1-00000000000{idx}"))
        .collect();
    std::fs::write(root.join("acct-a.txt"), &acct_a).unwrap();
    std::fs::write(
        root.join("batch-keys.json"),
        serde_json::to_vec(&batch_keys).unwrap(),
    )
    .unwrap();

    // 1. Real two-process concurrent race in alternating order (forward vs reverse).
    let out_fwd = root.join("out-fwd.json");
    let out_rev = root.join("out-rev.json");
    let go_file = root.join("go.gate");
    let exe = std::env::current_exe().unwrap();
    let test_name = "app::notifications::tests::os_toast_tests::p06b_t8b_cross_process_atomic_dedup_restart_and_batch_order";
    let child_fwd = std::process::Command::new(&exe)
        .args(["--exact", test_name, "--test-threads=1"])
        .env(ROLE, "contender-forward")
        .env(ROOT, &root)
        .env(OUT, &out_fwd)
        .env(GO, &go_file)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let child_rev = std::process::Command::new(&exe)
        .args(["--exact", test_name, "--test-threads=1"])
        .env(ROLE, "contender-reverse")
        .env(ROOT, &root)
        .env(OUT, &out_rev)
        .env(GO, &go_file)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();

    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !flowy_core::fs::exists(root.join("ready-contender-forward"))
        .unwrap_or(false)
        || !flowy_core::fs::exists(root.join("ready-contender-reverse"))
            .unwrap_or(false)
    {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for contender processes"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::fs::write(&go_file, b"go").unwrap();
    let fwd_out = child_fwd.wait_with_output().unwrap();
    assert!(
        fwd_out.status.success(),
        "contender-forward failed: stdout={} stderr={}",
        String::from_utf8_lossy(&fwd_out.stdout),
        String::from_utf8_lossy(&fwd_out.stderr)
    );
    let rev_out = child_rev.wait_with_output().unwrap();
    assert!(
        rev_out.status.success(),
        "contender-reverse failed: stdout={} stderr={}",
        String::from_utf8_lossy(&rev_out.stdout),
        String::from_utf8_lossy(&rev_out.stderr)
    );

    let claimed_fwd: Vec<String> =
        serde_json::from_slice(&std::fs::read(&out_fwd).unwrap()).unwrap();
    let claimed_rev: Vec<String> =
        serde_json::from_slice(&std::fs::read(&out_rev).unwrap()).unwrap();
    let set_fwd: HashSet<&String> = claimed_fwd.iter().collect();
    let set_rev: HashSet<&String> = claimed_rev.iter().collect();
    assert!(
        set_fwd.is_disjoint(&set_rev),
        "competing processes must never claim the same key: fwd={claimed_fwd:?} rev={claimed_rev:?}"
    );
    let union: HashSet<&String> = set_fwd.union(&set_rev).copied().collect();
    assert_eq!(
        union.len(),
        batch_keys.len(),
        "all 6 distinct keys must be claimed across competing processes"
    );

    // Account B remains completely isolated on the same store_root.
    assert_eq!(
        ToastLedger::new(root.clone()).claim_batch(
            &acct_b,
            &batch_keys,
            60_000
        ),
        batch_keys
    );

    // 2. Real process restart: 3 runs seeded & toasted in child 1 -> 0 duplicates
    //    on restart in child 2 -> 1 new run toasted in child 2.
    let restart_root = test_root("p06b-t8b-restart");
    let seed_out = restart_root.join("seed-out.json");
    let verify_out = restart_root.join("verify-out.json");
    let seed_status = std::process::Command::new(&exe)
        .args(["--exact", test_name, "--test-threads=1"])
        .env(ROLE, "restart-seed")
        .env(ROOT, &restart_root)
        .env(OUT, &seed_out)
        .env(GO, &go_file)
        .output()
        .unwrap();
    assert!(
        seed_status.status.success(),
        "restart-seed failed: stdout={} stderr={}",
        String::from_utf8_lossy(&seed_status.stdout),
        String::from_utf8_lossy(&seed_status.stderr)
    );
    let verify_status = std::process::Command::new(&exe)
        .args(["--exact", test_name, "--test-threads=1"])
        .env(ROLE, "restart-verify")
        .env(ROOT, &restart_root)
        .env(OUT, &verify_out)
        .env(GO, &go_file)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&restart_root);
    assert!(
        verify_status.status.success(),
        "restart-verify failed: stdout={} stderr={}",
        String::from_utf8_lossy(&verify_status.stdout),
        String::from_utf8_lossy(&verify_status.stderr)
    );
}

#[gpui::test]
fn p06b_joint_shell_toast_click_routes_through_ensure_main_window_without_rerun(
    cx: &TestAppContext,
) {
    let root = test_root("p06b-joint-shell-click");
    let (app, mut vcx, acct_a, dir_a, dir_b) =
        setup_signed_in_app(cx, &root, 1, true);
    cx.update(install_shell);

    let (r1, r2) = app.update(&mut vcx, |app, cx| {
        app.stop_automation_runtime(cx);
        let baseline =
            i64::try_from(app.notifications.inbox_mut().baseline_ms()).unwrap();
        let agent = app.studio.read(cx).agent.clone();
        let conv = agent.create_router_session().unwrap();
        let workspace_a = app.studio.update(cx, |panel, cx| {
            panel.open_session(&conv, cx);
            panel.bind_draft_workspace(&dir_a, cx).unwrap()
        });
        let scope_a = flowy_agent::TurnScope::project(None, workspace_a);
        let owner_key = agent.automation_executor().account_key().unwrap();
        let store =
            AutomationStore::open(&automation_store_path(&root, Some(&acct_a)))
                .unwrap();
        store.bind_host(&owner_key).unwrap();
        let r1 = save_seeded_run(
            &store,
            &owner_key,
            &conv,
            &scope_a,
            "Tray Reminder 1",
            Action::Reminder { text: "R1".into() },
            RunStatus::Succeeded,
            None,
            Some("A-472"),
            baseline + 100,
        );
        let r2 = save_seeded_run(
            &store,
            &owner_key,
            &conv,
            &scope_a,
            "Tray Reminder 2",
            Action::Reminder { text: "R2".into() },
            RunStatus::Succeeded,
            None,
            Some("A-472"),
            baseline + 200,
        );
        drop(store);
        app.open_work_inspector(cx);
        app.studio.update(cx, |panel, cx| {
            let _ = panel.bind_draft_workspace(&dir_b, cx).unwrap();
            panel.fill_prompt("Draft kept across toast wake", cx);
        });
        app.start_automation(cx);
        app.load_account_notifications(cx);
        (r1, r2)
    });
    settle_frames(&mut vcx);

    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 2);
    let r1_tag = format_automation_run_tag(&acct_a, r1.run_id).unwrap();

    // Dismiss action must be ignored.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: r1_tag.clone().into(),
        action_id: Some("dismiss".into()),
    });
    vcx.run_until_parked();
    app.read_with(&vcx, |app, _| {
        assert_eq!(app.section, Section::Studio);
        assert_eq!(app.notifications.unread_count(), 2);
    });

    // Body click -> flowy_shell::ensure_main_window -> NotificationOpened -> open_task_notification.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: r1_tag.into(),
        action_id: None,
    });
    vcx.run_until_parked();
    settle_frames(&mut vcx);

    assert_eq!(
        cx.read(|cx| cx.windows().len()),
        1,
        "toast click must reuse the single main window"
    );
    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.section, Section::Automation);
        let page = app.automation_view.read(cx).test_page().unwrap();
        assert_eq!(page.view, AutomationView::Run(r1.run_id));
        assert_eq!(app.notifications.unread_count(), 1);
        let r2_key =
            NotificationItem::automation_run_key(&r2.run_id.to_string());
        assert!(
            app.notifications
                .items(NotificationTab::All)
                .iter()
                .any(|item| item.event_key == r2_key && !item.read)
        );
        let panel = app.studio.read(cx);
        assert_eq!(
            panel.compiled_draft_submission(cx).text,
            "Draft kept across toast wake"
        );
        let service = app.automations.read(cx).service().unwrap();
        assert_eq!(service.history(r1.automation_id, 5).unwrap().len(), 1);
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn p06b_shell_notify_dispatches_sanitized_task_and_update_toasts(
    cx: &TestAppContext,
) {
    cx.update(|cx| {
        cx.set_app_identity(crate::brand::bundle_id(), crate::brand::product());
        flowy_shell::show_task_notification(
            cx,
            "auto-run:0123456789abcdef:0193a5b6-7c8d-7e9f-a0b1-c2d3e4f56789",
            "Scheduled\r\nreminder",
            "Open\tFlowy\0now.",
            "Open",
        );
        flowy_shell::show_update_notification(
            cx,
            flowy_shell::NotifyKind::Ready,
            "Update ready",
            "Restart Flowy to install.",
            "Open",
        );
    });
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 2);
    assert_eq!(
        shown[0].tag.as_ref(),
        "auto-run:0123456789abcdef:0193a5b6-7c8d-7e9f-a0b1-c2d3e4f56789"
    );
    assert_eq!(shown[0].title.as_ref(), "Scheduled reminder");
    assert_eq!(shown[0].body.as_ref(), "Open Flowy now.");
    assert_eq!(shown[1].tag.as_ref(), "ota-ready");
}
