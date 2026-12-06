use super::*;
use crate::drawer::PreviewBody;
use flowy_agent::{AgentWorkspace, FileEntry};
use gpui::{TestAppContext, VisualTestContext};
use gpui_kit::test::TestQueryExt;
use std::sync::atomic::Ordering;
use std::{cell::RefCell, rc::Rc};

/// Builds a panel inside its own window: `StudioPanel::new` needs the
/// window that owns its deferred work, and the tests only ever read state.
fn open_panel(
    cx: &TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<'_, StudioPanel>) -> StudioPanel,
) -> Entity<StudioPanel> {
    let mut panel = None;
    cx.update(|cx| {
        let slot = &mut panel;
        cx.open_window(gpui::WindowOptions::default(), move |window, cx| {
            let built = cx.new(|cx| build(window, cx));
            *slot = Some(built.clone());
            built
        })
        .expect("the test window opens");
    });
    panel.expect("the panel was built with its window")
}

/// The prompt text the user sees: queued programmatic text wins over the
/// editor state, which only receives it at the top of `render`.
fn visible_prompt(panel: &StudioPanel, cx: &gpui::App) -> String {
    match panel.prompt_pending.as_deref() {
        Some(pending) => pending.to_owned(),
        None => panel.prompt.read(cx).value().to_string(),
    }
}

fn submission_panel(
    cx: &mut TestAppContext,
    tag: &str,
) -> (Entity<StudioPanel>, PathBuf) {
    let root = crate::test_support::temp_test_path(&format!(
        "flowy-studio-submit-{tag}"
    ));
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        cx.notify();
    });
    (panel, root)
}

#[gpui::test]
fn repeated_send_while_submitting_persists_one_user_message(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "duplicate");
    panel.update(cx, |panel, cx| {
        panel.fill_prompt("one request", cx);
        panel.send_prompt(cx);
        let id = panel.submission;
        panel.send_prompt(cx);
        assert_eq!(panel.submission, id);
        assert!(panel.submission_pending);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        assert!(!panel.submission_pending);
        assert_eq!(panel.prompt.read(cx).value(), "");
        assert_eq!(
            panel
                .agent
                .chat_history()
                .rows
                .iter()
                .filter(|row| matches!(row, flowy_agent::ChatLine::User { .. }))
                .count(),
            1
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn a_busy_submission_shows_up_in_the_pending_strip(cx: &mut TestAppContext) {
    let (panel, root) = submission_panel(cx, "pending-strip");
    panel.update(cx, |panel, cx| {
        let id = panel.agent.create_router_session().unwrap();
        panel.open_session(&id, cx);
        panel.status = flowy_agent::TurnStatus::Running;
        panel.catalog_loading = true;
        panel.refresh_working(cx);
        assert_eq!(panel.pending_receipts.len(), 0);

        panel.fill_prompt("queued while the turn runs", cx);
        panel.send_prompt(cx);

        // The strip is rendered from this field, so a non-empty field is
        // what "the user can find it" means at the UI layer.
        assert_eq!(panel.pending_receipts.len(), 1);
        assert_eq!(
            panel.pending_receipts[0].text,
            "queued while the turn runs"
        );
        // The old lie is gone: no "added to this session's task list"
        // notice is raised for a list that is now real.
        assert_eq!(panel.notice, None);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn a_restarted_panel_rebuilds_the_pending_strip_from_the_journal(
    cx: &mut TestAppContext,
) {
    // First run: accept while cold-start catalog loading.
    let (panel, root) = submission_panel(cx, "pending-restart");
    let first_id = panel.update(cx, |panel, cx| {
        let id = panel.agent.create_router_session().unwrap();
        panel.open_session(&id, cx);
        panel.status = flowy_agent::TurnStatus::Running;
        panel.catalog_loading = true;
        panel.refresh_working(cx);
        panel.fill_prompt("survive the restart", cx);
        panel.send_prompt(cx);
        panel.pending_receipts[0].id.clone()
    });
    drop(panel);

    // Second run over the same store root: the constructor reads the
    // journal, so the strip is populated before anything is submitted.
    let reopened = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.read_entity(&reopened, |panel, _cx| {
        assert_eq!(
            panel.pending_receipts.len(),
            1,
            "a restart must still show what was accepted"
        );
        assert_eq!(panel.pending_receipts[0].id, first_id);
    });

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn a_restarted_panel_drains_the_queued_receipt_without_another_submit(
    cx: &mut TestAppContext,
) {
    // First run: accept while deferred, then die with the receipt still queued.
    let (panel, root) = submission_panel(cx, "restart-drain");
    let receipt_id = panel.update(cx, |panel, cx| {
        let id = panel.agent.create_router_session().unwrap();
        panel.open_session(&id, cx);
        panel.status = flowy_agent::TurnStatus::Running;
        panel.catalog_loading = true;
        panel.refresh_working(cx);
        panel.fill_prompt("drain me after restart", cx);
        panel.send_prompt(cx);
        panel.pending_receipts[0].id.clone()
    });
    drop(panel);

    // Second run: nothing is submitted; startup alone must claim it.
    let reopened = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    // Deliver the startup event the way the pump would after the agent
    // reports readiness; the panel must claim the waiting receipt itself.
    reopened.update(cx, |panel, cx| {
        panel.process_agent_updates(
            vec![flowy_agent::AgentUpdate::Initialized],
            cx,
        );
    });
    let queued = flowy_agent::AcceptanceQueue::new(root.clone())
        .all()
        .expect("acceptance journal readable");
    let receipt = queued
        .iter()
        .find(|receipt| receipt.id == receipt_id)
        .expect("the queued receipt is still on disk");
    assert!(
        receipt.taken_at_ms.is_some(),
        "startup must claim the queued receipt without a second submit"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn a_manual_submit_keeps_the_queue_waiting(cx: &mut TestAppContext) {
    let (panel, root) = submission_panel(cx, "drain-guard");
    let receipt_id = panel.update(cx, |panel, cx| {
        let id = panel.agent.create_router_session().unwrap();
        panel.open_session(&id, cx);
        panel.status = flowy_agent::TurnStatus::Running;
        panel.catalog_loading = true;
        panel.refresh_working(cx);
        panel.fill_prompt("wait for the submit", cx);
        panel.send_prompt(cx);
        let receipt_id = panel.pending_receipts[0].id.clone();
        panel.catalog_loading = false;
        panel.initialized = true;
        panel.submission_pending = true;
        panel.refresh_pending_receipts(cx);
        receipt_id
    });
    let queued = flowy_agent::AcceptanceQueue::new(root.clone())
        .all()
        .expect("acceptance journal readable");
    let receipt = queued
        .iter()
        .find(|receipt| receipt.id == receipt_id)
        .expect("the queued receipt is still on disk");
    assert!(
        receipt.taken_at_ms.is_none(),
        "a manual submit must not be interleaved with a queued receipt"
    );

    panel.update(cx, |panel, cx| {
        panel.submission_pending = false;
        panel.status = flowy_agent::TurnStatus::Idle;
        panel.refresh_pending_receipts(cx);
    });
    let queued = flowy_agent::AcceptanceQueue::new(root.clone())
        .all()
        .expect("acceptance journal readable");
    let receipt = queued
        .iter()
        .find(|receipt| receipt.id == receipt_id)
        .expect("the queued receipt is still on disk");
    assert!(
        receipt.taken_at_ms.is_some(),
        "once idle the queued receipt starts"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn a_queued_receipt_names_the_session_it_belongs_to(cx: &mut TestAppContext) {
    let (panel, root) = submission_panel(cx, "pending-owner");
    panel.update(cx, |panel, cx| {
        let first = panel.agent.create_router_session().unwrap();
        panel.open_session(&first, cx);
        panel.status = flowy_agent::TurnStatus::Running;
        panel.catalog_loading = true;
        panel.refresh_working(cx);
        panel.fill_prompt("stay in this session", cx);
        panel.send_prompt(cx);
        let receipt = panel.pending_receipts[0].clone();
        assert_eq!(panel.receipt_owner(&receipt), panel.t("chat.pending_here"));

        // A receipt from another session is labelled by that session, not
        // by whichever one happens to be active now.
        let mut foreign = receipt;
        foreign.session_hint = Some("ss-other".to_owned());
        let owner = panel.receipt_owner(&foreign);
        assert_eq!(owner, panel.t("chat.bg_tasks_other_chats"));
        assert!(!owner.contains("ss-other"));
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn sending_while_running_is_accepted_into_the_durable_queue(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "busy-accept");
    panel.update(cx, |panel, cx| {
        let id = panel.agent.create_router_session().unwrap();
        panel.open_session(&id, cx);
        // Deferred cold-start acceptance: must be accepted durably, not dropped.
        panel.status = flowy_agent::TurnStatus::Running;
        panel.catalog_loading = true;
        panel.refresh_working(cx);

        panel.fill_prompt("second prompt while the first turn runs", cx);
        panel.send_prompt(cx);
    });

    // The submission must be durable, not just remembered.
    let pending = flowy_agent::AcceptanceQueue::new(root.clone())
        .pending()
        .expect("acceptance queue readable");
    assert_eq!(
        pending.len(),
        1,
        "busy submit must be accepted, not dropped"
    );
    assert_eq!(pending[0].text, "second prompt while the first turn runs");
    assert!(pending[0].taken_at_ms.is_none(), "nothing ran it yet");

    // The draft is handed over to the queue, so the composer is clear and
    // the user can keep typing.
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(panel.prompt.read(cx).value(), "");
    });

    // Reopening the client is a fresh queue handle over the same root:
    // no in-memory state is shared, only the receipt file.
    let reopened = flowy_agent::AcceptanceQueue::new(root.clone())
        .pending()
        .expect("reopened queue readable");
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].id, pending[0].id);

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn an_accepted_receipt_is_drained_when_the_turn_finishes(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "accepted-drain");
    panel.update(cx, |panel, cx| {
        let id = panel.agent.create_router_session().unwrap();
        panel.open_session(&id, cx);
        panel.status = flowy_agent::TurnStatus::Running;
        panel.catalog_loading = true;
        panel.refresh_working(cx);
        panel.fill_prompt("queued work", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.pending_receipts.len(), 1);
        let receipt_id = panel.pending_receipts[0].id.clone();
        panel.catalog_loading = false;

        // The running turn ends: the refresh drains the receipt and starts
        // it in its hinted session.
        panel.refresh_chat(cx);
        assert!(
            panel.agent.has_active_claim()
                || panel.agent.receipt_state(&receipt_id)
                    == Some(flowy_agent::ReceiptState::Completed),
            "receipt should be running or already completed"
        );
        assert_eq!(panel.pending_receipts.len(), 0);

        let mut settled = !panel.agent.has_active_claim()
            && panel.agent.receipt_state(&receipt_id)
                == Some(flowy_agent::ReceiptState::Completed);
        for _ in 0..1000 {
            if !panel.agent.turn_status().is_busy() {
                panel.refresh_chat(cx);
                settled = !panel.agent.has_active_claim()
                    && panel.agent.receipt_state(&receipt_id)
                        == Some(flowy_agent::ReceiptState::Completed);
                if settled {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panel.refresh_chat(cx);
        assert!(
            settled
                && !panel.agent.turn_status().is_busy()
                && !panel.agent.has_active_claim()
                && panel.agent.receipt_state(&receipt_id)
                    == Some(flowy_agent::ReceiptState::Completed),
            "accepted receipt did not settle within 10s (busy={}, active_claim={}, status={:?}, pending={})",
            panel.agent.turn_status().is_busy(),
            panel.agent.has_active_claim(),
            panel.status,
            panel.pending_receipts.len(),
        );
        assert_eq!(panel.pending_receipts.len(), 0);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn retrying_delivery_shows_saving_state_and_blocks_reentry(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "retry-delivery");
    panel.update(cx, |panel, cx| {
        let id = panel.agent.create_home_session().unwrap();
        panel.open_session(&id, cx);
        panel.status = flowy_agent::TurnStatus::DeliveryFailed;
        panel.retrying_delivery = Some(id.clone());
        panel.refresh_working(cx);

        let label = panel.working.read(cx).label_for_test().to_owned();
        assert_eq!(label, panel.t("chat.status_saving_files"));
        assert!(!panel.working.read(cx).retry_enabled());

        // A second activation while the background retry is in flight is
        // ignored instead of queueing another job behind the dispatcher.
        panel.retry_delivery(cx);
        assert_eq!(panel.retrying_delivery.as_deref(), Some(id.as_str()));
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn failed_background_submission_keeps_draft_and_retry_identity(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "failure");
    let id = panel.update(cx, |panel, cx| {
        panel
            .agent
            .set_workspace_for_new_sessions(Some(AgentWorkspace {
                project_id: "unavailable".into(),
                root: root.join("missing-project"),
            }));
        panel.fill_prompt("keep for retry", cx);
        panel.send_prompt(cx);
        panel.submission.unwrap()
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert_eq!(panel.prompt.read(cx).value(), "keep for retry");
        assert_eq!(panel.submission, Some(id));
        assert!(!panel.agent.has_messages());
        assert_eq!(panel.notice, Some("project.folder_unavailable"));
        panel.send_prompt(cx);
        assert_eq!(panel.submission, Some(id));
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(panel.prompt.read(cx).value(), "keep for retry");
        assert_eq!(panel.submission, Some(id));
        assert!(!panel.submission_pending);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn late_submission_does_not_clear_new_draft_or_change_selected_session(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "navigation");
    let next = panel.update(cx, |panel, cx| {
        let first = panel.agent.create_router_session().unwrap();
        let next = panel.agent.create_router_session().unwrap();
        panel.open_session(&first, cx);
        panel.fill_prompt("request for first", cx);
        panel.send_prompt(cx);
        panel.open_session(&next, cx);
        panel.fill_prompt("new session draft", cx);
        next
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(next.as_str())
        );
        assert_eq!(panel.prompt.read(cx).value(), "new session draft");
        assert!(!panel.agent.has_messages());
        assert_eq!(panel.surface, StudioSurface::Home);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn background_initialized_event_keeps_home_and_preserves_unsent_draft(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-init");
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    std::fs::write(root.join("sessions/index.json"), r#"{"active":"restored","sessions":[{"id":"restored","title":"Saved conversation","updated_at":1,"lines":[{"kind":"user","text":"original request"},{"kind":"assistant","text":"Saved answer"}],"status":{"kind":"completed"},"origin":{"kind":"home"}}]}"#).unwrap();
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new_background(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    let agent = cx.read_entity(&panel, |panel, _| panel.agent.clone());
    // The loader is a real worker thread (SQLite + official skill seeding),
    // so yielding the test thread lets it finish without advancing the GPUI
    // timer pump or fabricating events. Allow generous wall-clock headroom
    // for parallel NTFS/SQLite contention on Windows CI runners.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut updates = Vec::new();
    loop {
        updates.extend(agent.drain_updates());
        if !agent.is_initializing()
            && updates.iter().any(|update| {
                matches!(update, flowy_agent::AgentUpdate::Initialized)
            })
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background session initialization did not finish in time (initializing={}, updates={updates:?})",
            agent.is_initializing(),
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        updates.iter().any(|update| matches!(
            update,
            flowy_agent::AgentUpdate::Initialized
        ))
    );
    panel.update(cx, |panel, cx| {
        panel.surface = StudioSurface::Home;
        panel.fill_prompt("keep this draft", cx);
        panel.process_agent_updates(updates, cx);
        assert_eq!(panel.notice, None);
        // Launching must not dive back into the last conversation just
        // because it still has history; the user asked for Home first.
        assert_eq!(panel.surface, StudioSurface::Home);
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("restored"));
        // Programmatic fills are applied at the top of `render`; the test
        // reads the queued draft instead of driving a frame.
        assert_eq!(visible_prompt(panel, cx), "keep this draft");
        let history = panel.agent.chat_history();
        assert_eq!(history.rows.len(), 2);
        assert!(matches!(&history.rows[0], flowy_agent::ChatLine::User { text, .. } if text == "original request"));
    });
    drop(panel);
    drop(agent);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn startup_home_with_existing_history_protects_early_draft_bind_and_caches_missing_workspace(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-init-bind");
    let missing_dir = root.join("deleted-workspace");
    let fresh_dir = root.join("fresh-workspace");
    std::fs::create_dir_all(root.join("sessions")).unwrap();
    std::fs::create_dir_all(&fresh_dir).unwrap();
    std::fs::write(
        root.join("sessions/index.json"),
        serde_json::json!({
            "active": "restored",
            "sessions": [{
                "id": "restored",
                "title": "Old bound task",
                "updated_at": 1,
                "lines": [
                    {"kind": "user", "text": "old request"},
                    {"kind": "assistant", "text": "old answer"}
                ],
                "status": {"kind": "completed"},
                "origin": {"kind": "project"},
                "workspace": {"root": missing_dir}
            }]
        })
        .to_string(),
    )
    .unwrap();

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new_background(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    // Clean Startup Home must not flash a stale warning for an unopened
    // session's deleted workspace.
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.surface, StudioSurface::Home);
        assert_eq!(panel.notice, None);
    });

    // Bind a fresh draft workspace BEFORE background `Initialized` is applied.
    let bound = panel
        .update(cx, |panel, cx| panel.bind_draft_workspace(&fresh_dir, cx))
        .unwrap();

    let agent = cx.read_entity(&panel, |panel, _| panel.agent.clone());
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut updates = Vec::new();
    loop {
        updates.extend(agent.drain_updates());
        if !agent.is_initializing()
            && updates.iter().any(|update| {
                matches!(update, flowy_agent::AgentUpdate::Initialized)
            })
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background session initialization did not finish in time"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    panel.update(cx, |panel, cx| {
        panel.process_agent_updates(updates, cx);
        assert_eq!(panel.surface, StudioSurface::Home);
        assert_eq!(panel.notice, None);
        assert!(
            panel.agent.active_session_id().is_none(),
            "Initialized must not let restored session hijack an early bound draft"
        );
        assert_eq!(panel.draft_workspace.as_deref(), Some(bound.as_path()));
        assert_eq!(
            panel.agent.active_workspace(),
            Some(flowy_agent::AgentWorkspace::for_root(bound.clone()))
        );

        // Opening the old session updates cached availability without render I/O.
        panel.open_session("restored", cx);
        assert!(!panel.is_bound_workspace_available(&missing_dir));
    });

    drop(panel);
    drop(agent);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn binding_a_draft_workspace_persists_recent_list_and_binds_new_sessions(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-workspace");
    let folder = root.join("workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    let bound_root = panel
        .update(cx, |panel, cx| panel.bind_draft_workspace(&folder, cx))
        .unwrap();
    let saved = crate::workspaces::load(&root).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].root, bound_root);
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.draft_workspace.as_deref(),
            Some(bound_root.as_path())
        );
        assert_eq!(
            panel.agent.active_workspace(),
            Some(flowy_agent::AgentWorkspace::for_root(bound_root.clone()))
        );
    });

    let session = cx
        .read_entity(&panel, |panel, _| panel.agent.create_session().unwrap());
    panel.update(cx, |panel, cx| panel.open_session(&session, cx));
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.draft_workspace.is_none());
        assert_eq!(
            panel.agent.active_bound_workspace().as_deref(),
            Some(bound_root.as_path())
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn persisted_error_is_visible_on_the_first_frame(cx: &TestAppContext) {
    let root = crate::test_support::temp_test_path("flowy-studio-working");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    // The agent boots from its structured index, the panel projection from
    // the UI index; both must agree that the active session ended in error.
    std::fs::write(
        sessions.join("history.json"),
        r#"{"active":"s1","sessions":[{"id":"s1","status":{"kind":"error","message":"chat.status_error"}}]}"#,
    )
    .unwrap();
    std::fs::write(
        sessions.join("index.json"),
        r#"{"active":"s1","sessions":[{"id":"s1","title":"t","updated_at":1,"titled":true,"lines":[],"status":{"kind":"error","message":"chat.status_error"}}]}"#,
    )
    .unwrap();
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(
            panel.status,
            flowy_agent::TurnStatus::Error {
                message: "chat.status_error".into(),
            }
        );
        let working = panel.working.read(cx);
        assert!(working.is_visible());
        assert!(working.is_error());
        let expected = panel.i18n.t("chat.status_error");
        assert_ne!(expected, "chat.status_error");
        assert_eq!(working.label(), expected);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn chat_surface_enter_submits_through_the_chat_composer(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-chat-enter");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.update(|window, cx| {
        // The composer's editor advertises the `Input` key context, the
        // same one the app binds its submit chord against.
        cx.bind_keys([gpui::KeyBinding::new(
            "enter",
            crate::SubmitComposer,
            Some("Input"),
        )]);
        panel.update(cx, |panel, cx| {
            panel.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "mock-model".into(),
                name: "Mock model".into(),
                ..Default::default()
            }]);
            panel.cloud_ready = true;
            panel.set_surface(StudioSurface::Chat, cx);
            panel.fill_prompt("hello", cx);
        });
        use gpui::Focusable;
        let handle = panel.read(cx).prompt.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        // Submitting queues the cleared draft for the next render.
        assert_eq!(visible_prompt(panel, cx), "");
        assert!(panel.agent.has_messages());
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn enter_submits_the_draft_and_shift_enter_inserts_a_newline(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-enter");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    cx.update(|window, cx| {
        // The app installs these in `flowy_app::app::run`; a studio-only
        // test has to install the same bindings to exercise the handler.
        cx.bind_keys([
            gpui::KeyBinding::new(
                "enter",
                crate::SubmitComposer,
                Some("Input"),
            ),
            gpui::KeyBinding::new(
                "shift-enter",
                gpui_kit::base::input::Enter {
                    secondary: false,
                    shift: true,
                },
                Some("Input"),
            ),
        ]);
        panel.update(cx, |panel, cx| {
            panel.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "mock-model".into(),
                name: "Mock model".into(),
                ..Default::default()
            }]);
            panel.cloud_ready = true;
            panel.fill_prompt("hello", cx);
        });
        use gpui::Focusable;
        let handle = panel.read(cx).prompt.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    // Home surface: Shift+Enter inserts a newline, Enter submits.
    cx.simulate_keystrokes("shift-enter");
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(visible_prompt(panel, cx), "hello\n");
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        // Submitting queues the cleared draft for the next render.
        assert_eq!(visible_prompt(panel, cx), "");
        assert!(panel.agent.has_messages());
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_turn_keeps_the_working_line_visible() {
    use flowy_agent::TurnStatus;

    assert!(working_line_visible(&TurnStatus::Running));
    assert!(working_line_visible(&TurnStatus::Stopping));
    assert!(working_line_visible(&TurnStatus::WaitingForUser));
    assert!(working_line_visible(&TurnStatus::Error {
        message: "chat.status_error".into(),
    }));
    assert!(working_line_visible(&TurnStatus::DeliveryFailed));
    assert!(!working_line_visible(&TurnStatus::Idle));
    assert!(!working_line_visible(&TurnStatus::Completed));
    assert!(!working_line_visible(&TurnStatus::Stopped));
}

#[gpui::test]
fn background_session_updates_do_not_change_selected_surface(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-navigation");
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    let notices = Rc::new(RefCell::new(Vec::new()));
    let subscription = cx.update(|cx| {
        cx.subscribe(&panel, {
            let notices = notices.clone();
            move |_, event: &StudioEvent, _| {
                if let StudioEvent::Notice(notice) = event {
                    notices.borrow_mut().push(*notice);
                }
            }
        })
    });
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            panel.catalog.replace(vec![flowy_agent::CatalogModel {
                id: "test-model".into(),
                name: "Test model".into(),
                ..Default::default()
            }]);
            panel.cloud_ready = true;
            panel.fill_prompt("hello", cx);
            panel.send_prompt(cx);
            assert!(panel.submission_pending);
            panel.set_surface(StudioSurface::Automation, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            let updates = panel.agent.drain_updates();
            panel.process_agent_updates(updates, cx);
            assert_eq!(panel.surface, StudioSurface::Automation);
            panel.process_agent_updates(
                vec![flowy_agent::AgentUpdate::StorageError],
                cx,
            );
            assert_eq!(panel.notice, Some("notice.session_storage_failed"));
            assert_eq!(panel.surface, StudioSurface::Automation);
        });
    });
    cx.update(|cx| panel.update(cx, StudioPanel::new_task));
    assert_eq!(notices.borrow().last(), Some(&None));
    drop(subscription);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
#[gpui::test]
fn theme_changes_preserve_draft_and_do_not_leak_between_panels(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-theme");
    let (first_ui, second_ui, theme) = cx.update(|cx| {
        let first_ui =
            UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let second_ui =
            UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let theme = first_ui.theme.clone();
        (first_ui, second_ui, theme)
    });
    let panel_config =
        |root: &PathBuf| crate::test_support::test_studio_config(root.clone());
    let first = open_panel(cx, {
        let config = panel_config(&root);
        move |window, cx| StudioPanel::new(config, first_ui, window, cx)
    });
    let second = open_panel(cx, {
        let config = panel_config(&root);
        move |window, cx| StudioPanel::new(config, second_ui, window, cx)
    });
    cx.update(|cx| {
        first.update(cx, |panel, cx| {
            panel.fill_prompt("preserve draft", cx);
        });
    });
    cx.update(|cx| {
        theme.update(cx, |theme, cx| {
            theme.update(
                flowy_ui::ThemeOptions {
                    mode: flowy_ui::ThemeMode::Dark,
                    ..flowy_ui::ThemeOptions::default()
                },
                false,
                cx,
            );
        });
    });
    cx.update(|cx| {
        assert!(first.read(cx).theme.dark);
        assert!(!second.read(cx).theme.dark);
        assert_eq!(first.read(cx).prompt.read(cx).value(), "preserve draft");
    });
    drop(first);
    drop(second);
    drop(theme);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn catalog_loading_holds_queued_receipts_and_queues_new_prompts(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-catalog-gate");
    flowy_agent::AcceptanceQueue::new(root.clone())
        .accept(None, "persisted before restart", 1)
        .unwrap();
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                llm: LlmConfig {
                    api_key: None,
                    base_url: String::new(),
                    model: String::new(),
                    provider: "flowy".into(),
                    ..LlmConfig::default()
                },
                ..crate::test_support::test_studio_config(root.clone())
            },
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.process_agent_updates(
            vec![flowy_agent::AgentUpdate::Initialized],
            cx,
        );
        assert_eq!(
            panel.pending_receipts.len(),
            1,
            "startup before catalog arrives must not drain into echo"
        );
        assert!(!panel.agent.has_active_claim());

        // Typing and sending while catalog is loading accepts into the
        // durable queue instead of failing with notice.agent_failed.
        panel.fill_prompt("typed while catalog loads", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, None);
        assert_eq!(panel.pending_receipts.len(), 2);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn switching_to_home_neither_settles_a_running_claim_nor_binds_home(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "claim-isolation");
    panel.update(cx, |panel, cx| {
        let hinted = panel.agent.create_home_session().unwrap();
        panel.open_session(&hinted, cx);
        let receipt = panel
            .agent
            .accept_deferred("finish in hinted session")
            .unwrap();

        // User goes back to a blank Home screen before the receipt drains.
        panel.new_task(cx);
        assert_eq!(panel.surface, StudioSurface::Home);
        assert_eq!(panel.agent.active_session_id(), None);

        panel.initialized = true;
        panel.refresh_pending_receipts(cx);
        // The echo turn can finish before `refresh_chat` re-checks the settled
        // claim, so the claim may already be finished here.
        assert!(
            panel.agent.has_active_claim()
                || panel.agent.receipt_state(&receipt.id)
                    == Some(flowy_agent::ReceiptState::Completed),
            "receipt should be running or already completed"
        );
        assert_eq!(
            panel.agent.active_session_id(),
            None,
            "background drain must not bind a blank Home screen to the old session"
        );

        // Wait for the background turn to finish, then verify the claim settles.
        for _ in 0..200 {
            if panel
                .agent
                .claimed_session_status()
                .is_none_or(|status| !status.is_busy())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panel.refresh_pending_receipts(cx);
        assert!(!panel.agent.has_active_claim());
        assert_eq!(panel.pending_receipts.len(), 0);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn override_delivery_writes_audit_chain_and_persists_badge_across_reopen(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "override-persist");
    let (session_id, report_id) = panel.update(cx, |panel, cx| {
        let session_id = panel.agent.create_home_session().unwrap();
        panel.open_session(&session_id, cx);
        let workspace =
            root.join("sessions").join("workspaces").join(&session_id);
        let output_dir = workspace.join("outputs/submission-override-test");
        std::fs::create_dir_all(&output_dir).unwrap();
        let deck = output_dir.join("deck.pptx");
        std::fs::write(
            &deck,
            include_bytes!("../../examples/fixtures/preview/sample.pptx"),
        )
        .unwrap();

        let gate =
            flowy_agent::delivery::DeliveryStore::new(root.join("delivery"));
        let report = gate
            .record_report(
                &deck,
                vec![flowy_agent::delivery::Issue {
                    code: "VALUE_MISMATCH".into(),
                    field: "S0-title".into(),
                }],
                100,
            )
            .unwrap();
        assert!(!report.ok);

        panel.confirm_override_for_session(
            &session_id,
            &report.id,
            "outputs/submission-override-test/deck.pptx",
            cx,
        );
        (session_id, report.id)
    });
    let _ = report_id;
    cx.run_until_parked();
    let artifact_id = panel.read_with(cx, |panel, _| {
        assert_eq!(panel.notice, None);
        panel
            .agent
            .chat_history()
            .rows
            .iter()
            .find_map(|line| {
                if let flowy_agent::ChatLine::Artifact { artifact_id } = line {
                    Some(artifact_id.clone())
                } else {
                    None
                }
            })
            .expect("override delivery appends artifact card")
    });

    let events =
        std::fs::read_to_string(root.join("delivery/events.jsonl")).unwrap();
    let blocked_pos = events.find("deliver_blocked").expect("blocked event");
    let override_pos = events.find("deliver_override").expect("override event");
    let deliver_pos = events.find("\"deliver\"").expect("deliver event");
    assert!(blocked_pos < override_pos && override_pos < deliver_pos);

    drop(panel);

    // Reopen over the same root and confirm both the artifact record and
    // the override marker survive restart.
    let reopened = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    reopened.update(cx, |panel, cx| {
        panel.open_session(&session_id, cx);
        let store = panel.agent.artifact_store().unwrap();
        let record = store.get(&artifact_id).unwrap().unwrap();
        assert!(
            panel
                .agent
                .artifact_was_overridden(&record.manifest.receipt.sha256),
            "permanent override mark must survive panel reopen"
        );
        assert!(panel.agent.chat_history().rows.iter().any(|line| {
            matches!(line, flowy_agent::ChatLine::Artifact { artifact_id: id } if id == &artifact_id)
        }));
    });
    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dead_receipt_lifecycle_surfaces_notice_and_syncs_visible_receipts(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "dead-receipt-state");
    panel.update(cx, |panel, cx| {
        panel.process_agent_updates(
            vec![flowy_agent::AgentUpdate::Receipt {
                id: "rcpt-dead-1".into(),
                state: ReceiptState::Dead,
            }],
            cx,
        );
        assert_eq!(panel.notice, Some("notice.receipt_gave_up"));
        assert_eq!(panel.visible_receipts, panel.agent.visible_acceptances());

        panel.process_agent_updates(
            vec![flowy_agent::AgentUpdate::Receipt {
                id: "rcpt-q-1".into(),
                state: ReceiptState::Quarantined,
            }],
            cx,
        );
        assert_eq!(panel.notice, Some("notice.receipt_quarantined"));
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn autonomous_drain_apply_config_and_notify_cloud_ready_syncs_queue(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-auto-cloud");
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                llm: LlmConfig {
                    api_key: None,
                    base_url: String::new(),
                    model: String::new(),
                    provider: "flowy".into(),
                    ..LlmConfig::default()
                },
                ..crate::test_support::test_studio_config(root.clone())
            },
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        panel.agent.set_autonomous_drain(true);
        let receipt = panel
            .agent
            .accept_deferred("wake after cloud ready")
            .expect("accepted");
        assert_eq!(panel.agent.pending_acceptances().len(), 1);
        // Kernel 65772f857 wakes autonomous drain inside `apply_config`
        // once the config becomes runnable; `notify_cloud_ready` only
        // syncs visible receipts and rebuilds the board snapshot.
        panel
            .agent
            .apply_config(LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: String::new(),
                ..LlmConfig::default()
            })
            .expect("apply runnable config");
        panel.notify_cloud_ready(cx);
        assert!(panel.agent.autonomous_drain());
        let _ = receipt;
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn prepare_for_sign_out_cancels_queued_receipts_and_invalidates_submission(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "signout-cancel");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_check = stop.clone();
    panel.update(cx, |panel, cx| {
        let receipt = panel
            .agent
            .accept_deferred("queued before sign-out")
            .expect("accept deferred");
        panel.sync_receipts();
        assert_eq!(panel.visible_receipts.len(), 1);
        panel.submission_pending = true;
        panel.submission = Some(42);
        panel.submission_stop = Some(stop);
        panel.retrying_receipts.insert(receipt.id);
        panel.cached_trace = Some(("s1".into(), Vec::new()));

        panel.prepare_for_sign_out(
            LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: "flowy".into(),
                ..LlmConfig::default()
            },
            cx,
        );

        assert!(stop_check.load(Ordering::Acquire));
        assert!(!panel.submission_pending);
        assert!(panel.submission.is_none());
        assert!(!panel.cloud_ready);
        assert!(!panel.catalog_loading);
        assert!(!panel.can_submit_prompt());
        assert_eq!(panel.retrying_receipts.len(), 0);
        assert!(panel.cached_trace.is_none());
        assert_eq!(panel.visible_receipts.len(), 0);
        assert_eq!(panel.agent.pending_acceptances().len(), 0);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn bind_default_workspace_preserves_prompt_draft(cx: &mut TestAppContext) {
    let (panel, root) = submission_panel(cx, "bind-default-workspace");
    let project_dir = root.join("alpha-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    panel.update(cx, |panel, cx| {
        panel.fill_prompt("draft must survive workspace bind", cx);
        panel
            .bind_draft_workspace(&project_dir, cx)
            .expect("bind draft workspace");
        assert!(panel.draft_workspace.is_some());
        assert_eq!(
            visible_prompt(panel, cx),
            "draft must survive workspace bind"
        );

        panel.fill_prompt("draft must survive workspace unbind", cx);
        panel.bind_default_workspace(cx);

        assert!(panel.draft_workspace.is_none());
        assert!(panel.agent.active_workspace().is_none());
        assert_eq!(
            visible_prompt(panel, cx),
            "draft must survive workspace unbind"
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn cloud_ready_gate_blocks_when_offline_and_allows_during_catalog_loading(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "cloud-gate");
    panel.update(cx, |panel, _cx| {
        panel
            .agent
            .apply_config(LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: "flowy".into(),
                ..LlmConfig::default()
            })
            .unwrap();
        panel.cloud_ready = false;
        panel.catalog_loading = false;
        assert!(!panel.can_submit_prompt());

        panel.catalog_loading = true;
        assert!(panel.can_submit_prompt());

        panel.catalog_loading = false;
        panel.cloud_ready = true;
        assert!(panel.can_submit_prompt());
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn active_popover_enforces_mutual_exclusion_and_overlay_dismissal(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "popover-seam");
    panel.update(cx, |panel, cx| {
        assert_eq!(panel.active_popup_scope(), None);

        panel.toggle_popover(ActivePopover::EnvStatus);
        assert_eq!(panel.active_popup_scope(), Some("env-status-popover"));

        // Opening the unified `+` menu automatically replaces EnvStatus.
        panel.toggle_popover(ActivePopover::AddMenu);
        assert_eq!(panel.active_popup_scope(), Some("composer-add-menu"));
        assert!(panel.is_add_menu_open());

        // Opening the composer model menu replaces AddMenu (never two popovers).
        panel.toggle_popover(ActivePopover::ModelMenu);
        assert_eq!(panel.active_popup_scope(), Some("model-list"));
        assert!(panel.is_model_menu_open());
        assert!(!panel.is_add_menu_open());

        // Same popover toggles closed.
        panel.toggle_popover(ActivePopover::ModelMenu);
        assert_eq!(panel.active_popup_scope(), None);

        // Overlay dismissal only closes matching scope and also handles Flow Modal.
        panel.toggle_popover(ActivePopover::BgTasks);
        assert!(!panel.dismiss_overlay("model-list", cx));
        assert_eq!(panel.active_popup_scope(), Some("bg-tasks-popover"));
        assert!(panel.dismiss_overlay("bg-tasks-popover", cx));
        assert_eq!(panel.active_popup_scope(), None);

        // Opening a missing session falls back cleanly to Global scope without ghost drawer.
        panel.enter_board_session("s-missing".into(), cx);
        assert_eq!(panel.board_state.selected_session_id(), None);
        assert!(!panel.has_board_drawer());

        // A resolvable session enters single-session scope cleanly and scope menu dismisses via overlay scope.
        panel.surface = StudioSurface::Board;
        panel.board_state.board_width_px = 680.0;
        panel
            .board_snapshot
            .sessions
            .push(crate::ports::SessionBoardGroup {
                session_id: "s-demo".into(),
                title: "Demo".into(),
                workspace_name: None,
                workspace_display: String::new(),
                updated_at: 0,
                pinned: false,
                archived: false,
                preview: None,
                assistant_summary: None,
                branches: vec![crate::ports::WorkBranchSummary {
                    id: "b-demo".into(),
                    owner_session_id: None,
                    skill_label: crate::ports::SkillLabel::Key(
                        "board.skill_work",
                    ),
                    phase: crate::ports::BranchPhase::Idle,
                    deliverable_name: "Demo".into(),
                    deliverable_path: None,
                    format: crate::ports::DeliverableFormat::Other,
                    is_workspace_change: false,
                    progress_pct: 100.0,
                    detail: String::new(),
                    work_progress: None,
                }],
                workspace_changes: Vec::new(),
                child_workers: Vec::new(),
                total_branch_count: 1,
                total_file_count: 0,
                session_contract: None,
                has_blocker: false,
                has_delivered: false,
                is_running: false,
                is_active: false,
                group_kpi: crate::ports::BoardKpiSummary::default(),
                ..crate::ports::SessionBoardGroup::default()
            });
        panel.enter_board_session("s-demo".into(), cx);
        assert_eq!(panel.board_state.selected_session_id(), Some("s-demo"));
        assert!(!panel.has_board_drawer());
        panel.toggle_popover(ActivePopover::BoardScope);
        assert_eq!(panel.active_popup_scope(), Some("board-scope-menu"));
        assert!(panel.dismiss_overlay("board-scope-menu", cx));
        assert_eq!(panel.active_popup_scope(), None);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr2b_entry_paths_create_zero_empty_sessions_and_new_task_resets_workspace(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "pr2b-entry-zero");
    let dir_a = root.join("proj-alpha");
    std::fs::create_dir_all(&dir_a).unwrap();
    panel.update(cx, |panel, cx| {
        // Home -> repeated `new_task` creates 0 sessions.
        panel.new_task(cx);
        panel.new_task(cx);
        assert_eq!(panel.agent.list_sessions().len(), 0);
        assert!(panel.draft_workspace.is_none());

        // Bind workspace A -> `new_task` resets draft_workspace to None without creating an empty session.
        let bound_a = panel
            .bind_draft_workspace(&dir_a, cx)
            .expect("bind workspace A");
        assert_eq!(panel.draft_workspace.as_deref(), Some(bound_a.as_path()));
        panel.new_task(cx);
        assert!(
            panel.draft_workspace.is_none(),
            "new_task must reset draft_workspace instead of inheriting previous folder"
        );
        assert!(panel.agent.active_workspace().is_none());
        assert_eq!(panel.agent.list_sessions().len(), 0);

        // Workspace capsule `×` (`bind_default_workspace`) unbinds ONLY the draft, keeping text!
        panel.bind_draft_workspace(&dir_a, cx).unwrap();
        panel.fill_prompt("draft survives workspace unbind", cx);
        panel.bind_default_workspace(cx);
        assert!(panel.draft_workspace.is_none());
        assert!(panel.agent.active_workspace().is_none());
        assert_eq!(visible_prompt(panel, cx), "draft survives workspace unbind");
        assert_eq!(panel.agent.list_sessions().len(), 0);

        // Opening Chief Assistant returns cleanly to Home with 0 empty sessions.
        panel.bind_draft_workspace(&dir_a, cx).unwrap();
        panel.open_chief_assistant(cx);
        assert!(panel.draft_workspace.is_none());
        assert!(panel.agent.active_workspace().is_none());
        assert_eq!(panel.agent.list_sessions().len(), 0);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr2b_first_send_workspace_a_then_switch_to_workspace_b_preserves_b_draft_and_routes_to_a(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "pr2b-switch-ab");
    let dir_a = root.join("proj-a");
    let dir_b = root.join("proj-b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let (bound_a, bound_b) = panel.update(cx, |panel, cx| {
        let a = panel.bind_draft_workspace(&dir_a, cx).unwrap();
        panel.fill_prompt("message strictly for A", cx);
        panel.send_prompt(cx);
        assert!(panel.submission_pending);

        // Mid-send switch to Workspace B and type a new draft for B.
        let b = panel.bind_draft_workspace(&dir_b, cx).unwrap();
        panel.fill_prompt("unsent draft for B", cx);
        (a, b)
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        // Workspace B stays selected and its draft is completely untouched.
        assert_eq!(panel.draft_workspace.as_deref(), Some(bound_b.as_path()));
        assert_eq!(visible_prompt(panel, cx), "unsent draft for B");
        // Exactly 1 Router session exists, belonging strictly to Workspace A (0 for B).
        let sessions = panel.agent.list_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].project_id, None);
        assert_eq!(
            sessions[0].workspace_root.as_deref(),
            Some(bound_a.as_path())
        );
        assert_eq!(
            panel.agent.session_role(&sessions[0].id),
            flowy_agent::SessionRole::Router
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr2b_legacy_standard_session_and_router_stop_and_locate_source_coexist(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "pr2b-legacy-compat");
    let standard_id = panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_home_session().unwrap();
        assert_eq!(
            panel.agent.session_role(&sid),
            flowy_agent::SessionRole::Standard
        );
        panel.open_session(&sid, cx);
        panel.fill_prompt("legacy standard prompt", cx);
        // Live Standard send is retired: prompt stays intact and surfaces handoff hint.
        panel.send_prompt(cx);
        assert_eq!(panel.notice, Some("chat.legacy_session_handoff_hint"));
        assert_eq!(visible_prompt(panel, cx), "legacy standard prompt");
        assert!(!panel.agent.has_messages());
        sid
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(standard_id.as_str())
        );
        assert_eq!(
            panel.agent.session_role(&standard_id),
            flowy_agent::SessionRole::Standard
        );
        panel.stop_turn(cx);

        // Explicit "Continue in new chat" hands off to a new Router preserving draft.
        let handed_off = panel
            .continue_legacy_in_new_chat(cx)
            .expect("continue legacy in new router chat");
        assert_ne!(handed_off, standard_id);
        assert_eq!(
            panel.agent.session_role(&handed_off),
            flowy_agent::SessionRole::Router
        );
        assert_eq!(visible_prompt(panel, cx), "legacy standard prompt");

        // Router session uses Router role and supports child card error
        // surfacing on parent Router (`resolve_pending_card`).
        let router_id = panel
            .agent
            .create_router_session()
            .expect("create router session");
        assert_eq!(
            panel.agent.session_role(&router_id),
            flowy_agent::SessionRole::Router
        );
        panel.open_session(&router_id, cx);
        panel.resolve_pending_card(
            "w-missing-child".into(),
            router_id.clone(),
            "card-missing".into(),
            flowy_agent::CardSelection::ApproveTool {
                args_hash: "deadbeef".into(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert!(
            panel.notice.is_some(),
            "child Worker card resolution failure must surface notice on parent Router"
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr2b_cached_popover_and_home_pill_unify_child_work_attention_counts(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "pr2b-cached-pill");
    panel.update(cx, |panel, cx| {
        // Seed cached popover snapshot with an awaiting_approval child work
        // in another Router conversation and verify Home + Chat pills and
        // `background_work_count` share one exact count and Attention tone.
        panel.popover_works = crate::router_works::PopoverWorksSnapshot {
            current_works: Vec::new(),
            current_receipts: Vec::new(),
            other_works: vec![(
                "Parent Router".into(),
                flowy_agent::ChildWorkSummary {
                    work_id: "w-attn-1".into(),
                    root_session_id: "r-parent-1".into(),
                    title: "Dangerous shell step".into(),
                    state: flowy_agent::ChildWorkState::AwaitingApproval,
                    access_mode: flowy_agent::WorkAccessMode::ReadWrite,
                    origin: flowy_agent::SessionOrigin::Home,
                    workspace_root: None,
                    turn_status: flowy_agent::TurnStatus::WaitingForUser,
                    updated_at: 1_760_000_000_000,
                    contract_revision: None,
                    delivered_artifact_ids: Vec::new(),
                    verified_passed: false,
                    missing_items: Vec::new(),
                    objects: Vec::new(),
                    last_stop_handoff: None,
                    heartbeat: None,
                    pending_cards: Vec::new(),
                },
            )],
            other_receipts: Vec::new(),
        };
        panel.surface = StudioSurface::Home;
        assert_eq!(panel.background_work_count(), 1);
        assert_eq!(panel.popover_total_count(), 1);
        let pill = panel
            .router_bg_pill_summary()
            .expect("Home pill must surface awaiting_approval child work");
        assert_eq!(pill.count, 1);
        assert_eq!(pill.tone, crate::router_works::BgPillTone::Attention);
        assert_eq!(
            pill.label,
            panel.tf("chat.bg_tasks_needs_approval", &[("count", "1")])
        );

        // Opening Flowchart Modal on a child Worker branch without a report
        // still resolves cleanly and never leaves a dangling state.
        let router_id =
            panel.agent.create_router_session().expect("create router");
        panel.stop_session_turn(&router_id, cx);
    });
    cx.run_until_parked();
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

fn open_cold_panel(
    cx: &mut TestAppContext,
    tag: &str,
) -> (Entity<StudioPanel>, PathBuf) {
    let root =
        crate::test_support::temp_test_path(&format!("flowy-studio-{tag}"));
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                llm: LlmConfig {
                    api_key: None,
                    base_url: String::new(),
                    model: String::new(),
                    provider: "flowy".into(),
                    ..LlmConfig::default()
                },
                ..crate::test_support::test_studio_config(root.clone())
            },
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, _| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
    (panel, root)
}

#[gpui::test]
fn cold_start_workspace_a_draft_switch_to_b_creates_single_workspace_a_router_and_preserves_b_draft(
    cx: &mut TestAppContext,
) {
    let (panel, root) = open_cold_panel(cx, "cold-proj");
    let proj_a_dir = root.join("proj-a");
    let proj_b_dir = root.join("proj-b");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    std::fs::create_dir_all(&proj_b_dir).unwrap();
    let bound_a = Rc::new(RefCell::new(std::path::PathBuf::new()));
    let bound_b = Rc::new(RefCell::new(std::path::PathBuf::new()));
    panel.update(cx, |panel, cx| {
        *bound_a.borrow_mut() = panel
            .bind_draft_workspace(&proj_a_dir, cx)
            .expect("bind workspace A");
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.initialized = true;
        panel.fill_prompt("first cold task for workspace A", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, None);
        assert_eq!(visible_prompt(panel, cx), "");
        assert_eq!(panel.pending_receipts.len(), 1);
        let pending = panel.agent.pending_acceptances();
        assert_eq!(pending.len(), 1);
        let draft = pending[0]
            .draft_target
            .as_deref()
            .expect("cold-start receipt carries draft_target");
        assert_eq!(draft.role, flowy_agent::SessionRole::Router);
        assert_eq!(
            draft.origin,
            flowy_agent::SessionOrigin::Project { project_id: None }
        );
        assert_eq!(
            draft.workspace.as_ref().map(|w| w.root.as_path()),
            Some(bound_a.borrow().as_path())
        );

        // Switch to Workspace B draft before catalog finishes loading.
        *bound_b.borrow_mut() = panel
            .bind_draft_workspace(&proj_b_dir, cx)
            .expect("bind workspace B");
        panel.fill_prompt("keep workspace B draft", cx);
        assert_eq!(
            panel.draft_workspace.as_deref(),
            Some(bound_b.borrow().as_path())
        );

        // Model catalog finishes loading with local echo runner enabled:
        // drain the queued Workspace A receipt without hijacking Workspace B.
        panel.agent.apply_config(LlmConfig::default()).unwrap();
        panel.catalog_loading = false;
        panel.cloud_ready = true;
        panel.notify_cloud_ready(cx);
        panel.refresh_pending_receipts(cx);
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(3);
        while panel.agent.has_active_claim()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
            panel.refresh_pending_receipts(cx);
        }
        let sessions = panel.agent.list_sessions();
        assert_eq!(
            sessions.len(),
            1,
            "cold-start Workspace A drain must create strictly one Router session"
        );
        assert_eq!(
            panel.agent.session_role(&sessions[0].id),
            flowy_agent::SessionRole::Router
        );
        assert_eq!(sessions[0].project_id, None);
        assert_eq!(
            sessions[0].workspace_root.as_deref(),
            Some(bound_a.borrow().as_path())
        );
        assert_eq!(
            panel.draft_workspace.as_deref(),
            Some(bound_b.borrow().as_path()),
            "Workspace B selection must stay intact"
        );
        assert_eq!(
            panel.agent.active_session_id(),
            None,
            "background drain must not steal Workspace B draft focus"
        );
        assert_eq!(visible_prompt(panel, cx), "keep workspace B draft");
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn cold_start_existing_router_queues_instead_of_rejecting_library_loading(
    cx: &mut TestAppContext,
) {
    let (panel, root) = open_cold_panel(cx, "cold-router");
    let proj_a_dir = root.join("proj-a");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    let router_id = Rc::new(RefCell::new(String::new()));
    panel.update(cx, |panel, cx| {
        let rid = panel
            .agent
            .create_router_project_session(flowy_agent::AgentWorkspace {
                project_id: "proj-a".into(),
                root: proj_a_dir.clone(),
            })
            .expect("create router");
        *router_id.borrow_mut() = rid.clone();
        panel.open_session(&rid, cx);
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.initialized = true;

        panel.fill_prompt("existing router message while catalog loads", cx);
        panel.send_prompt(cx);
        assert_eq!(
            panel.notice, None,
            "existing Router must accept durably instead of rejecting library.loading"
        );
        assert_eq!(visible_prompt(panel, cx), "");
        let pending = panel.agent.pending_acceptances();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].strict_target);
        assert_eq!(pending[0].target_session_id.as_deref(), Some(rid.as_str()));

        panel.agent.apply_config(LlmConfig::default()).unwrap();
        panel.catalog_loading = false;
        panel.cloud_ready = true;
        panel.notify_cloud_ready(cx);
        panel.refresh_pending_receipts(cx);
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(3);
        while panel.agent.has_active_claim()
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
            panel.refresh_pending_receipts(cx);
        }
        assert_eq!(panel.agent.list_sessions().len(), 1);
        let lines = panel.agent.session_lines(&router_id.borrow());
        assert!(lines.iter().any(|l| matches!(
            l,
            flowy_agent::ChatLine::User { text, .. }
                if text == "existing router message while catalog loads"
        )));
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quote_banner_overwrites_clears_isolates_sessions_and_roundtrips_skill_prompt(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-quote");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let mut panel = StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        );
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel
    });
    let sid_a = Rc::new(RefCell::new(String::new()));
    let sid_b = Rc::new(RefCell::new(String::new()));
    panel.update(cx, |panel, cx| {
        let a = panel
            .agent
            .create_router_session()
            .expect("create router session A");
        let b = panel
            .agent
            .create_router_session()
            .expect("create router session B");
        *sid_a.borrow_mut() = a.clone();
        *sid_b.borrow_mut() = b;
        panel.open_session(&a, cx);

        // Second quote replaces first quote cleanly (single-quote WeChat semantics).
        panel.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            "第一条长引用：先查环境诊断",
            cx,
        );
        panel.set_active_quote(
            crate::quote::QuoteRole::User,
            &"第二条超长中文引用摘要：".repeat(16),
            cx,
        );
        let quote = panel.active_quote.as_ref().expect("latest quote kept");
        assert_eq!(quote.role, crate::quote::QuoteRole::User);
        assert!(quote.excerpt.chars().count() <= 160);
        assert!(quote.excerpt.ends_with('\u{2026}'));
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("composer-quote-banner").is_some());

    // Clicking X clears the quote banner immediately.
    let clear_btn = cx
        .debug_bounds("composer-quote-clear")
        .expect("quote clear X button rendered");
    cx.simulate_click(clear_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&panel, |panel, _| {
        assert!(panel.active_quote.is_none());
    });
    assert!(cx.debug_bounds("composer-quote-banner").is_none());

    // Switching sessions isolates quotes per conversation.
    panel.update(cx, |panel, cx| {
        panel.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            "会话 A 的关键结论",
            cx,
        );
        panel.open_session(&sid_b.borrow(), cx);
        assert!(
            panel.active_quote.is_none(),
            "session B must not inherit session A quote"
        );
        panel.open_session(&sid_a.borrow(), cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的关键结论")
        );
    });

    // Cold-start deferred send with mounted inline `/skill:` preserves Skill & quote cleanly.
    panel.update(cx, |panel, cx| {
        let skill = crate::ports::SkillChip {
            id: "flowy/xlsx-summary".into(),
            title: "表格总结".into(),
            summary: String::new(),
            argument_hint: None,
            official: true,
        };
        let prefill = panel.composer.update(cx, |composer, _| {
            composer.prepare_skill_prefill_content(&skill, "整理本季度销售报表")
        });
        panel.set_prompt_content(prefill, cx);
        let compiled = panel.composer.read(cx).compile_submission(
            panel.pending_prompt_content().as_ref(),
            panel.active_quote.as_ref(),
            cx,
        );
        assert_eq!(compiled.skills.len(), 1);
        assert_eq!(compiled.skills[0].skill_id, "flowy/xlsx-summary");
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.send_prompt(cx);
        assert!(
            panel.active_quote.is_none(),
            "quote clears once deferred prompt is accepted"
        );
        let pending = panel.agent.pending_acceptances();
        assert_eq!(pending.len(), 1);
        assert!(
            pending[0].text.starts_with(
                "> \u{275d} Flowy: 会话 A 的关键结论\n\n整理本季度销售报表"
            ),
            "packed deferred text was: {}",
            pending[0].text
        );

        // Render a User bubble containing that packed text and confirm top quote preview appears.
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid_a.borrow().clone()),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![flowy_agent::ChatLine::User {
                        text: pending[0].text.clone(),
                        message_id: None,
                        submission: None,
                    }],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.surface = StudioSurface::Chat;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.debug_bounds("chat-user-quote-preview").is_some(),
        "quoted User bubble renders top excerpt strip"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quote_session_sync_covers_home_project_and_artifact_transitions(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy_studio_quote_sync_test");
    let proj_dir = root.join("proj");
    std::fs::create_dir_all(&proj_dir).expect("create project folder");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    let sid_a = Rc::new(RefCell::new(String::new()));
    let sid_b = Rc::new(RefCell::new(String::new()));
    panel.update(cx, |panel, cx| {
        let a = panel
            .agent
            .create_router_session()
            .expect("create session A");
        let b = panel
            .agent
            .create_router_session()
            .expect("create session B");
        *sid_a.borrow_mut() = a.clone();
        *sid_b.borrow_mut() = b.clone();
        panel.open_session(&a, cx);
        panel.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            "会话 A 的待保留引用",
            cx,
        );

        // External session clear followed by show_new_home stashes A's quote cleanly.
        let _ = panel.agent.clear_active();
        panel.show_new_home(cx);
        assert!(
            panel.active_quote.is_none(),
            "home view clears active quote banner"
        );
        panel.open_session(&a, cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "reopening A restores stashed quote after show_new_home"
        );

        // Host selecting B then calling show_selected_artifact syncs active_quote via refresh_chat.
        panel.agent.select_session(&b).expect("host select B");
        let _ = panel.show_selected_artifact("missing-artifact", cx);
        assert!(
            panel.active_quote.is_none(),
            "show_selected_artifact drops A's quote when agent active session is B"
        );
        panel.open_session(&a, cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "returning to A after show_selected_artifact still preserves A's quote"
        );

        // Rolled-back open_artifact_source keeps A's quote intact.
        assert!(panel
            .open_artifact_source(&b, "missing-artifact", cx)
            .is_err());
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "failed open_artifact_source rollback restores A's quote"
        );

        // Binding a draft workspace from an active session stashes A's quote cleanly.
        panel
            .bind_draft_workspace(&proj_dir, cx)
            .expect("bind draft workspace");
        assert!(panel.active_quote.is_none());
        panel.open_session(&a, cx);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("会话 A 的待保留引用"),
            "bind_draft_workspace must preserve session A draft quote"
        );

        // clear_thread discards the active session's quote permanently.
        panel.clear_thread(cx);
        assert!(panel.active_quote.is_none());
        panel.open_session(&a, cx);
        assert!(
            panel.active_quote.is_none(),
            "clear_thread permanently removes session A quote"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_blocks_overturned_history_clicks_preserves_turn_snapshot_and_evicts_failed_preview(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy_studio_drawer_settlement");
    let work_dir = root.join("work");
    std::fs::create_dir_all(&work_dir).expect("create work dir");
    let a_path = work_dir.join("alpha.md");
    let b_path = work_dir.join("beta.md");
    std::fs::write(&a_path, "alpha preview").expect("write alpha");
    std::fs::write(&b_path, "beta preview").expect("write beta");
    let a_str = a_path.to_string_lossy().into_owned();
    let a_variant =
        format!(r"\\?\{}", a_str.to_ascii_uppercase().replace('\\', "/"));
    let b_str = b_path.to_string_lossy().into_owned();

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    let entry_a = FileEntry {
        path: a_str.clone(),
        change: flowy_agent::FileChangeKind::Add,
        added: 1,
        removed: 0,
        binary: false,
    };
    let entry_b = FileEntry {
        path: b_str.clone(),
        change: flowy_agent::FileChangeKind::Add,
        added: 1,
        removed: 0,
        binary: false,
    };
    let verify_line =
        |id: &str, path: &str, ok: bool| flowy_agent::ChatLine::Verification {
            report_id: id.into(),
            artifact_path: path.into(),
            artifact_hash: format!("hash-{id}"),
            ok,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        };

    // 1. User pins Turn 1 snapshot [A]; Turn 2 delivers independent [B];
    //    sync must preserve [A] instead of kicking user to [B].
    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().expect("create session");
        panel.open_session(&sid, cx);
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid.clone()),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a.clone()],
                        },
                        verify_line("r1", &a_str, true),
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
            cx.emit(OpenDeliverables(vec![entry_a.clone()]));
        });
        cx.notify();
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(panel.drawer_open);
        assert_eq!(
            panel
                .deliverables
                .as_ref()
                .map(crate::drawer::DeliverablesSource::files),
            Some(&[entry_a.clone()][..])
        );

        // Turn 2 adds B while Turn 1 snapshot is pinned open.
        let sid = panel.agent.active_session_id().unwrap();
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a.clone()],
                        },
                        verify_line("r1", &a_str, true),
                        flowy_agent::ChatLine::User {
                            text: "turn 2".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_b.clone()],
                        },
                        verify_line("r2", &b_str, true),
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.sync_drawer_files(cx);
        assert_eq!(
            panel.deliverables,
            Some(crate::drawer::DeliverablesSource::TurnSnapshot(vec![
                entry_a.clone(),
            ])),
            "live sync must not overwrite pinned historical turn snapshot"
        );
        assert_eq!(panel.deliverable_count(cx), 1);

        // Start previewing A, then Turn 3 fails verification on A via variant path.
        panel.set_preview_file(Some(a_str.clone()), cx);
        assert_eq!(panel.preview_state.file.as_deref(), Some(a_str.as_str()));
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert!(matches!(
            panel.preview_state.body(),
            Some(PreviewBody::Markdown(_))
        ));

        let sid = panel.agent.active_session_id().unwrap();
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a.clone()],
                        },
                        verify_line("r1", &a_str, true),
                        flowy_agent::ChatLine::User {
                            text: "turn 2".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_b.clone()],
                        },
                        verify_line("r2", &b_str, true),
                        flowy_agent::ChatLine::User {
                            text: "turn 3".into(),
                            message_id: None,
                            submission: None,
                        },
                        verify_line("r3", &a_variant, false),
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.sync_drawer_files(cx);
        assert!(
            panel.preview_state.file.is_none()
                && panel.preview_state.body().is_none(),
            "active preview must be evicted when later turn fails verification"
        );
        assert!(panel.deliverables.is_none());
        assert_eq!(panel.notice, Some("verify.card.failed"));

        // Attempting to re-open historical FileChanges([A]) or preview A is blocked.
        panel.close_drawer(cx);
        panel.emit_notice(None, cx);
        panel.open_deliverables(vec![entry_a.clone()], cx);
        assert!(!panel.drawer_open);
        assert_eq!(panel.notice, Some("verify.card.failed"));

        panel.emit_notice(None, cx);
        panel.set_preview_file(Some(a_str.clone()), cx);
        assert!(panel.preview_state.file.is_none());
        assert_eq!(panel.notice, Some("verify.card.failed"));
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn drawer_workbench_async_preview_fix_in_chat_and_scope_switching(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-workbench");
    let _ = std::fs::remove_dir_all(&root);
    let work_dir = root.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let file_a = work_dir.join("alpha.md");
    let file_b = work_dir.join("beta.csv");
    let file_bad = work_dir.join("broken.csv");
    std::fs::write(&file_a, "# Alpha Report\nDone.").unwrap();
    std::fs::write(&file_b, "col,val\nok,1\n").unwrap();
    std::fs::write(&file_bad, "col,val\nbad,0\n").unwrap();
    let a_str = file_a.to_string_lossy().into_owned();
    let b_str = file_b.to_string_lossy().into_owned();
    let bad_str = file_bad.to_string_lossy().into_owned();

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_session().unwrap();
        panel.agent.select_session(&sid).unwrap();
        let entry_a = flowy_agent::FileEntry {
            path: a_str.clone(),
            change: flowy_agent::FileChangeKind::Add,
            added: 2,
            removed: 0,
            binary: false,
        };
        let entry_b = flowy_agent::FileEntry {
            path: b_str.clone(),
            change: flowy_agent::FileChangeKind::Add,
            added: 2,
            removed: 0,
            binary: false,
        };
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![
                        flowy_agent::ChatLine::User {
                            text: "turn 1".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_a],
                        },
                        flowy_agent::ChatLine::Verification {
                            report_id: "r1".into(),
                            artifact_path: a_str.clone(),
                            artifact_hash: "11111111".into(),
                            ok: true,
                            issues: Vec::new(),
                            semantic_hint: None,
                            override_used: false,
                            provenance_warnings: Vec::new(),
                            source_session_id: None,
                        },
                        flowy_agent::ChatLine::User {
                            text: "turn 2".into(),
                            message_id: None,
                            submission: None,
                        },
                        flowy_agent::ChatLine::FileChanges {
                            files: vec![entry_b],
                        },
                        flowy_agent::ChatLine::Verification {
                            report_id: "r-bad".into(),
                            artifact_path: bad_str.clone(),
                            artifact_hash: "22222222".into(),
                            ok: false,
                            issues: vec![flowy_agent::VerificationIssue {
                                code: "formula_error".into(),
                                field: "Sheet1!B2".into(),
                            }],
                            semantic_hint: None,
                            override_used: false,
                            provenance_warnings: Vec::new(),
                            source_session_id: None,
                        },
                    ],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });

        // Toggle drawer captures both failed banner & latest workspace items.
        panel.toggle_deliverables(cx);
        assert!(panel.drawer_open);
        assert!(panel.feed.read(cx).has_trace_attention());
        assert_eq!(panel.feed.read(cx).failed_verifications().len(), 1);
        assert_eq!(
            panel.visible_workspace_deliverables(cx).len(),
            1,
            "Latest scope shows only turn 2 settled beta.csv"
        );

        // Switch to All scope -> surfaces alpha.md + beta.csv.
        panel.set_deliverables_view_scope(
            crate::drawer::DeliverablesFilterMode::All,
            cx,
        );
        assert_eq!(panel.visible_workspace_deliverables(cx).len(), 2);

        // Rapid async preview switch A -> B cancels stale A load.
        panel.set_preview_file(Some(a_str.clone()), cx);
        panel.set_preview_file(Some(b_str.clone()), cx);
        assert_eq!(panel.preview_state.file.as_deref(), Some(b_str.as_str()));
        assert!(matches!(
            panel.preview_state.body(),
            Some(PreviewBody::Loading)
        ));
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert_eq!(panel.preview_state.file.as_deref(), Some(b_str.as_str()));
        assert!(matches!(
            panel.preview_state.body(),
            Some(PreviewBody::Table { .. })
        ));
        assert!(
            !panel.deliverable_statuses.is_empty(),
            "background metadata probe populates cached file statuses"
        );

        // Fix in chat fills empty prompt, then preserves non-empty draft as quote.
        panel.request_fix_in_chat(
            "Sheet1!B2".into(),
            Some(bad_str.clone()),
            None,
            cx,
        );
        assert!(
            panel.prompt_text(cx).contains("broken.csv"),
            "empty prompt filled with fix request"
        );
        assert!(panel.active_quote.is_none());

        panel.set_prompt_text("keep my draft", cx);
        panel.request_fix_in_chat("Sheet1!B2".into(), Some(bad_str), None, cx);
        assert_eq!(panel.prompt_text(cx), "keep my draft");
        assert!(
            panel
                .active_quote
                .as_ref()
                .is_some_and(|q| q.excerpt.contains("broken.csv")),
            "existing draft must stay intact while fix context moves to quote"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn open_chief_assistant_reset_preserves_collapsed_dock_visible(
    cx: &mut gpui::TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-panel-dock-reset");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        panel.set_dock_visible(false, cx);
        assert!(!panel.shell_nav.dock_visible);
        panel.open_chief_assistant(cx);
        assert!(
            !panel.shell_nav.dock_visible,
            "reset_session from open_chief_assistant must not overwrite collapsed dock_visible"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn set_artifacts_with_open_drawer_and_empty_workspace_files_notifies_panel(
    cx: &mut gpui::TestAppContext,
) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let root =
        crate::test_support::temp_test_path("flowy-panel-artifacts-notify");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    let notifies = Arc::new(AtomicUsize::new(0));
    let notifies_ref = Arc::clone(&notifies);
    let _sub = cx.update(|_, cx| {
        cx.observe(&panel, move |_, _| {
            notifies_ref.fetch_add(1, Ordering::SeqCst);
        })
    });

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_session().expect("create session");
        panel.agent.select_session(&sid).expect("select session");
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some(sid),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![flowy_agent::ChatLine::Artifact {
                        artifact_id: "art-empty-ws".into(),
                    }],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });
        panel.toggle_deliverables(cx);
        assert!(panel.drawer_open);
        assert_eq!(panel.visible_workspace_deliverables(cx).len(), 0);
    });
    cx.run_until_parked();
    notifies.store(0, Ordering::SeqCst);

    let item = crate::library::LibraryItem {
        id: "art-empty-ws".into(),
        title: "Summary Deck".into(),
        original_name: "summary.pptx".into(),
        description: String::new(),
        category: crate::library::Category::Slides,
        date: String::new(),
        time: String::new(),
        pending: false,
        preview: None,
        size_bytes: Some(2048),
        extension: "pptx".into(),
        media_type: None,
        delivered_at_ms: 0,
        delivered_date: "2026-11-27".into(),
        delivered_time: "10:00".into(),
        source_session_id: String::new(),
        source_title: String::new(),
        source_deleted: false,
        source_unavailable: false,
        favorite: false,
        availability: crate::library::ArtifactAvailability::Available,
        override_used: false,
    };
    panel.update(cx, |panel, cx| {
        panel.set_artifacts(vec![item], cx);
    });
    cx.run_until_parked();
    assert!(
        notifies.load(Ordering::SeqCst) >= 1,
        "set_artifacts with open right drawer must notify StudioPanel even when workspace deliverable paths are empty"
    );
    panel.read_with(cx, |panel, cx| {
        assert_eq!(panel.feed.read(cx).session_artifacts().len(), 1);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn board_lines_cache_skips_cloning_outside_timeline_tab(
    cx: &mut gpui::TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-panel-board-lines-cache");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_session().expect("create session");
        panel.open_board(cx);
        assert_eq!(panel.board_state.selected_session_id(), None);
        assert!(
            panel.cached_trace.is_none(),
            "Global Board must not load trace cache eagerly"
        );

        panel.enter_board_session(sid.clone(), cx);
        assert_eq!(panel.board_state.selected_session_id(), Some(sid.as_str()));
        panel.open_board_agent_trace(
            crate::board::state::ROUTER_AGENT_ID.into(),
            sid.clone(),
            "Router".into(),
            crate::ports::AgentPersonaRole::Lead,
            cx,
        );
        assert_eq!(
            panel.cached_trace.as_ref().map(|(id, _)| id.as_str()),
            Some(sid.as_str()),
            "opening AgentTrace modal must populate cached_trace"
        );

        panel.close_board_drawer(cx);
        assert!(
            panel.cached_trace.is_none(),
            "closing board modal/drawer must drop cached_trace"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn board_preview_failed_gate_uses_inspected_board_session_not_chat_feed(
    cx: &mut gpui::TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-panel-board-preview-gate");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let chat_failed_file = root.join("chat_failed_board_ok.md");
    let board_failed_file = root.join("board_failed.md");
    std::fs::write(&chat_failed_file, "# ok on board").expect("write md");
    std::fs::write(&board_failed_file, "# failed on board").expect("write md");
    let chat_failed_str = chat_failed_file.to_string_lossy().into_owned();
    let board_failed_str = board_failed_file.to_string_lossy().into_owned();

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        panel.feed.update(cx, |feed, cx| {
            feed.sync_history(
                Some("chat-sess".into()),
                flowy_agent::ChatHistory {
                    pending_user_rows: 0,
                    rows: vec![flowy_agent::ChatLine::Verification {
                        report_id: "rep-chat".into(),
                        artifact_path: chat_failed_str.clone(),
                        artifact_hash: "0000".into(),
                        ok: false,
                        issues: vec![flowy_agent::VerificationIssue {
                            code: "formula_error".into(),
                            field: "file".into(),
                        }],
                        semantic_hint: None,
                        override_used: false,
                        provenance_warnings: Vec::new(),
                        source_session_id: None,
                    }],
                    streaming: None,
                    status: flowy_agent::TurnStatus::Completed,
                    ..flowy_agent::ChatHistory::default()
                },
                cx,
            );
        });

        panel.surface = StudioSurface::Board;
        panel.board_snapshot.sessions =
            vec![crate::ports::SessionBoardGroup {
                session_id: "s-board".into(),
                title: "Board Session".into(),
                workspace_name: None,
                workspace_display: String::new(),
                updated_at: 1_700_000_000_000,
                pinned: false,
                archived: false,
                preview: None,
                assistant_summary: None,
                branches: vec![
                    crate::ports::WorkBranchSummary {
                        id: "b-pass".into(),
                        owner_session_id: None,
                        skill_label: crate::ports::SkillLabel::Key(
                            "board.skill_work",
                        ),
                        phase: crate::ports::BranchPhase::Delivered {
                            override_used: false,
                            hash_short: "abcd".into(),
                            provenance_warnings: Vec::new(),
                        },
                        deliverable_name: "chat_failed_board_ok.md".into(),
                        deliverable_path: Some(chat_failed_str.clone()),
                        format: crate::ports::DeliverableFormat::Markdown,
                        is_workspace_change: false,
                        progress_pct: 100.0,
                        detail: String::new(),
                        work_progress: None,
                    },
                    crate::ports::WorkBranchSummary {
                        id: "b-fail".into(),
                        owner_session_id: None,
                        skill_label: crate::ports::SkillLabel::Key(
                            "board.skill_work",
                        ),
                        phase: crate::ports::BranchPhase::NeedsApproval {
                            report_id: "rep-board".into(),
                            artifact_path: board_failed_str.clone(),
                            summary: "failed".into(),
                            issues: Vec::new(),
                            semantic_hint: None,
                            provenance_warnings: Vec::new(),
                        },
                        deliverable_name: "board_failed.md".into(),
                        deliverable_path: Some(board_failed_str.clone()),
                        format: crate::ports::DeliverableFormat::Markdown,
                        is_workspace_change: false,
                        progress_pct: 50.0,
                        detail: String::new(),
                        work_progress: None,
                    },
                ],
                workspace_changes: Vec::new(),
                child_workers: Vec::new(),
                total_branch_count: 2,
                total_file_count: 2,
                session_contract: None,
                has_blocker: true,
                has_delivered: true,
                is_running: false,
                is_active: true,
                group_kpi: crate::ports::BoardKpiSummary::default(),
                ..crate::ports::SessionBoardGroup::default()
            }];
        panel.board_state.enter_session("s-board".into());

        panel.set_preview_file(Some(chat_failed_str.clone()), cx);
        assert_eq!(
            panel.preview_state.file.as_deref(),
            Some(chat_failed_str.as_str()),
            "unrelated chat failure must not block previewing passed board deliverable"
        );

        panel.set_preview_file(Some(board_failed_str), cx);
        assert!(
            panel.preview_state.file.is_none(),
            "NeedsApproval deliverable on inspected board session must be blocked"
        );
        assert_eq!(panel.notice, Some("verify.card.failed"));
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn quote_file_from_board_opens_inspected_session_and_attaches_quote(
    cx: &mut gpui::TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-panel-board-quote");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        let sid_a = panel.agent.create_session().expect("session A");
        let sid_b = panel.agent.create_session().expect("session B");
        panel.open_session(&sid_b, cx);
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(sid_b.as_str())
        );

        panel.open_board(cx);
        panel.board_state.enter_session(sid_a.clone());
        panel.open_board_agent_trace(
            crate::board::state::ROUTER_AGENT_ID.into(),
            sid_a.clone(),
            "Lead".into(),
            crate::ports::AgentPersonaRole::Lead,
            cx,
        );
        assert!(panel.board_state.active_modal.is_some());
        panel.preview_state.file = Some("/tmp/q.md".into());

        panel.quote_file_to_composer("/tmp/q.md", None, cx);
        assert_ne!(panel.surface, StudioSurface::Board);
        assert!(panel.board_state.active_modal.is_none());
        assert!(panel.preview_state.file.is_none());
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(sid_a.as_str()),
            "quoting from Board must switch active session to inspected session A"
        );
        assert!(
            panel
                .active_quote
                .as_ref()
                .is_some_and(|q| q.excerpt.contains("q.md")),
            "attached file quote must survive transition from Board"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn batch2_migrated_scroll_areas_render_across_surfaces_and_popovers(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-batch2-scroll");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create test root");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    // 1. Home stage (`studio-scroll`)
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let home_bounds = vcx
        .debug_bounds("studio-scroll")
        .expect("studio-scroll bounds on Home");
    assert!(
        home_bounds.size.height >= gpui::px(200.)
            && home_bounds.size.width >= gpui::px(300.),
        "Home studio-scroll collapsed: {:?}",
        home_bounds.size
    );

    // 2. Popovers (`composer-add-menu-scroll`, `model-menu-scroll`, `bg-tasks-scroll`)
    // Open a Chat Router session so bottom composer anchors have full headroom.
    let sid = panel.update(vcx, |panel, cx| {
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel.set_tiers(
            [Model::Max, Model::Standard, Model::Lite]
                .into_iter()
                .map(|tier| crate::TierView {
                    tier,
                    pro_badge: tier != Model::Lite,
                    locked: false,
                    unavailable: false,
                    selected: tier == Model::Lite,
                })
                .collect(),
            cx,
        );
        panel.set_installed_skills(
            (0..6)
                .map(|i| crate::ports::SkillChip {
                    id: format!("skill-{i}"),
                    title: format!("Skill {i}"),
                    summary: "Long enough skill summary for menu overflow"
                        .into(),
                    argument_hint: None,
                    official: true,
                })
                .collect(),
            cx,
        );
        let sid = panel.agent.create_router_session().expect("router session");
        panel.open_session(&sid, cx);
        sid
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    panel.update(vcx, |panel, cx| {
        panel.toggle_popover(ActivePopover::AddMenu);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        vcx.debug_bounds("composer-add-menu-root").is_some(),
        "AddMenu must open on fixed Root page"
    );
    assert!(
        vcx.debug_bounds("composer-add-menu-scroll").is_none(),
        "AddMenu Root must remain scrollbar-free"
    );
    panel.update(vcx, |panel, cx| {
        panel.add_menu_page = crate::panel::AddMenuPage::Skills;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let add_bounds = vcx
        .debug_bounds("composer-add-menu-scroll")
        .expect("composer-add-menu-scroll bounds on Skills sub-page");
    assert!(
        add_bounds.size.height >= gpui::px(160.)
            && add_bounds.size.height <= gpui::px(380.)
            && add_bounds.size.width >= gpui::px(240.)
            && add_bounds.size.width <= gpui::px(260.),
        "composer-add-menu-scroll bounds invalid: {:?}",
        add_bounds.size
    );

    panel.update(vcx, |panel, cx| {
        panel.toggle_popover(ActivePopover::ModelMenu);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let model_bounds = vcx
        .debug_bounds("model-menu-scroll")
        .expect("model-menu-scroll bounds");
    assert!(
        model_bounds.size.height >= gpui::px(120.)
            && model_bounds.size.height <= gpui::px(420.)
            && model_bounds.size.width >= gpui::px(360.),
        "model-menu-scroll bounds invalid: {:?}",
        model_bounds.size
    );

    panel.update(vcx, |panel, cx| {
        panel.close_all_popovers();
        panel.popover_works.current_works = (0..6)
            .map(|i| flowy_agent::ChildWorkSummary {
                work_id: format!("w-{i}"),
                root_session_id: sid.clone(),
                title: format!("Background task {i}"),
                access_mode: flowy_agent::WorkAccessMode::ReadWrite,
                origin: flowy_agent::SessionOrigin::Home,
                workspace_root: None,
                state: flowy_agent::ChildWorkState::Running,
                turn_status: flowy_agent::TurnStatus::Running,
                contract_revision: None,
                heartbeat: None,
                pending_cards: Vec::new(),
                delivered_artifact_ids: Vec::new(),
                missing_items: Vec::new(),
                objects: Vec::new(),
                verified_passed: false,
                last_stop_handoff: None,
                updated_at: 1_760_000_000_000 + i,
            })
            .collect();
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.update(vcx, |panel, cx| {
        panel.toggle_popover(ActivePopover::BgTasks);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let bg_bounds = vcx
        .debug_bounds("bg-tasks-scroll")
        .expect("bg-tasks-scroll bounds");
    assert!(
        bg_bounds.size.height >= gpui::px(200.)
            && bg_bounds.size.height <= gpui::px(380.)
            && bg_bounds.size.width >= gpui::px(340.),
        "bg-tasks-scroll bounds invalid: {:?}",
        bg_bounds.size
    );

    // 3. Open right drawer (`drawer-source-scroll` + drawer `render_table_preview`)
    let csv_path = root.join("wide_table.csv");
    std::fs::write(
        &csv_path,
        "column_one,column_two,column_three,column_four,column_five\nval1,val2,val3,val4,val5\nval6,val7,val8,val9,val10\n",
    )
    .expect("write csv preview fixture");
    let rs_path = root.join("wide_source.rs");
    std::fs::write(
        &rs_path,
        format!(
            "fn wide_function() {{ let long_line = \"{}\"; }}\n",
            "x".repeat(240)
        ),
    )
    .expect("write code preview fixture");

    panel.update(vcx, |panel, cx| {
        panel.close_all_popovers();
        panel.popover_works.current_works.clear();
        panel.drawer_open = true;
        panel.set_preview_file(
            Some(csv_path.to_string_lossy().into_owned()),
            cx,
        );
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let drawer_table_bounds = vcx
        .debug_bounds("preview-table-scroll")
        .expect("drawer preview-table-scroll bounds");
    assert!(
        drawer_table_bounds.size.height >= gpui::px(40.)
            && drawer_table_bounds.size.width >= gpui::px(120.),
        "drawer preview-table-scroll collapsed: {:?}",
        drawer_table_bounds.size
    );

    panel.update(vcx, |panel, cx| {
        panel
            .set_preview_file(Some(rs_path.to_string_lossy().into_owned()), cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let source_bounds = vcx
        .debug_bounds("drawer-source-scroll")
        .expect("drawer-source-scroll bounds");
    assert!(
        source_bounds.size.height >= gpui::px(24.)
            && source_bounds.size.width >= gpui::px(120.),
        "drawer-source-scroll collapsed: {:?}",
        source_bounds.size
    );

    // 4. Automation welcome and manager (`automation-welcome`,
    // `automation-manager-scroll`)
    panel.update(vcx, |panel, cx| {
        panel.drawer_open = false;
        panel.set_preview_file(None, cx);
        panel.set_surface(StudioSurface::Automation, cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let welcome_bounds = vcx
        .debug_bounds("automation-welcome")
        .expect("automation-welcome bounds");
    assert!(
        welcome_bounds.size.height >= gpui::px(200.)
            && welcome_bounds.size.width >= gpui::px(300.),
        "automation-welcome collapsed: {:?}",
        welcome_bounds.size
    );

    panel.update(vcx, |panel, cx| {
        panel.automation_page = Some(crate::AutomationPage::default());
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let manager_bounds = vcx
        .debug_bounds("automation-manager-scroll")
        .expect("automation-manager-scroll bounds");
    assert!(
        manager_bounds.size.height >= gpui::px(200.)
            && manager_bounds.size.width >= gpui::px(300.),
        "automation-manager-scroll collapsed: {:?}",
        manager_bounds.size
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stage2_router_cross_chat_cards_and_waiting_drawer(cx: &mut TestAppContext) {
    let root = crate::test_support::temp_test_path("flowy-studio-stage2-cards");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r1",
            "sessions": [
                {
                    "id": "r1",
                    "title": "天气与新闻主对话",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "messages": [
                        {
                            "id": "u1",
                            "role": "user",
                            "content": [{"type": "text", "text": "查今天新闻"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "w-fail",
                    "title": "新闻抓取失败任务",
                    "titled": true,
                    "updated_at": 110,
                    "role": "worker",
                    "root_session_id": "r1",
                    "status": {"kind": "error", "message": "chat.status_error"},
                    "submission_outcomes": {
                        "submission-1": {"kind": "failed", "message": "chat.status_error"}
                    },
                    "messages": [
                        {
                            "id": "submission-1",
                            "role": "user",
                            "content": [{"type": "text", "text": "抓取今日新闻"}],
                            "source": {"kind": "user"}
                        }
                    ]
                },
                {
                    "id": "r2",
                    "title": "A股今日报告",
                    "titled": true,
                    "updated_at": 200,
                    "role": "router",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [
                        {
                            "kind": "disambiguation",
                            "card_id": "card-ashare-1",
                            "created_at_ms": 200,
                            "prompt": "请选择关注市场板块",
                            "impact_boundary": "仅影响本次 A 股简报口径",
                            "options": [
                                {
                                    "object_id": "opt-hs300",
                                    "label": "沪深300",
                                    "kind": "record",
                                    "extension": "md",
                                    "anchor_summary": "大盘蓝筹口径"
                                }
                            ],
                            "allow_multi": false
                        }
                    ],
                    "messages": [
                        {
                            "id": "u2",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我写今日A股报告"}],
                            "source": {"kind": "user"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        assert!(
            !panel.agent.list_sessions().is_empty(),
            "seeded sessions must load without quarantine: {:?}",
            panel.agent.list_sessions()
        );
        panel.open_session("r1", cx);
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r1"));
        panel.refresh_popover_works();
        let snap = &panel.popover_works;
        assert!(
            snap.current_works.iter().any(|w| {
                w.work_id == "w-fail"
                    && w.state == flowy_agent::ChildWorkState::Failed
            }),
            "failed worker in active router must appear in current_works: snap={snap:?}, role={:?}, child_works={:?}",
            panel.agent.session_role("r1"),
            panel.agent.child_works("r1")
        );
        let r2_waiting = snap.other_works.iter().find(|(_, w)| {
            w.root_session_id == "r2"
                && w.state == flowy_agent::ChildWorkState::AwaitingApproval
        });
        assert!(
            r2_waiting.is_some(),
            "Router's own pending confirmation card in another conversation must surface in background popover: {snap:?}"
        );
        // Verify failed session/work badges use localized error labels rather than "待确认".
        assert_eq!(
            StudioPanel::session_badge_spec_key(false, false, true),
            ("error", "chat.status_error")
        );
        assert_eq!(
            StudioPanel::session_badge_spec_key(false, true, true),
            ("awaiting_approval", "board.state_needs_approval")
        );
        assert_eq!(
            crate::router_works::work_state_badge_key(
                flowy_agent::ChildWorkState::Failed
            ),
            "chat.status_error"
        );
        assert_eq!(
            crate::router_works::work_state_badge_key(
                flowy_agent::ChildWorkState::AwaitingApproval
            ),
            "board.state_needs_approval"
        );
        let err_label = panel.t("chat.status_error");
        let wait_label = panel.t("chat.status_waiting_for_user");
        assert_eq!(
            StudioPanel::localize_step_text_with("chat.status_error", &|k| {
                panel.t(k)
            }),
            err_label
        );
        assert_eq!(
            crate::feed::tool_result_display_label(
                "chat.status_waiting_for_user",
                &|k| panel.t(k),
            ),
            wait_label
        );
        let work = r2_waiting.unwrap().1.clone();
        panel.open_child_work_in_parent(
            &work.root_session_id,
            &work.work_id,
            work.title.clone(),
            cx,
        );
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r2"));
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert!(
            !panel.drawer_open,
            "focusing a waiting confirmation card must not open/leave right drawer blocking the chat card"
        );
        assert_eq!(
            panel.pending_card_focus.as_deref(),
            Some("card-ashare-1"),
            "clicking waiting confirmation task must highlight its card"
        );
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stage3_composer_stop_control_stays_reachable_when_bg_workers_active_or_retrying(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("stage3-stop");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-stop",
            "sessions": [
                {
                    "id": "r-stop",
                    "title": "Acknowledge",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-stop-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "深圳天气和新闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-weather",
                    "title": "天气任务",
                    "titled": true,
                    "updated_at": 110,
                    "role": "worker",
                    "root_session_id": "r-stop",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "uw-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "查天气"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-news",
                    "title": "新闻任务",
                    "titled": true,
                    "updated_at": 120,
                    "role": "worker",
                    "root_session_id": "r-stop",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "un-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "查新闻"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    // Seed two Retrying/Queued receipts while the foreground Router itself is Idle.
    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64;
    let r_news = queue
        .accept_strict("w-news", "查今日新闻", Some("req-news"), now)
        .expect("accept news");
    queue
        .take(&r_news.id, "att-n1", now, 5_000)
        .expect("take")
        .expect("claimed");
    queue
        .release(&r_news.id, "att-n1", now, 60_000)
        .expect("retrying");
    let r_weather = queue
        .accept_strict("w-weather", "查深圳天气", Some("req-weather"), now + 1)
        .expect("accept weather");
    queue
        .take(&r_weather.id, "att-w1", now + 1, 5_000)
        .expect("take weather")
        .expect("claimed weather");
    queue
        .release(&r_weather.id, "att-w1", now + 1, 60_000)
        .expect("retrying weather");

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    // Open Router session `r-stop` and verify both background workers appear
    // as stop targets while foreground Router itself is Idle.
    panel.update(cx, |panel, cx| {
        panel.open_session("r-stop", cx);
        assert_eq!(panel.agent.active_session_id().as_deref(), Some("r-stop"));
        assert_eq!(panel.conversation_stop_targets().len(), 2);
        panel.stop_turn(cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(
            panel.active_popup_scope(),
            Some("stop-tasks-popover"),
            "with 2 background tasks, clicking Stop adjacent to Send must open task stop chooser"
        );
        assert!(
            panel.composer.read(cx).running,
            "composer Stop control must stay visible next to Send while bg workers active/retrying"
        );
        assert_eq!(
            panel.agent.receipt_state(&r_news.id),
            Some(flowy_agent::ReceiptState::Retrying)
        );
        assert_eq!(
            panel.agent.receipt_state(&r_weather.id),
            Some(flowy_agent::ReceiptState::Retrying)
        );
    });

    // Cancel ONLY news, leaving 1 cancellable target (`w-weather`).
    panel.update(cx, |panel, cx| {
        panel.cancel_child_work("r-stop", "w-news", cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.receipt_state(&r_news.id),
            Some(flowy_agent::ReceiptState::Cancelled)
        );
        assert_eq!(
            panel.agent.receipt_state(&r_weather.id),
            Some(flowy_agent::ReceiptState::Retrying)
        );
    });

    // Single remaining target: clicking Stop adjacent to Send stops `w-weather` directly!
    panel.update(cx, |panel, cx| {
        panel.stop_turn(cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.receipt_state(&r_weather.id),
            Some(flowy_agent::ReceiptState::Cancelled),
            "with 1 remaining background task, composer Stop must stop it directly even while Router is Idle"
        );
    });

    // Seed two fresh queued receipts and verify explicit `stop_all_conversation_tasks`
    // cancels every remaining item cleanly at once.
    let r_a = queue
        .accept_strict(
            "w-news",
            "批停任务 A",
            Some("req-stop-all-a"),
            now + 60_001,
        )
        .expect("accept a");
    let r_b = queue
        .accept_strict(
            "w-weather",
            "批停任务 B",
            Some("req-stop-all-b"),
            now + 60_002,
        )
        .expect("accept b");
    panel.update(cx, |panel, cx| {
        panel.stop_all_conversation_tasks(cx);
    });
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.receipt_state(&r_a.id),
            Some(flowy_agent::ReceiptState::Cancelled)
        );
        assert_eq!(
            panel.agent.receipt_state(&r_b.id),
            Some(flowy_agent::ReceiptState::Cancelled)
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stage5_default_ui_copy_has_no_internal_roles_or_raw_keys_in_zh_and_en(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "stage5-copy-hygiene");
    panel.update(cx, |panel, _| {
        for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(locale);
            assert!(
                !i18n
                    .tf("board.section_delegated_workers", &[("count", "2")])
                    .to_ascii_lowercase()
                    .contains("worker"),
                "[{locale:?}] board.section_delegated_workers leaked worker",
            );
            assert!(
                !i18n
                    .tf("card.from_work", &[("title", "Task A")])
                    .to_ascii_lowercase()
                    .contains("work:"),
                "[{locale:?}] card.from_work leaked internal work wording",
            );
            let bg_fallback = i18n.t("chat.bg_task_fallback");
            assert!(
                !bg_fallback.starts_with("chat.") && !bg_fallback.is_empty(),
                "[{locale:?}] missing localized chat.bg_task_fallback: {bg_fallback}",
            );
        }
        let localized =
            StudioPanel::localize_step_text_with("chat.status_error", &|k| {
                panel.t(k)
            });
        assert!(!localized.starts_with("chat."));
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn batch1_queue_ownership_dedup_cancel_and_three_state_consistency(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("batch1-queue");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r1",
            "sessions": [
                {
                    "id": "r1",
                    "title": "主对话",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": []
                },
                {
                    "id": "w1",
                    "title": "抓天气",
                    "titled": true,
                    "updated_at": 200,
                    "role": "worker",
                    "root_session_id": "r1",
                    "access_mode": "read_only",
                    "status": {"kind": "running"},
                    "messages": []
                },
                {
                    "id": "r2",
                    "title": "旁路会话",
                    "titled": true,
                    "updated_at": 150,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": []
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64;
    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    // 1. Retrying receipt explicitly bound to Worker `w1` (must dedup with `w1` -> count once).
    let r_w1 = queue
        .accept_strict_with_origin(
            "w1",
            "查深圳天气",
            Some("req-w1"),
            flowy_agent::DispatchOrigin {
                router_session_id: Some("r1".into()),
                ..flowy_agent::DispatchOrigin::default()
            },
            now,
        )
        .expect("accept w1");
    let _claim = queue
        .take(&r_w1.id, "att-w1", now, 5_000)
        .expect("take w1")
        .expect("claim present");
    queue
        .release(&r_w1.id, "att-w1", now, 60_000)
        .expect("release w1 to retrying");

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.open_session("r1", cx);
    });

    // 2. Two independent queued messages with identical prompt text in active conversation `r1`.
    let q_cur_1 = queue
        .accept_with_target(
            Some("r1"),
            "查北京天气",
            false,
            None,
            Some("req-dup-1"),
            now + 1,
        )
        .expect("accept cur 1");
    let q_cur_2 = queue
        .accept_with_target(
            Some("r1"),
            "查北京天气",
            false,
            None,
            Some("req-dup-2"),
            now + 2,
        )
        .expect("accept cur 2");

    // 3. Another conversation `r2` queued receipt + legacy unassigned receipt (must land in `other`, never `current`).
    let q_other = queue
        .accept(Some("r2"), "整理日报", now + 3)
        .expect("accept other");
    let q_legacy = queue
        .accept(None, "遗留队列项", now + 4)
        .expect("accept legacy");

    panel.update(cx, |panel, cx| {
        panel.sync_receipts();
        panel.refresh_popover_works();

        let snap = &panel.popover_works;
        assert_eq!(snap.current_works.len(), 1, "active Worker w1 present once");
        assert_eq!(
            snap.current_receipts.len(),
            2,
            "two independent identical queued messages in r1 belong to current session without double-counting bound w1: {snap:?}"
        );
        assert_eq!(snap.current_count(), 3);
        assert_eq!(
            snap.other_count(),
            2,
            "r2 + unassigned legacy belong strictly to other section: {snap:?}"
        );

        let pill = panel
            .router_bg_pill_summary()
            .expect("current chat pill must show");
        assert_eq!(pill.count, 3);
        assert_eq!(
            pill.label,
            panel.tf("chat.bg_tasks_this_chat_pill", &[("count", "3")])
        );

        // Accessible button labels must disambiguate duplicate task titles.
        let stop_word = panel.t("chat.bg_work_cancel_queue");
        let a11y_labels = panel.disambiguated_action_labels(&[
            (stop_word.as_str(), "查北京天气"),
            (stop_word.as_str(), "查北京天气"),
        ]);
        assert_eq!(a11y_labels.len(), 2);
        assert_ne!(a11y_labels[0], a11y_labels[1]);
        assert!(a11y_labels[0].contains("查北京天气"));

        // Cancel only the first identical queued receipt (`q_cur_1`).
        panel.cancel_receipt(&q_cur_1.id, cx);
    });
    cx.run_until_parked();

    cx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.agent.receipt_state(&q_cur_1.id),
            Some(flowy_agent::ReceiptState::Cancelled)
        );
        let q1_record = queue
            .get(&q_cur_1.id)
            .expect("read queue")
            .expect("q1 present");
        assert_eq!(
            q1_record.attempts, 0,
            "cancelled queued receipt must never be claimed by scheduler"
        );
        assert!(q1_record.taken_at_ms.is_none());

        assert_ne!(
            panel.agent.receipt_state(&q_cur_2.id),
            Some(flowy_agent::ReceiptState::Cancelled),
            "second identical queued message must continue normally"
        );
        assert_ne!(
            panel.agent.receipt_state(&q_other.id),
            Some(flowy_agent::ReceiptState::Cancelled),
            "other conversation task must continue normally"
        );
        assert_ne!(
            panel.agent.receipt_state(&q_legacy.id),
            Some(flowy_agent::ReceiptState::Cancelled),
            "other legacy queued task must continue normally"
        );

        let user_msgs_in_r1 = panel
            .agent
            .session_lines("r1")
            .into_iter()
            .filter(|l| matches!(l, flowy_agent::ChatLine::User { text, .. } if text == "查北京天气"))
            .count();
        assert!(
            user_msgs_in_r1 <= 1,
            "cancelled duplicate receipt must never execute; saw {user_msgs_in_r1} user turns"
        );

        let pill_count = panel.router_bg_pill_summary().map_or(0, |p| p.count);
        assert_eq!(
            panel.popover_works.current_count(),
            pill_count,
            "capsule and popover current-session count must always derive from one host snapshot"
        );
    });

    // Three-state separation: Delivered / Completed / Retrying != Verified Passed.
    assert_eq!(
        crate::router_works::work_state_badge_key(
            flowy_agent::ChildWorkState::Delivered
        ),
        "chat.status_delivered"
    );
    assert_eq!(
        crate::router_works::work_state_badge_key(
            flowy_agent::ChildWorkState::Completed
        ),
        "chat.status_completed"
    );
    assert_eq!(
        crate::router_works::work_state_badge_key(
            flowy_agent::ChildWorkState::Retrying
        ),
        "board.receipt_retrying"
    );
    assert_eq!(
        crate::router_works::work_row_badge_key(
            &flowy_agent::ChildWorkSummary {
                work_id: "w-verified".into(),
                root_session_id: "r-verified".into(),
                title: "Verified".into(),
                access_mode: flowy_agent::WorkAccessMode::ReadWrite,
                origin: flowy_agent::SessionOrigin::Home,
                workspace_root: None,
                state: flowy_agent::ChildWorkState::Delivered,
                turn_status: flowy_agent::TurnStatus::Completed,
                contract_revision: None,
                heartbeat: None,
                pending_cards: Vec::new(),
                delivered_artifact_ids: Vec::new(),
                verified_passed: true,
                missing_items: Vec::new(),
                objects: Vec::new(),
                last_stop_handoff: None,
                updated_at: 0,
            }
        ),
        "verify.card.passed"
    );
    assert_eq!(
        StudioPanel::session_inspector_badge_spec_key(
            crate::drawer::InspectorBadgeInput {
                is_running: false,
                has_pending_cards: false,
                needs_attention: false,
                receipt_state: Some(flowy_agent::ReceiptState::Retrying),
                turn_status: &flowy_agent::TurnStatus::Completed,
                has_verified_pass: false,
                has_deliverables: true,
            }
        ),
        ("retrying", "board.receipt_retrying")
    );
    assert_eq!(
        StudioPanel::session_inspector_badge_spec_key(
            crate::drawer::InspectorBadgeInput {
                is_running: false,
                has_pending_cards: false,
                needs_attention: false,
                receipt_state: None,
                turn_status: &flowy_agent::TurnStatus::Completed,
                has_verified_pass: false,
                has_deliverables: true,
            }
        ),
        ("delivered", "chat.status_delivered")
    );
    assert_eq!(
        StudioPanel::session_inspector_badge_spec_key(
            crate::drawer::InspectorBadgeInput {
                is_running: false,
                has_pending_cards: false,
                needs_attention: false,
                receipt_state: None,
                turn_status: &flowy_agent::TurnStatus::Completed,
                has_verified_pass: true,
                has_deliverables: true,
            }
        ),
        ("passed", "verify.card.passed")
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn round2_t01_f2_studio_send_unblocked_for_independent_b_while_card_waits(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-r2-f2");
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("archive")).unwrap();
    std::fs::write(ws.join("docs/report.md"), "9月\n").unwrap();
    std::fs::write(ws.join("archive/report.md"), "9月\n").unwrap();

    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-f2",
            "sessions": [{
                "id": "r-f2",
                "title": "同名文档澄清对话",
                "titled": true,
                "updated_at": 100,
                "role": "router",
                "workspace": { "root": ws },
                "origin": { "kind": "project", "project_id": "proj-f2" },
                "status": { "kind": "waiting_for_user" },
                "card_origins": { "card-f2-studio": "submission-a" },
                "pending_cards": [{
                    "kind": "disambiguation",
                    "card_id": "card-f2-studio",
                    "created_at_ms": 100,
                    "prompt": "把 report.md 改成 10 月",
                    "impact_boundary": "仅修改所选文件",
                    "options": [
                        {
                            "object_id": "file:1111111111111111",
                            "label": "docs/report.md",
                            "anchor_summary": "docs/report.md",
                            "extension": "md"
                        },
                        {
                            "object_id": "file:2222222222222222",
                            "label": "archive/report.md",
                            "anchor_summary": "archive/report.md",
                            "extension": "md"
                        }
                    ],
                    "allow_multi": false
                }],
                "messages": [{
                    "id": "submission-a",
                    "role": "user",
                    "content": [{ "type": "text", "text": "把 report.md 改成 10 月" }],
                    "source": { "kind": "user" }
                }]
            }]
        })
        .to_string(),
    )
    .unwrap();

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel.open_session("r-f2", cx);
        panel.fill_prompt("查今天成都天气", cx);
        panel.send_prompt(cx);
    });
    cx.run_until_parked();

    cx.read_entity(&panel, |panel, cx| {
        assert_ne!(
            panel.notice,
            Some("notice.card_pending"),
            "Studio send_prompt must NOT reject independent B with notice.card_pending while A waits on disambiguation card"
        );
        assert_eq!(visible_prompt(panel, cx), "");
        assert_eq!(
            panel.agent.session_pending_cards("r-f2").len(),
            1,
            "original disambiguation card for A must remain intact"
        );
        let lines = panel.agent.session_lines("r-f2");
        assert!(
            lines.iter().any(|l| matches!(
                l,
                flowy_agent::ChatLine::User { text, .. } if text == "查今天成都天气"
            )),
            "independent B must be accepted and projected into session lines: {lines:?}"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn round2_t02_studio_task_row_revise_entry_arms_and_clears_target(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-r2-t02");
    let _ = std::fs::remove_dir_all(&root);
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-rev",
            "sessions": [
                {
                    "id": "r-rev",
                    "title": "主对话",
                    "titled": true,
                    "role": "router",
                    "messages": [{
                        "id": "submission-1",
                        "role": "user",
                        "content": [{ "type": "text", "text": "写报告" }],
                        "source": { "kind": "user" }
                    }]
                },
                {
                    "id": "w-rev-1",
                    "title": "撰写初稿报告",
                    "titled": true,
                    "role": "worker",
                    "root_session_id": "r-rev",
                    "access_mode": "read_write",
                    "status": { "kind": "completed" },
                    "messages": []
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.open_session("r-rev", cx);
        panel.begin_work_revision(
            "r-rev",
            "w-rev-1",
            "撰写初稿报告".into(),
            cx,
        );
    });
    cx.run_until_parked();

    cx.read_entity(&panel, |panel, _| {
        let target = panel
            .revision_target
            .as_ref()
            .expect("revision_target must be armed");
        assert_eq!(target.root_session_id, "r-rev");
        assert_eq!(target.work_id, "w-rev-1");
        assert_eq!(target.label, "撰写初稿报告");
    });

    panel.update(cx, |panel, cx| {
        panel.composer.update(cx, |_, cx| {
            cx.emit(crate::composer::ComposerEvent::ClearRevisionTarget);
        });
    });
    cx.run_until_parked();

    cx.read_entity(&panel, |panel, _| {
        assert!(panel.revision_target.is_none());
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn round2_t06_studio_board_drawer_and_chat_project_same_host_state() {
    use flowy_agent::{
        ChildWorkState, ChildWorkSummary, SessionSummary, TurnStatus,
        WorkAccessMode,
    };
    use std::collections::BTreeSet;

    let parent = SessionSummary {
        id: "r-t06".into(),
        title: "Round2 T06 Router".into(),
        updated_at: 1_760_000_000_000,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
    };
    let make_work = |id: &str,
                     state: ChildWorkState,
                     rev: u32,
                     deliv: Vec<String>,
                     verified: bool,
                     turn: TurnStatus| ChildWorkSummary {
        work_id: id.into(),
        root_session_id: parent.id.clone(),
        title: format!("Work {id}"),
        state,
        access_mode: WorkAccessMode::ReadWrite,
        origin: flowy_agent::SessionOrigin::Home,
        workspace_root: None,
        turn_status: turn,
        updated_at: 1_760_000_001_000,
        contract_revision: Some(rev),
        delivered_artifact_ids: deliv,
        verified_passed: verified,
        missing_items: Vec::new(),
        objects: Vec::new(),
        last_stop_handoff: None,
        heartbeat: None,
        pending_cards: Vec::new(),
    };
    let w_v2_failed = make_work(
        "w-v2-failed",
        ChildWorkState::Failed,
        2,
        Vec::new(),
        false,
        TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );
    let w_v3_delivered = make_work(
        "w-v3-deliv",
        ChildWorkState::Delivered,
        3,
        vec!["art-v3".into()],
        false,
        TurnStatus::Completed,
    );
    let w_v4_verified = make_work(
        "w-v4-ver",
        ChildWorkState::Delivered,
        4,
        vec!["art-v4".into()],
        true,
        TurnStatus::Completed,
    );

    // Drawer badge keys align strictly with verified_passed vs delivered vs failed.
    assert_eq!(
        crate::router_works::work_row_badge_key(&w_v2_failed),
        "chat.status_error"
    );
    assert_eq!(
        crate::router_works::work_row_badge_key(&w_v3_delivered),
        "chat.status_delivered"
    );
    assert_eq!(
        crate::router_works::work_row_badge_key(&w_v4_verified),
        "verify.card.passed"
    );

    let works = [w_v2_failed, w_v3_delivered, w_v4_verified];
    for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        let localize = |key: &str| i18n.t(key);
        let (_branches, delegations) = crate::ports::project_router_children(
            &parent,
            &works,
            &BTreeSet::new(),
            &localize,
            |_| Vec::new(),
            |_| Vec::new(),
            |_| None,
        );
        assert_eq!(delegations.len(), 3);
        let d_failed = delegations
            .iter()
            .find(|d| d.session_id == "w-v2-failed")
            .unwrap();
        let d_deliv = delegations
            .iter()
            .find(|d| d.session_id == "w-v3-deliv")
            .unwrap();
        let d_ver = delegations
            .iter()
            .find(|d| d.session_id == "w-v4-ver")
            .unwrap();
        assert_eq!(d_failed.status_hint, i18n.t("chat.status_error"));
        assert_eq!(d_deliv.status_hint, i18n.t("chat.status_delivered"));
        assert_eq!(d_ver.status_hint, i18n.t("verify.card.passed"));
        assert_ne!(d_deliv.status_hint, d_ver.status_hint);
    }
}

#[gpui::test]
fn unfocused_prompt_accepts_replace_all_and_submits_via_send_button(
    cx: &mut TestAppContext,
) {
    use gpui::Focusable as _;

    let root = crate::test_support::temp_test_path("flowy-studio-uia-prompt");
    let (panel, cx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let mut panel = StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        );
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Locale refresh updates prompt accessibility metadata without requiring focus,
    // and programmatic replacement (matching UIA SetValue -> replace_all) enables
    // chat-send and submits the text cleanly without OS focus on the textarea.
    let prompt_entity = cx.read_entity(&panel, |panel, _| panel.prompt.clone());
    panel.update(cx, |panel, cx| {
        let mut en = I18n::embedded("Flowy");
        en.set_locale(flowy_i18n::Locale::En);
        panel.sync_i18n(en, cx);
    });
    let empty_send_btn = cx
        .debug_bounds("chat-send")
        .expect("disabled chat-send button rendered on empty draft");
    cx.simulate_click(empty_send_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.read_entity(&panel, |panel, _| {
        assert!(
            panel.agent.chat_history().rows.is_empty(),
            "disabled chat-send must not submit when draft is empty"
        );
    });

    cx.update(|window, cx| {
        prompt_entity.update(cx, |state, cx| {
            assert!(!state.focus_handle(cx).is_focused(window));
            state.replace_all("自动化消息 A\n第二行".to_owned(), window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(visible_prompt(panel, cx), "自动化消息 A\n第二行");
    });

    let send_btn = cx
        .debug_bounds("chat-send")
        .expect("chat-send button rendered after draft change");
    cx.simulate_click(send_btn.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));

    cx.read_entity(&panel, |panel, cx| {
        assert_eq!(visible_prompt(panel, cx), "");
        assert!(
            panel.agent.chat_history().rows.iter().any(|row| {
                matches!(
                    row,
                    flowy_agent::ChatLine::User { text, .. }
                        if text == "自动化消息 A\n第二行"
                )
            }),
            "expected unfocused SetValue text to submit into chat history"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s0_repro_cardless_needs_verification_and_cross_session_failure_attention(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-s0-repro-nv");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r1",
            "sessions": [
                {
                    "id": "r1",
                    "title": "搜索深圳天气",
                    "titled": true,
                    "updated_at": 200,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-r1-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "今天的新闻要闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-nv",
                    "title": "搜集今日新闻要闻",
                    "titled": true,
                    "updated_at": 210,
                    "role": "worker",
                    "root_session_id": "r1",
                    "status": {"kind": "idle"},
                    "submission_outcomes": {
                        "sub-nv": {"kind": "partial", "missing": ["新闻来源校验", "发布时间"]}
                    },
                    "messages": [{
                        "id": "sub-nv",
                        "role": "user",
                        "content": [{"type": "text", "text": "抓取今日新闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "r2",
                    "title": "Acknowledge",
                    "titled": true,
                    "updated_at": 150,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-r2-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "整理今日要闻简报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-fail",
                    "title": "整理今日要闻简报任务",
                    "titled": true,
                    "updated_at": 160,
                    "role": "worker",
                    "root_session_id": "r2",
                    "status": {"kind": "error", "message": "upstream 502"},
                    "submission_outcomes": {
                        "sub-fail": {"kind": "failed", "message": "upstream 502"}
                    },
                    "messages": [{
                        "id": "sub-fail",
                        "role": "user",
                        "content": [{"type": "text", "text": "整理今日要闻简报"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as u64;
    let nv_rcpt = queue
        .accept_strict("w-nv", "抓取今日新闻", Some("req-nv"), now)
        .expect("accept w-nv");
    queue
        .take(&nv_rcpt.id, "att-nv-1", now, 60_000)
        .expect("take w-nv")
        .expect("claimed w-nv");
    queue
        .bury_needs_verification(
            &nv_rcpt.id,
            "抓取公开新闻源中途中断，外部写入状态未知",
            now + 1,
        )
        .expect("bury needs_verification");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r1", cx);
        panel.refresh_popover_works();
        panel.refresh_board_snapshot();
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    panel.update(vcx, |panel, _cx| {
        assert!(
            panel.agent.root_pending_cards("r1").is_empty(),
            "fixture invariant: r1 has no PendingCard"
        );
        // S0 Baseline defect 1: cardless needs_verification makes pill blue Active
        // instead of Attention, even though user sees yellow state.
        let pill = panel
            .router_bg_pill_summary()
            .expect("pill present for active needs_verification work");
        assert_eq!(
            pill.tone,
            crate::router_works::BgPillTone::Attention,
            "baseline bug: cardless needs_verification pill falls back to Active instead of Attention: {pill:?}"
        );
        // S0 Baseline defect 2: session_needs_attention misses dead needs_verification
        // receipt when live TurnStatus is Idle.
        assert!(
            panel.agent.session_needs_attention("r1"),
            "baseline bug: r1 with unsettled needs_verification must report needs_attention"
        );
        // S0 Baseline defect 3: board blocker KPI disagrees across cardless
        // needs_verification and cross-session worker failure.
        assert_eq!(
            panel.board_blocker_count(),
            2,
            "baseline bug: board blocker count should include both r1 (needs_verification) and r2 (failed): {}",
            panel.board_blocker_count()
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s0_repro_two_pending_cards_targets_second_card_and_scrolls_into_view(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-s0-repro-2cards");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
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
                            "content": [{"type": "text", "text": "帮我检查脚本并执行"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "u-b",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我导出第二份季度文件"}],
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
                        "target_summary": "在工作区执行打包检查命令（请求A）",
                        "args_hash": "hash-first",
                        "risk_reason": "该命令会在工作区运行多步构建与打包脚本，请确认命令内容与风险边界后再放行执行。",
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
                        "prompt": "请选择请求B要导出的目标简报版本",
                        "impact_boundary": "仅写入所选简报文件，不影响请求A",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-q1",
                                "label": "季度简报-正式版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-正式版.md"
                            },
                            {
                                "object_id": "opt-q2",
                                "label": "季度简报-修订版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-修订版.md"
                            }
                        ]
                    }],
                    "messages": [{
                        "id": "sub-c2",
                        "role": "user",
                        "content": [{"type": "text", "text": "导出季度文件"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-cards", cx);
        panel.refresh_popover_works();
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Confirm fixture baseline: card #2 is overflowing below the 320px stack.
    let stack_before = vcx
        .debug_bounds("pending-cards-stack")
        .expect("pending-cards-stack bounds");
    let second_before = vcx
        .debug_bounds("chat-pending-disambig-card")
        .expect("second card bounds before click");
    assert!(
        second_before.bottom() > stack_before.bottom(),
        "fixture invariant: card #2 must overflow below viewport before focusing (second={second_before:?}, stack={stack_before:?})"
    );

    // Click / open Worker w-c2 in parent conversation.
    panel.update(vcx, |panel, cx| {
        panel.open_child_work_in_parent(
            "r-cards",
            "w-c2",
            "请求B目标文件选择".into(),
            cx,
        );
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    vcx.read_entity(&panel, |panel, _| {
        assert_eq!(
            panel.pending_card_focus.as_deref(),
            Some("card-second"),
            "baseline bug: clicking Worker #2 must focus card-second, not card-first"
        );
    });
    let stack_after = vcx
        .debug_bounds("pending-cards-stack")
        .expect("pending-cards-stack bounds after click");
    let second_after = vcx
        .debug_bounds("chat-pending-disambig-card")
        .expect("second card bounds after click");
    assert!(
        second_after.top() >= stack_after.top()
            && second_after.bottom() <= stack_after.bottom() + gpui::px(2.),
        "baseline bug: card #2 must be scrolled into viewport after targeting Worker #2 (second={second_after:?}, stack={stack_after:?})"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ux06_four_entries_locate_second_overflowing_card_idempotent_resolve_stale_and_independent_b(
    cx: &mut TestAppContext,
) {
    let draw = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };
    let assert_card2_visible_and_focused =
        |panel: &Entity<StudioPanel>,
         vcx: &mut VisualTestContext,
         ctx: &str| {
            let stack = vcx
                .debug_bounds("pending-cards-stack")
                .expect("pending-cards-stack bounds");
            let card2 = vcx
                .debug_bounds("chat-pending-disambig-card")
                .expect("second card bounds");
            assert!(
                card2.top() >= stack.top()
                    && card2.bottom() <= stack.bottom() + gpui::px(2.),
                "{ctx}: card #2 must fit inside stack viewport (card2={card2:?}, stack={stack:?})"
            );
            vcx.update(|window, cx| {
                let p = panel.read(cx);
                assert_eq!(
                    p.pending_card_focus.as_deref(),
                    Some("card-second"),
                    "{ctx}: card #2 must be active focus target"
                );
                let h2 = p
                    .pending_card_focus_handles
                    .get("card-second")
                    .expect("card-second focus handle");
                assert!(
                    h2.is_focused(window),
                    "{ctx}: card-second must hold GPUI focus"
                );
                if let Some(h1) = p.pending_card_focus_handles.get("card-first")
                {
                    assert!(
                        !h1.is_focused(window),
                        "{ctx}: card-first must not hold focus"
                    );
                }
            });
        };

    let root = crate::test_support::temp_test_path("flowy-studio-ux06");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    let long_cmd = (0..18)
        .map(|i| format!("echo step-{i}-preparing-report-bundle-and-verifying"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-ux06",
            "sessions": [
                {
                    "id": "r-ux06",
                    "title": "并行两张待确认卡会话",
                    "titled": true,
                    "updated_at": 300,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "card_origins": {"card-first": "u-a", "card-second": "u-b"},
                    "messages": [
                        {
                            "id": "u-a",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我检查脚本并执行"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "u-b",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我导出第二份季度文件"}],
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
                    "root_session_id": "r-ux06",
                    "status": {"kind": "waiting_for_user"},
                    "card_origins": {"card-first": "u-a"},
                    "pending_cards": [{
                        "kind": "tool_approval",
                        "card_id": "card-first",
                        "created_at_ms": 100,
                        "call_id": "call-first",
                        "tool_name": "powershell",
                        "target_summary": "在工作区执行打包检查命令",
                        "args_hash": "hash-first",
                        "risk_reason": "该命令会在工作区运行多步构建脚本",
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
                    "root_session_id": "r-ux06",
                    "status": {"kind": "waiting_for_user"},
                    "card_origins": {"card-second": "u-b"},
                    "work_contract": {
                        "revision": 1,
                        "objects": [
                            {
                                "object_id": "opt-q1",
                                "filename": "季度简报-正式版.md",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-正式版.md"
                            },
                            {
                                "object_id": "opt-q2",
                                "filename": "季度简报-修订版.md",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-修订版.md"
                            }
                        ]
                    },
                    "pending_cards": [{
                        "kind": "disambiguation",
                        "card_id": "card-second",
                        "created_at_ms": 200,
                        "prompt": "请选择请求B要导出的目标简报版本",
                        "impact_boundary": "仅写入所选简报文件，不影响请求A",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-q1",
                                "label": "季度简报-正式版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-正式版.md"
                            },
                            {
                                "object_id": "opt-q2",
                                "label": "季度简报-修订版.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/季度简报-修订版.md"
                            }
                        ]
                    }],
                    "messages": [{
                        "id": "sub-c2",
                        "role": "user",
                        "content": [{"type": "text", "text": "导出季度文件"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "r-indep",
                    "title": "独立请求 B 会话",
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
    .expect("write history");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        let mut p = StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        );
        p.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        p.cloud_ready = true;
        p
    });
    panel.update(vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-ux06", cx);
        panel.refresh_popover_works();
        panel.refresh_board_snapshot();
        cx.notify();
    });
    draw(vcx);

    let (origin_pill_a11y, queue_row_a11y, board_chip_a11y) =
        vcx.read_entity(&panel, |p, _| {
            let card2_label = format!(
                "{} · {}",
                p.t("board.state_needs_approval"),
                "请求B目标文件选择"
            );
            (
                p.tf(
                    "a11y.origin_attention_target_titled",
                    &[("title", card2_label.as_str())],
                ),
                p.tf(
                    "a11y.queue_attention_target_titled",
                    &[("title", "请求B目标文件选择")],
                ),
                p.tf(
                    "a11y.board_attention_target_titled",
                    &[("title", "请求B目标文件选择")],
                ),
            )
        });

    // Entry 1: click originating user message pill in chat feed.
    let origin_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&origin_pill_a11y)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("origin attention pill for 请求B目标文件选择")
            .bounds()
    });
    vcx.simulate_click(origin_btn.center(), gpui::Modifiers::none());
    draw(vcx);
    assert_card2_visible_and_focused(&panel, vcx, "origin-pill");

    // Reset viewport scroll back to top card #1 before testing Entry 2.
    panel.update(vcx, |panel, cx| {
        panel.pending_cards_scroll.scroll_to_item(0);
        panel.pending_card_focus = Some("card-first".into());
        cx.notify();
    });
    draw(vcx);
    panel.update(vcx, super::StudioPanel::toggle_bg_tasks);
    draw(vcx);

    // Entry 2: click Worker #2 row in Background Tasks popover.
    let bg_row_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&queue_row_a11y)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("bg-tasks row for 请求B目标文件选择")
            .bounds()
    });
    vcx.simulate_click(bg_row_btn.center(), gpui::Modifiers::none());
    draw(vcx);
    assert_card2_visible_and_focused(&panel, vcx, "bg-tasks-popover");

    // Entry 3: open Progress Board on another surface, click chip -> switch + mount + scroll + focus.
    panel.update(vcx, |panel, cx| {
        panel.set_surface(StudioSurface::Board, cx);
        panel.refresh_board_snapshot();
        cx.notify();
    });
    draw(vcx);
    let board_btn = vcx.update(|window, _| {
        window
            .find_all_by_label(&board_chip_a11y)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("board attention chip for 请求B目标文件选择")
            .bounds()
    });
    vcx.simulate_click(board_btn.center(), gpui::Modifiers::none());
    draw(vcx);
    assert_card2_visible_and_focused(&panel, vcx, "progress-board-chip");

    // Resolve card #2 twice concurrently: at most 1 execution, card #1 remains intact.
    panel.update(vcx, |panel, cx| {
        panel.resolve_pending_card(
            "w-c2".into(),
            "r-ux06".into(),
            "card-second".into(),
            flowy_agent::CardSelection::Disambiguate {
                object_ids: vec!["opt-q1".into()],
            },
            cx,
        );
        panel.resolve_pending_card(
            "w-c2".into(),
            "r-ux06".into(),
            "card-second".into(),
            flowy_agent::CardSelection::Disambiguate {
                object_ids: vec!["opt-q1".into()],
            },
            cx,
        );
    });
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        vcx.run_until_parked();
        let done = vcx.read_entity(&panel, |panel, _| {
            panel.agent.session_pending_cards("w-c2").is_empty()
        });
        if done || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    draw(vcx);
    vcx.read_entity(&panel, |panel, _| {
        let remaining = panel.agent.root_pending_cards("r-ux06");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].card.card_id(), "card-first");
        assert_eq!(
            panel.agent.apply_card_action(
                flowy_agent::CardAction::ResolveCard {
                    session_id: "w-c2".into(),
                    card_id: "card-second".into(),
                    selection: flowy_agent::CardSelection::Disambiguate {
                        object_ids: vec!["opt-q2".into()],
                    },
                }
            ),
            Err("notice.card_not_found")
        );
    });

    // Stale click for already-resolved card-second must explain unavailability & never focus card-first.
    panel.update(vcx, |panel, cx| {
        panel.open_attention_target(
            crate::work_actions::AttentionNavTarget {
                root_session_id: "r-ux06".into(),
                owner_session_id: Some("w-c2".into()),
                card_id: Some("card-second".into()),
                receipt_id: None,
                event_key: Some("card:w-c2:card-second".into()),
                fallback_title: Some("请求B目标文件选择".into()),
            },
            cx,
        );
    });
    draw(vcx);
    vcx.update(|window, cx| {
        let p = panel.read(cx);
        assert!(p.stale_attention_notice.is_some());
        assert_eq!(p.pending_card_focus_target, None);
        assert_eq!(p.pending_card_focus, None);
        if let Some(h1) = p.pending_card_focus_handles.get("card-first") {
            assert!(
                !h1.is_focused(window),
                "stale target must not fall back to card-first"
            );
        }
    });
    assert!(
        vcx.debug_bounds("chat-stale-target-banner").is_some(),
        "stale attention banner must render"
    );

    // Independent request B submits cleanly while r-ux06/w-c1 still holds card-first.
    panel.update(vcx, |panel, cx| {
        panel.open_session("r-indep", cx);
    });
    draw(vcx);
    vcx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            let prompt = panel.prompt.clone();
            prompt.update(cx, |state, cx| {
                state.replace_all("独立请求 B 内容", window, cx);
            });
            panel.send_prompt(cx);
        });
    });
    let b_deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        vcx.run_until_parked();
        let ready =
            vcx.read_entity(&panel, |panel, _| !panel.submission_pending);
        if ready || std::time::Instant::now() >= b_deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    draw(vcx);
    vcx.read_entity(&panel, |panel, _| {
        assert_eq!(panel.agent.root_pending_cards("r-ux06").len(), 1);
        assert!(
            panel.agent.chat_history().rows.iter().any(|row| matches!(
                row,
                flowy_agent::ChatLine::User { text, .. } if text == "独立请求 B 内容"
            )),
            "independent request B must accept and record without blocking on pending card A (notice={:?})",
            panel.notice
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn ux07_ux08_cardless_reason_legacy_recovery_themes_narrow_keyboard_and_a11y(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-ux07-ux08");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-mixed",
            "sessions": [
                {
                    "id": "r-mixed",
                    "title": "混合恢复与无卡待处理会话",
                    "titled": true,
                    "updated_at": 400,
                    "role": "router",
                    "status": {"kind": "waiting_for_user"},
                    "messages": [{
                        "id": "u-m-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "帮我同步新闻并生成日报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-nv-m",
                    "title": "待核实采集分支",
                    "titled": true,
                    "updated_at": 410,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "idle"},
                    "submission_outcomes": {
                        "sub-nv-m": {"kind": "partial", "missing": ["来源核对", "发布时间"]}
                    },
                    "messages": [{
                        "id": "sub-nv-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "采集公开新闻"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-det-m",
                    "title": "鉴权失败分支",
                    "titled": true,
                    "updated_at": 405,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "error", "message": "401 unauthorized invalid token"},
                    "submission_outcomes": {
                        "sub-det-m": {"kind": "failed", "message": "401 unauthorized invalid token"}
                    },
                    "messages": [{
                        "id": "sub-det-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "读取私有接口"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-ret-m",
                    "title": "瞬时超时分支",
                    "titled": true,
                    "updated_at": 402,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "error", "message": "upstream 502 bad gateway"},
                    "submission_outcomes": {
                        "sub-ret-m": {"kind": "failed", "message": "upstream 502 bad gateway"}
                    },
                    "messages": [{
                        "id": "sub-ret-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "重试拉取数据"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-done-m",
                    "title": "已经完成的任务",
                    "titled": true,
                    "updated_at": 401,
                    "role": "worker",
                    "root_session_id": "r-mixed",
                    "status": {"kind": "idle"},
                    "submission_outcomes": {"sub-done-m": {"kind": "completed"}},
                    "messages": [{
                        "id": "sub-done-m",
                        "role": "user",
                        "content": [{"type": "text", "text": "已完成的请求"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = 1_760_000_000_000_u64;
    let nv_rcpt = queue
        .accept_strict("w-nv-m", "采集公开新闻", Some("req-nvm-1"), now)
        .expect("accept");
    queue
        .take(&nv_rcpt.id, "att-nvm-1", now, 60_000)
        .expect("take")
        .expect("claimed");
    queue
        .record_effect_dispatched(
            &nv_rcpt.id,
            "att-nvm-1",
            flowy_agent::PendingExternalEffect {
                attempt_id: "att-nvm-1".into(),
                call_id: "fixture-effect".into(),
                tool_name: "fixture_write".into(),
                target_summary: String::new(),
                args_hash: String::new(),
                isolated_staging: false,
                outcome: flowy_agent::EffectOutcome::Unknown,
            },
            now,
        )
        .expect("record pending effect");
    queue
        .bury_needs_verification(&nv_rcpt.id, "采集途中中断，写入未知", now + 1)
        .expect("bury");

    let mut window_slot = None;
    let ui = cx.update(|cx| {
        UiContext::new(
            flowy_ui::ThemeOptions {
                mode: flowy_ui::ThemeMode::Light,
                ..flowy_ui::ThemeOptions::default()
            },
            false,
            cx,
        )
    });
    let theme_entity = ui.theme.clone();
    let mut panel_slot = None;
    cx.update(|cx| {
        let slot = &mut panel_slot;
        let root_panel = root.clone();
        let bounds = gpui::Bounds::centered(
            None,
            gpui::size(gpui::px(900.), gpui::px(640.)),
            cx,
        );
        let handle = cx
            .open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    ..gpui::WindowOptions::default()
                },
                move |window, cx| {
                    let built = cx.new(|cx| {
                        StudioPanel::new(
                            crate::test_support::test_studio_config(root_panel),
                            ui,
                            window,
                            cx,
                        )
                    });
                    *slot = Some(built.clone());
                    built
                },
            )
            .expect("narrow 900x640 window");
        window_slot = Some(handle);
    });
    let panel = panel_slot.expect("panel created");
    let handle = window_slot.expect("window created");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    let draw = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };

    panel.update(&mut vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-mixed", cx);
        panel.refresh_popover_works();
        panel.refresh_board_snapshot();
        let checks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = checks.clone();
        panel.agent.set_external_effect_verifier(Some(std::sync::Arc::new(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            flowy_agent::EffectVerification::Unknown {
                reason: "采集途中中断，写入未知".into(),
            }
        })));
        panel.refresh_chat(cx);
        assert_eq!(checks.load(std::sync::atomic::Ordering::Relaxed), 1);
        for _ in 0..3 {
            panel.process_agent_updates(
                vec![flowy_agent::AgentUpdate::Session { id: "r-mixed".into() }],
                cx,
            );
        }
        assert_eq!(
            checks.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "plain streaming frames should reuse the current attention projection",
        );
        panel.agent.set_external_effect_verifier(None);
        panel.open_task_target("w-done-m", cx);
        assert!(matches!(
            panel.inspected_work.as_ref(),
            Some(crate::drawer::InspectedWork::Session { id, .. })
                if id == "w-done-m"
        ));
        assert!(panel.stale_attention_notice.is_none());
        panel.close_drawer(cx);
        cx.notify();
    });
    draw(&mut vcx);

    // Light theme + 900x640 narrow layout + Role::Alert + legacy waiting + cardless stack.
    let stack_light = vcx
        .debug_bounds("chat-cardless-attention-stack")
        .expect("cardless stack in Light theme");
    assert!(
        stack_light.right() <= gpui::px(900.),
        "cardless stack must not overflow 900px narrow window: {stack_light:?}"
    );
    vcx.update(|window, cx| {
        let p = panel.read(cx);
        assert_eq!(p.active_attentions.len(), 4);
        assert!(p.active_attentions.iter().any(|i| {
            i.kind == flowy_agent::AttentionKind::LegacyCardlessWaiting
        }));
        let nv_btn_label = p.tf(
            "a11y.attention_reason_titled",
            &[("title", &format!("{} · 待核实采集分支", p.t("chat.status_needs_verification")))],
        );
        let hits = window.find_all_by_label(&nv_btn_label);
        assert!(
            hits.iter().any(gpui_kit::test::ElementSnapshot::visible),
            "a11y reason button must be exposed for needs_verification: {nv_btn_label}"
        );
    });

    // Click "查看原因" on NeedsVerification & Transient Failed; expand details cleanly.
    let (
        nv_reason_bounds,
        ret_reason_bounds,
        blocked_hint,
        revise_label,
        retry_receipt_label,
    ) = vcx.read_entity(&panel, |p, _| {
        let nv_btn = p.tf(
            "a11y.attention_reason_titled",
            &[(
                "title",
                &format!(
                    "{} · 待核实采集分支",
                    p.t("chat.status_needs_verification")
                ),
            )],
        );
        let ret_btn = p.tf(
            "a11y.attention_reason_titled",
            &[(
                "title",
                &format!("{} · 瞬时超时分支", p.t("chat.status_error")),
            )],
        );
        (
            nv_btn,
            ret_btn,
            p.t("chat.attention_blocked_hint"),
            p.t("chat.bg_work_revise"),
            p.t("board.retry_dead_receipt"),
        )
    });
    let nv_rect = vcx.update(|window, _| {
        window
            .find_all_by_label(&nv_reason_bounds)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("nv reason button bounds")
            .bounds()
    });
    vcx.simulate_click(nv_rect.center(), gpui::Modifiers::none());
    draw(&mut vcx);

    // Switch to Dark theme at 900x640, verify layout & expand transient error reason too.
    cx.update(|cx| {
        theme_entity.update(cx, |theme, cx| {
            theme.update(
                flowy_ui::ThemeOptions {
                    mode: flowy_ui::ThemeMode::Dark,
                    ..flowy_ui::ThemeOptions::default()
                },
                false,
                cx,
            );
        });
    });
    draw(&mut vcx);
    let ret_rect = vcx.update(|window, _| {
        window
            .find_all_by_label(&ret_reason_bounds)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("ret reason button bounds")
            .bounds()
    });
    vcx.simulate_click(ret_rect.center(), gpui::Modifiers::none());
    draw(&mut vcx);

    let stack_dark = vcx
        .debug_bounds("chat-cardless-attention-stack")
        .expect("cardless stack in Dark theme");
    assert!(stack_dark.right() <= gpui::px(900.));
    vcx.update(|window, cx| {
        let p = panel.read(cx);
        assert!(p.theme.dark);
        assert_ne!(blocked_hint, "");
        // Only the transient failure exposes host-allowed 更改 (never NeedsVerification or Deterministic).
        let revise_hits = window
            .find_all_by_label(&revise_label)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(
            revise_hits, 1,
            "only transient failed worker allows revise"
        );
        let retry_hits = window
            .find_all_by_label(&retry_receipt_label)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(retry_hits, 0);
        window.focus_next(cx);
    });
    draw(&mut vcx);

    drop(vcx);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn router_dual_cards_surface_per_card_counts_distinct_labels_and_target_second_card(
    cx: &TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-router-dual");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    let many_report_options: Vec<serde_json::Value> = (1..=8)
        .map(|ix| {
            serde_json::json!({
                "object_id": format!("opt-rep-{ix}"),
                "label": format!("dir{ix}/report.md"),
                "kind": "file",
                "extension": "md",
                "anchor_summary": format!("dir{ix}/report.md"),
            })
        })
        .collect();
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-dual-router",
            "sessions": [{
                "id": "r-dual-router",
                "title": "ws-task1 文件修改测试",
                "titled": true,
                "updated_at": 500,
                "role": "router",
                "status": {"kind": "idle"},
                "card_origins": {"card-r1": "u-1", "card-r2": "u-2"},
                "pending_cards": [
                    {
                        "kind": "disambiguation",
                        "card_id": "card-r1",
                        "created_at_ms": 100,
                        "prompt": "把 report.md 里的月份改成 10 月。如果有多份同名文件，先让我选择。",
                        "impact_boundary": "仅写入所选 report.md，不影响其他文件",
                        "allow_multi": false,
                        "options": many_report_options,
                    },
                    {
                        "kind": "disambiguation",
                        "card_id": "card-r2",
                        "created_at_ms": 200,
                        "prompt": "把 summary.md 里的月份改成 11 月。如果有多份同名文件，先让我选择。",
                        "impact_boundary": "仅写入所选 summary.md，不影响其他文件",
                        "allow_multi": false,
                        "options": [
                            {
                                "object_id": "opt-sum-a",
                                "label": "A/summary.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "A/summary.md"
                            },
                            {
                                "object_id": "opt-sum-b",
                                "label": "B/summary.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "B/summary.md"
                            }
                        ]
                    }
                ],
                "messages": [
                    {
                        "id": "u-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "把 report.md 里的月份改成 10 月。如果有多份同名文件，先让我选择。"}],
                        "source": {"kind": "user"}
                    },
                    {
                        "id": "u-2",
                        "role": "user",
                        "content": [{"type": "text", "text": "把 summary.md 里的月份改成 11 月。如果有多份同名文件，先让我选择。"}],
                        "source": {"kind": "user"}
                    }
                ]
            }]
        })
        .to_string(),
    )
    .expect("write history");

    let ui = cx.update(|cx| {
        UiContext::new(flowy_ui::ThemeOptions::default(), false, cx)
    });
    let mut window_slot = None;
    let mut panel_slot = None;
    cx.update(|cx| {
        let slot = &mut panel_slot;
        let root_panel = root.clone();
        let bounds = gpui::Bounds::centered(
            None,
            gpui::size(gpui::px(900.), gpui::px(640.)),
            cx,
        );
        let handle = cx
            .open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    ..gpui::WindowOptions::default()
                },
                move |window, cx| {
                    let built = cx.new(|cx| {
                        let mut p = StudioPanel::new(
                            crate::test_support::test_studio_config(root_panel),
                            ui,
                            window,
                            cx,
                        );
                        p.catalog.replace(vec![flowy_agent::CatalogModel {
                            id: "test-model".into(),
                            name: "Test model".into(),
                            ..Default::default()
                        }]);
                        p.cloud_ready = true;
                        p
                    });
                    *slot = Some(built.clone());
                    built
                },
            )
            .expect("900x640 window");
        window_slot = Some(handle);
    });
    let panel = panel_slot.expect("panel created");
    let handle = window_slot.expect("window created");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    let draw = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };

    panel.update(&mut vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-dual-router", cx);
        panel.refresh_popover_works();
        panel.refresh_board_snapshot();
        cx.notify();
    });
    draw(&mut vcx);

    let (
        card1_title,
        card2_title,
        origin_pill_a11y_2,
        board_chip_a11y_2,
        locate_btn_a11y_2,
        queue_open_a11y_2,
    ) = vcx.read_entity(&panel, |p, _| {
        let items = p.agent.session_attention_items("r-dual-router");
        assert_eq!(items.len(), 2, "must expose two per-card AttentionItems");
        let c1 = items
            .iter()
            .find(|i| i.card_id.as_deref() == Some("card-r1"))
            .expect("card-r1 attention");
        let c2 = items
            .iter()
            .find(|i| i.card_id.as_deref() == Some("card-r2"))
            .expect("card-r2 attention");
        assert_ne!(
            c1.title, c2.title,
            "same-router PendingCards must expose distinguishable titles"
        );
        assert_eq!(
            p.popover_total_count(),
            2,
            "queue popover total must count both Router pending cards"
        );
        let pill = p
            .router_bg_pill_summary()
            .expect("pill present for two Router pending cards");
        assert_eq!(
            pill.count, 2,
            "queue pill must report 2 pending confirmation cards"
        );
        let origin_summary =
            format!("{} · {}", p.t("board.state_needs_approval"), c2.title);
        (
            c1.title.clone(),
            c2.title.clone(),
            p.tf(
                "a11y.origin_attention_target_titled",
                &[("title", origin_summary.as_str())],
            ),
            p.tf(
                "a11y.board_attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
            p.tf(
                "a11y.attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
            p.tf(
                "a11y.queue_attention_target_titled",
                &[("title", c2.title.as_str())],
            ),
        )
    });
    assert_ne!(card1_title, card2_title);

    let assert_card2_focused = |vcx: &mut VisualTestContext, ctx: &str| {
        let stack = vcx
            .debug_bounds("pending-cards-stack")
            .expect("pending-cards-stack bounds");
        let card_bounds = vcx
            .debug_bounds("chat-pending-disambig-card")
            .expect("card bounds");
        assert!(
            card_bounds.top() >= stack.top()
                && card_bounds.bottom() <= stack.bottom() + gpui::px(2.),
            "{ctx}: card #2 must fit inside viewport ({card_bounds:?} vs {stack:?})"
        );
        vcx.update(|window, cx| {
            let p = panel.read(cx);
            assert_eq!(
                p.pending_card_focus.as_deref(),
                Some("card-r2"),
                "{ctx}: must focus card-r2"
            );
            let h2 = p
                .pending_card_focus_handles
                .get("card-r2")
                .expect("card-r2 focus handle");
            assert!(
                h2.is_focused(window),
                "{ctx}: card-r2 must hold GPUI focus"
            );
        });
    };

    // Entry 1: Origin pill for Card #2 must be uniquely matched and target card-r2.
    let origin_hits = vcx.update(|window, _| {
        window
            .find_all_by_label(&origin_pill_a11y_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        origin_hits.len(),
        1,
        "origin pill for card #2 must have unique accessible label: {origin_pill_a11y_2}"
    );
    vcx.simulate_click(
        origin_hits[0].bounds().center(),
        gpui::Modifiers::none(),
    );
    draw(&mut vcx);
    assert_card2_focused(&mut vcx, "router-origin-pill");

    // Reset focus to card-r1 and open Background Tasks Popover.
    panel.update(&mut vcx, |panel, cx| {
        panel.pending_cards_scroll.scroll_to_item(0);
        panel.pending_card_focus = Some("card-r1".into());
        panel.toggle_bg_tasks(cx);
    });
    draw(&mut vcx);
    let queue_hits = vcx.update(|window, _| {
        window
            .find_all_by_label(&queue_open_a11y_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .collect::<Vec<_>>()
    });
    assert_eq!(
        queue_hits.len(),
        1,
        "bg-tasks popover must expose unique row for card #2: {queue_open_a11y_2}"
    );
    vcx.simulate_click(
        queue_hits[0].bounds().center(),
        gpui::Modifiers::none(),
    );
    draw(&mut vcx);
    assert_card2_focused(&mut vcx, "router-queue-popover");

    // Entry 3: Progress Board chip for Card #2 must be uniquely matched & jump to card-r2.
    panel.update(&mut vcx, |panel, cx| {
        panel.pending_cards_scroll.scroll_to_item(0);
        panel.pending_card_focus = Some("card-r1".into());
        panel.set_surface(StudioSurface::Board, cx);
        panel.refresh_board_snapshot();
        cx.notify();
    });
    draw(&mut vcx);
    let board_hits = vcx.update(|window, _| {
        window
            .find_all_by_label(&board_chip_a11y_2)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .collect::<Vec<_>>()
    });
    assert!(
        !board_hits.is_empty(),
        "board chip or locate button for card #2 must expose unique accessible label: {board_chip_a11y_2}"
    );
    assert!(
        board_hits.len() <= 2 && !locate_btn_a11y_2.is_empty(),
        "card #2 board targets must remain uniquely addressable"
    );
    vcx.simulate_click(
        board_hits[0].bounds().center(),
        gpui::Modifiers::none(),
    );
    draw(&mut vcx);
    assert_card2_focused(&mut vcx, "router-board-chip");

    drop(vcx);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn dismissed_needs_verification_receipt_filters_queue_and_board_across_restart_preserving_journal(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-dismiss-nv-rcpt");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-nv-bug",
            "sessions": [
                {
                    "id": "r-nv-bug",
                    "title": "无卡待核实与失败测试",
                    "titled": true,
                    "updated_at": 600,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [{
                        "id": "u-nv-root",
                        "role": "user",
                        "content": [{"type": "text", "text": "抓取今日新闻并同步天气"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-nv",
                    "title": "抓取今日新闻简报",
                    "titled": true,
                    "updated_at": 610,
                    "role": "worker",
                    "root_session_id": "r-nv-bug",
                    "status": {"kind": "error", "message": "采集途中中断，写入未知"},
                    "submission_outcomes": {
                        "sub-nv": {"kind": "partial", "missing": ["来源核对"]}
                    },
                    "messages": [{
                        "id": "sub-nv",
                        "role": "user",
                        "content": [{"type": "text", "text": "抓取今日新闻简报"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-other",
                    "title": "同步远程天气数据",
                    "titled": true,
                    "updated_at": 605,
                    "role": "worker",
                    "root_session_id": "r-nv-bug",
                    "status": {"kind": "error", "message": "upstream 502 bad gateway"},
                    "submission_outcomes": {
                        "sub-other": {"kind": "failed", "message": "upstream 502 bad gateway"}
                    },
                    "messages": [{
                        "id": "sub-other",
                        "role": "user",
                        "content": [{"type": "text", "text": "同步远程天气数据"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let now = 1_760_000_000_000_u64;
    let nv_rcpt = queue
        .accept_strict("w-nv", "抓取今日新闻简报", Some("req-nv-1"), now)
        .expect("accept nv");
    queue
        .take(&nv_rcpt.id, "att-nv-1", now, 60_000)
        .expect("take nv")
        .expect("claimed nv");
    queue
        .record_effect_dispatched(
            &nv_rcpt.id,
            "att-nv-1",
            flowy_agent::PendingExternalEffect {
                attempt_id: "att-nv-1".into(),
                call_id: "c-nv-1".into(),
                tool_name: "fixture_write".into(),
                target_summary: String::new(),
                args_hash: String::new(),
                isolated_staging: false,
                outcome: flowy_agent::EffectOutcome::Unknown,
            },
            now,
        )
        .expect("effect nv");
    queue
        .bury_needs_verification(&nv_rcpt.id, "采集途中中断，写入未知", now + 1)
        .expect("bury nv");

    let open_panel = |cx: &mut TestAppContext| {
        let ui = cx.update(|cx| {
            UiContext::new(flowy_ui::ThemeOptions::default(), false, cx)
        });
        let mut window_slot = None;
        let mut panel_slot = None;
        cx.update(|cx| {
            let slot = &mut panel_slot;
            let root_panel = root.clone();
            let bounds = gpui::Bounds::centered(
                None,
                gpui::size(gpui::px(900.), gpui::px(640.)),
                cx,
            );
            let handle = cx
                .open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(
                            bounds,
                        )),
                        ..gpui::WindowOptions::default()
                    },
                    move |window, cx| {
                        let built = cx.new(|cx| {
                            StudioPanel::new(
                                crate::test_support::test_studio_config(
                                    root_panel,
                                ),
                                ui,
                                window,
                                cx,
                            )
                        });
                        *slot = Some(built.clone());
                        built
                    },
                )
                .expect("window");
            window_slot = Some(handle);
        });
        let panel = panel_slot.expect("panel");
        let handle = window_slot.expect("window");
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        panel.update(&mut vcx, |panel, cx| {
            while panel.agent.is_initializing() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let updates = panel.agent.drain_updates();
            if !updates.is_empty() {
                panel.process_agent_updates(updates, cx);
            }
            panel.open_session("r-nv-bug", cx);
            panel.sync_receipts();
            panel.refresh_board_snapshot();
            cx.notify();
        });
        vcx.run_until_parked();
        (panel, vcx)
    };

    let (panel, mut vcx) = open_panel(cx);
    let nv_event_key = panel.update(&mut vcx, |panel, cx| {
        let items = panel.agent.session_attention_items("r-nv-bug");
        let nv = items
            .iter()
            .find(|i| i.receipt_id.as_deref() == Some(nv_rcpt.id.as_str()))
            .expect("initial needs_verification receipt attention");
        assert!(
            panel
                .popover_visible_receipts(&[])
                .iter()
                .any(|(r, _)| r.id == nv_rcpt.id),
            "before dismiss: nv receipt appears in queue receipts"
        );
        panel.dismiss_attention("w-nv".into(), nv.event_key.clone(), cx);
        nv.event_key.clone()
    });
    vcx.run_until_parked();

    let assert_nv_filtered = |p: &StudioPanel, phase: &str| {
        assert!(
            p.agent
                .session_attention_items("r-nv-bug")
                .iter()
                .all(|i| i.event_key != nv_event_key),
            "{phase}: dismissed attention key must stay cleared"
        );
        assert!(
            p.agent
                .session_attention_items("r-nv-bug")
                .iter()
                .any(|i| i.owner_session_id == "w-other"),
            "{phase}: sibling failed worker must remain active"
        );
        assert!(
            p.popover_visible_receipts(&[])
                .iter()
                .all(|(r, _)| r.id != nv_rcpt.id),
            "{phase}: dismissed receipt must be filtered from popover receipts"
        );
        assert!(
            p.popover_works
                .current_receipts
                .iter()
                .chain(p.popover_works.other_receipts.iter())
                .all(|(r, _)| r.id != nv_rcpt.id),
            "{phase}: dismissed receipt must not appear in popover snapshot"
        );
        let group = p
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == "r-nv-bug")
            .expect("board group");
        assert!(
            group.branches.iter().all(|b| {
                !matches!(
                    &b.phase,
                    crate::ports::BranchPhase::Queued { receipt_id, .. }
                        if receipt_id == &nv_rcpt.id
                )
            }),
            "{phase}: dismissed receipt must not appear as Queued branch on Board"
        );
    };

    panel.update(&mut vcx, |p, _| {
        assert_nv_filtered(p, "immediately-after-dismiss");
    });

    // Cold restart with fresh AgentHandle & StudioPanel over same isolated root.
    drop(vcx);
    drop(panel);
    let (panel2, mut vcx2) = open_panel(cx);
    panel2.update(&mut vcx2, |p, _| {
        assert_nv_filtered(p, "after-cold-restart");
        let raw = queue.all().expect("read acceptance journal");
        assert!(
            raw.iter()
                .any(|r| r.id == nv_rcpt.id && r.needs_verification && r.dead),
            "acceptance journal history must be preserved untouched"
        );
    });

    // A brand-new NeedsVerification receipt on w-nv must highlight again.
    let nv_rcpt_2 = queue
        .accept_strict(
            "w-nv",
            "再次抓取今日新闻简报",
            Some("req-nv-2"),
            now + 10,
        )
        .expect("accept nv2");
    queue
        .take(&nv_rcpt_2.id, "att-nv-2", now + 10, 60_000)
        .expect("take nv2")
        .expect("claimed nv2");
    queue
        .bury_needs_verification(&nv_rcpt_2.id, "第二次写入中断", now + 11)
        .expect("bury nv2");
    panel2.update(&mut vcx2, |p, _| {
        p.sync_receipts();
        p.refresh_board_snapshot();
        assert!(
            p.popover_visible_receipts(&[])
                .iter()
                .any(|(r, _)| r.id == nv_rcpt_2.id),
            "new receipt must appear in queue"
        );
        let group = p
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == "r-nv-bug")
            .expect("board group");
        assert!(
            group.branches.iter().any(|b| {
                matches!(
                    &b.phase,
                    crate::ports::BranchPhase::Queued { receipt_id, .. }
                        if receipt_id == &nv_rcpt_2.id
                )
            }),
            "new receipt must highlight on Board"
        );
    });

    drop(vcx2);
    drop(panel2);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn s2_t4a_board_global_and_speech_localize_keys_in_zh_and_en(
    cx: &TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-s2-t4a-board-key");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sessions")).expect("sessions dir");
    std::fs::write(
        root.join("sessions").join("history.json"),
        serde_json::json!({
            "active": "r-board-leak",
            "sessions": [
                {
                    "id": "r-board-leak",
                    "title": "科技新闻简报",
                    "titled": true,
                    "updated_at": 600,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": [
                        {
                            "id": "u-1",
                            "role": "user",
                            "content": [{"type": "text", "text": "查一下今天科技新闻并全文贴出来"}],
                            "source": {"kind": "user"}
                        },
                        {
                            "id": "a-1",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "chat.no_full_text_available"}],
                            "source": {"kind": "model", "provider": "mock", "model": "lite"}
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let ui = cx.update(|cx| {
        UiContext::new(flowy_ui::ThemeOptions::default(), false, cx)
    });
    let mut window_slot = None;
    let mut panel_slot = None;
    cx.update(|cx| {
        let slot = &mut panel_slot;
        let root_panel = root.clone();
        let bounds = gpui::Bounds::centered(
            None,
            gpui::size(gpui::px(1200.), gpui::px(1600.)),
            cx,
        );
        let handle = cx
            .open_window(
                gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                    ..gpui::WindowOptions::default()
                },
                move |window, cx| {
                    let built = cx.new(|cx| {
                        StudioPanel::new(
                            crate::test_support::test_studio_config(root_panel),
                            ui,
                            window,
                            cx,
                        )
                    });
                    *slot = Some(built.clone());
                    built
                },
            )
            .expect("open window");
        window_slot = Some(handle);
    });
    let panel = panel_slot.expect("panel");
    let handle = window_slot.expect("window");
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    let draw = |vcx: &mut VisualTestContext| {
        for _ in 0..4 {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        vcx.run_until_parked();
    };
    panel.update(&mut vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let updates = panel.agent.drain_updates();
        if !updates.is_empty() {
            panel.process_agent_updates(updates, cx);
        }
        panel.open_session("r-board-leak", cx);
        panel.set_surface(StudioSurface::Board, cx);
        panel.board_state.board_width_px = 1200.0;
        panel.refresh_board_snapshot();
        let group = panel
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == "r-board-leak")
            .expect("r-board-leak must load into board_snapshot");
        assert_eq!(
            group.assistant_summary.as_deref(),
            Some("chat.no_full_text_available")
        );
        panel.enter_board_session("r-board-leak".to_owned(), cx);
        assert_eq!(
            panel
                .active_board_session_group()
                .map(|g| g.session_id.as_str()),
            Some("r-board-leak")
        );
        cx.notify();
    });
    draw(&mut vcx);

    for locale in [flowy_i18n::Locale::ZhCn, flowy_i18n::Locale::En] {
        let mut expected_i18n = I18n::embedded("Flowy");
        expected_i18n.set_locale(locale);
        let expected_summary = expected_i18n.t("chat.no_full_text_available");
        assert!(
            !expected_summary.is_empty() && !expected_summary.contains("chat."),
            "expected localized text for {locale:?}, got {expected_summary}"
        );

        // 1. Global overview task row subline must localize without raw key leak.
        panel.update(&mut vcx, |panel, cx| {
            let mut next = I18n::embedded("Flowy");
            next.set_locale(locale);
            panel.sync_i18n(next, cx);
            panel.board_state.board_width_px = 1200.0;
            panel.enter_board_global(cx);
            panel.refresh_board_snapshot();
            cx.notify();
        });
        draw(&mut vcx);

        let global_leaked: Vec<_> = vcx.update(|window, _| {
            window
                .elements()
                .into_iter()
                .filter(|el| {
                    el.label().is_some_and(|l| {
                        l.contains("chat.no_full_text_available")
                            || l.contains("board.")
                    })
                })
                .collect()
        });
        assert!(
            global_leaked.is_empty(),
            "raw i18n key must never render on Global Board ({locale:?}): {global_leaked:?}"
        );
        let global_localized_hits: Vec<_> = vcx.update(|window, _| {
            window
                .find_all_by_role(gpui::Role::Status)
                .into_iter()
                .filter(|el| {
                    el.visible()
                        && el
                            .label()
                            .is_some_and(|l| l.contains(&expected_summary))
                })
                .collect()
        });
        assert!(
            !global_localized_hits.is_empty(),
            "Global Board task subline must expose localized summary Status label ({locale:?})"
        );

        // 2. Single-Session topology router speech must sanitize live_excerpt without raw key leak.
        panel.update(&mut vcx, |panel, cx| {
            panel.enter_board_session("r-board-leak".to_owned(), cx);
            panel.refresh_board_snapshot();
            cx.notify();
        });
        draw(&mut vcx);

        assert!(
            vcx.debug_bounds("board-router-speech").is_some(),
            "board-router-speech selector must be mounted ({locale:?})"
        );
        let leaked: Vec<_> = vcx.update(|window, _| {
            window
                .elements()
                .into_iter()
                .filter(|el| {
                    el.label().is_some_and(|l| {
                        l.contains("chat.no_full_text_available")
                            || l.contains("board.")
                    })
                })
                .collect()
        });
        assert!(
            leaked.is_empty(),
            "raw i18n key must never render on Single-Session Board ({locale:?}): {leaked:?}"
        );
        let hits: Vec<_> = vcx.update(|window, _| {
            window
                .find_all_by_role(gpui::Role::Status)
                .into_iter()
                .filter(|el| {
                    el.visible()
                        && el
                            .label()
                            .is_some_and(|l| l.contains(&expected_summary))
                })
                .collect()
        });
        assert!(
            !hits.is_empty(),
            "localized board-router-speech must render and expose Status aria_label ({locale:?})"
        );

        let sanitized_trunc = crate::sanitize_user_facing_summary(
            "chat.full_text_truncated_open_file:brief.md",
            &|k| expected_i18n.t(k),
        );
        assert!(
            sanitized_trunc.contains("brief.md")
                && !sanitized_trunc.contains("chat.full_text_truncated"),
            "truncated file hint must localize cleanly ({locale:?}): {sanitized_trunc}"
        );
        assert_eq!(
            crate::sanitize_user_facing_summary(
                "chat.no_full_text_available",
                &|k| expected_i18n.t(k),
            ),
            expected_summary
        );
    }

    drop(vcx);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr4_unavailable_workspace_blocks_continue_in_new_chat_without_losing_draft(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "pr4-unavail-handoff");
    let bound_dir = root.join("legacy-bound-project");
    std::fs::create_dir_all(&bound_dir).expect("create legacy bound dir");
    let bound_dir = std::fs::canonicalize(&bound_dir).expect("canonicalize");
    let clean_bound = crate::workspaces::strip_verbatim_prefix(&bound_dir);

    let legacy_id = panel.update(cx, |panel, cx| {
        panel
            .agent
            .set_workspace_for_new_sessions(Some(AgentWorkspace {
                project_id: "proj-legacy".into(),
                root: clean_bound.clone(),
            }));
        panel.agent.set_origin_for_new_sessions(
            flowy_agent::SessionOrigin::Project {
                project_id: Some("proj-legacy".into()),
            },
        );
        let sid = panel.agent.create_session().expect("create legacy project");
        assert_eq!(
            panel.agent.session_role(&sid),
            flowy_agent::SessionRole::Standard
        );
        panel.open_session(&sid, cx);
        panel.fill_prompt("keep my draft when folder vanishes", cx);
        sid
    });

    std::fs::remove_dir_all(&clean_bound).expect("remove bound dir");

    panel.update(cx, |panel, cx| {
        let count_before = panel.agent.list_sessions().len();
        assert_eq!(
            panel.continue_legacy_in_new_chat(cx),
            Err("project.folder_unavailable"),
            "handoff with deleted bound directory must fail closed"
        );
        assert_eq!(panel.notice, Some("project.folder_unavailable"));
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(legacy_id.as_str()),
            "failed handoff must stay cleanly on the legacy session"
        );
        assert_eq!(
            panel.agent.list_sessions().len(),
            count_before,
            "failed handoff must not create a broken Router session"
        );
        assert_eq!(
            visible_prompt(panel, cx),
            "keep my draft when folder vanishes",
            "user draft must survive failed handoff"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr4_legacy_standard_preserves_history_cards_and_stop_and_hands_off_to_router(
    cx: &mut TestAppContext,
) {
    let root =
        crate::test_support::temp_test_path("flowy-studio-pr4-legacy-handoff");
    let bound_dir = root.join("legacy-workspace");
    std::fs::create_dir_all(&bound_dir).expect("create bound dir");
    let clean_bound = crate::workspaces::strip_verbatim_prefix(
        &std::fs::canonicalize(&bound_dir).expect("canonicalize"),
    );
    let sessions_dir = root.join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("sessions dir");

    let approval_card = flowy_agent::PendingCard::ToolApproval {
        card_id: "legacy-card-1".into(),
        tool_name: "powershell".into(),
        command_preview: "Remove-Item temp.log".into(),
        args_hash: "legacy-hash-1".into(),
        risk_reason: "modifies local files".into(),
        target_summary: "temp.log".into(),
        created_at_ms: 1_760_000_000_500,
    };

    std::fs::write(
        sessions_dir.join("history.json"),
        serde_json::json!({
            "version": 1,
            "sessions": [
                {
                    "id": "legacy-std-1",
                    "title": "Legacy Standard Task",
                    "titled": true,
                    "updated_at": 1_760_000_000_600_u64,
                    "origin": { "kind": "project", "project_id": "proj-old" },
                    "workspace": { "root": clean_bound },
                    "status": { "kind": "waiting_for_user" },
                    "pending_cards": [approval_card],
                    "messages": [
                        {
                            "id": "u-legacy-1",
                            "role": "user",
                            "content": [{ "type": "text", "text": "旧版历史提问" }],
                            "source": { "kind": "user" }
                        },
                        {
                            "id": "a-legacy-1",
                            "role": "assistant",
                            "content": [{ "type": "text", "text": "旧版历史回复" }],
                            "source": { "kind": "user" }
                        }
                    ]
                }
            ]
        })
        .to_string(),
    )
    .expect("write legacy history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());

    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                drawer_width: 360.0,
                ..crate::test_support::test_studio_config(root.clone())
            },
            ui,
            window,
            cx,
        )
    });

    panel.update(cx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.cloud_ready = true;
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.open_session("legacy-std-1", cx);

        // (a) Full history restored & visible on legacy Standard session.
        assert_eq!(
            panel.agent.session_role("legacy-std-1"),
            flowy_agent::SessionRole::Standard
        );
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert!(panel.agent.session_lines("legacy-std-1").iter().any(|l| {
            matches!(l, flowy_agent::ChatLine::User { text, .. } if text == "旧版历史提问")
        }));
        assert!(panel.agent.session_lines("legacy-std-1").iter().any(|l| {
            matches!(l, flowy_agent::ChatLine::Assistant { text, .. } if text == "旧版历史回复")
        }));

        // (b) Pending confirmation card is visible and resolvable on legacy Standard.
        let cards = panel.agent.root_pending_cards("legacy-std-1");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].card.card_id(), "legacy-card-1");
        panel.resolve_pending_card(
            "legacy-std-1".into(),
            "legacy-std-1".into(),
            "legacy-card-1".into(),
            flowy_agent::CardSelection::DenyTool { reason: None },
            cx,
        );
    });
    cx.run_until_parked();

    let inflight_rcpt = panel.update(cx, |panel, cx| {
        assert!(
            panel.agent.root_pending_cards("legacy-std-1").is_empty(),
            "legacy Standard pending confirmation card must still resolve cleanly"
        );

        // (c) Stopping in-flight legacy work (including queued legacy receipt) still works.
        let rcpt = queue
            .accept(
                Some("legacy-std-1"),
                "in-flight legacy queued work",
                1_760_000_000_700,
            )
            .expect("seed legacy queued receipt");
        assert!(
            panel
                .agent
                .session_stop_targets("legacy-std-1")
                .iter()
                .any(|t| matches!(&t.target, flowy_agent::TaskTarget::Receipt(id) if id == &rcpt.id)),
            "legacy Standard stop targets must include queued legacy receipt"
        );
        panel.stop_all_conversation_tasks(cx);
        rcpt
    });
    cx.run_until_parked();

    let new_router_id = panel.update(cx, |panel, cx| {
        assert_eq!(
            panel.agent.receipt_state(&inflight_rcpt.id),
            Some(flowy_agent::ReceiptState::Cancelled),
            "stop on legacy Standard session must cancel in-flight legacy work"
        );

        // (d) New prompt on legacy Standard MUST NOT execute on Standard; draft stays intact.
        let lines_before = panel.agent.session_lines("legacy-std-1").len();
        panel.fill_prompt("draft carried into new router chat", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, Some("chat.legacy_session_handoff_hint"));
        assert_eq!(
            panel.agent.session_lines("legacy-std-1").len(),
            lines_before,
            "retired Standard send must not append a live turn"
        );
        assert_eq!(
            visible_prompt(panel, cx),
            "draft carried into new router chat"
        );

        // (e) "Continue in new chat" creates/switches to a Router reusing bound dir + draft,
        // clears stale legacy draft_quotes (O-11), and is idempotent on double-click (R-13).
        panel.draft_quotes.insert(
            "legacy-std-1".to_owned(),
            crate::quote::ActiveQuote::plain(
                crate::quote::QuoteRole::User,
                "stale quote",
            ),
        );
        let rid = panel
            .continue_legacy_in_new_chat(cx)
            .expect("continue in new chat");
        let session_count = panel.agent.list_sessions().len();
        assert_eq!(panel.continue_legacy_in_new_chat(cx), Ok(rid.clone()));
        assert_eq!(panel.agent.list_sessions().len(), session_count);
        assert!(!panel.draft_quotes.contains_key("legacy-std-1"));
        assert_ne!(rid, "legacy-std-1");
        assert_eq!(panel.notice, None);
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(rid.as_str())
        );
        assert_eq!(
            panel.agent.session_role(&rid),
            flowy_agent::SessionRole::Router
        );
        assert_eq!(
            panel.agent.session_bound_workspace(&rid),
            Some(clean_bound.clone())
        );
        assert_eq!(
            visible_prompt(panel, cx),
            "draft carried into new router chat"
        );

        // Sending in the handed-off Router session succeeds cleanly.
        panel.send_prompt(cx);
        rid
    });
    cx.run_until_parked();

    panel.update(cx, |panel, _| {
        assert!(
            panel.agent.session_lines(&new_router_id).iter().any(|l| {
                matches!(l, flowy_agent::ChatLine::User { text, .. } if text == "draft carried into new router chat")
            }),
            "handed-off Router session must accept and run the preserved draft"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr4_legacy_background_task_unifies_survives_restart_and_exits_when_settled(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path(
        "flowy-studio-pr4-unified-legacy-bg",
    );
    let sessions_dir = root.join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("sessions dir");

    let approval_card = flowy_agent::PendingCard::ToolApproval {
        card_id: "legacy-bg-card-1".into(),
        tool_name: "powershell".into(),
        command_preview: "Get-ChildItem".into(),
        args_hash: "bg-hash-1".into(),
        risk_reason: "inspects workspace".into(),
        target_summary: "workspace".into(),
        created_at_ms: 1_760_000_000_500,
    };

    std::fs::write(
        sessions_dir.join("history.json"),
        serde_json::json!({
            "version": 1,
            "sessions": [
                {
                    "id": "r-active-1",
                    "title": "Active Router Chat",
                    "titled": true,
                    "updated_at": 1_760_000_000_900_u64,
                    "role": "router",
                    "status": { "kind": "idle" },
                    "messages": [{
                        "id": "u-r-1",
                        "role": "user",
                        "content": [{ "type": "text", "text": "当前主对话" }],
                        "source": { "kind": "user" }
                    }]
                },
                {
                    "id": "legacy-bg-1",
                    "title": "Legacy In-Flight Job",
                    "titled": true,
                    "updated_at": 1_760_000_000_800_u64,
                    "status": { "kind": "waiting_for_user" },
                    "pending_cards": [approval_card],
                    "messages": [{
                        "id": "u-l-1",
                        "role": "user",
                        "content": [{ "type": "text", "text": "旧版后台任务" }],
                        "source": { "kind": "user" }
                    }]
                }
            ]
        })
        .to_string(),
    )
    .expect("write history");

    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let legacy_rcpt = queue
        .accept(
            Some("legacy-bg-1"),
            "pending legacy work",
            1_760_000_000_850,
        )
        .expect("seed legacy receipt");

    let open_studio = |cx: &mut TestAppContext| {
        let p = open_panel(cx, |window, cx| {
            let ui =
                UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
            StudioPanel::new(
                StudioConfig {
                    drawer_width: 360.0,
                    ..crate::test_support::test_studio_config(root.clone())
                },
                ui,
                window,
                cx,
            )
        });
        p.update(cx, |panel, cx| {
            while panel.agent.is_initializing() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panel.open_session("r-active-1", cx);
            panel.sync_receipts();
            panel.refresh_popover_works();
        });
        p
    };

    // 1. Before restart: active legacy work folds cleanly into the unified
    //    `other_works` + `other_receipts` lists (no parallel legacy-only bucket).
    let panel1 = open_studio(cx);
    cx.read_entity(&panel1, |panel, _| {
        let snap = &panel.popover_works;
        assert!(
            snap.other_works.iter().any(|(_, w)| {
                w.work_id == "legacy-bg-1"
                    && w.root_session_id == "legacy-bg-1"
                    && w.state == flowy_agent::ChildWorkState::AwaitingApproval
            }),
            "legacy waiting session must fold into unified other_works: {snap:?}"
        );
        assert!(
            snap.other_receipts
                .iter()
                .any(|(r, _)| r.id == legacy_rcpt.id),
            "legacy receipt must fold into unified other_receipts: {snap:?}"
        );
        let pill = panel
            .router_bg_pill_summary()
            .expect("unified background pill must surface active legacy work");
        assert_eq!(pill.tone, crate::router_works::BgPillTone::Attention);
        assert_eq!(pill.count, 2);
    });

    // 2. Simulate crash / cold restart over the same store root.
    drop(panel1);
    let panel2 = open_studio(cx);
    panel2.update(cx, |panel, cx| {
        let snap = &panel.popover_works;
        assert!(
            snap.other_works
                .iter()
                .any(|(_, w)| w.work_id == "legacy-bg-1"),
            "active legacy task must survive restart in unified task list: {snap:?}"
        );
        assert!(
            snap.other_receipts
                .iter()
                .any(|(r, _)| r.id == legacy_rcpt.id),
            "unsettled legacy receipt must survive restart in unified task list: {snap:?}"
        );

        // 3. Settle the last remaining legacy work (cancel card + cancel receipt).
        panel.resolve_pending_card(
            "legacy-bg-1".into(),
            "legacy-bg-1".into(),
            "legacy-bg-card-1".into(),
            flowy_agent::CardSelection::DenyTool { reason: None },
            cx,
        );
        panel.cancel_receipt(&legacy_rcpt.id, cx);
    });
    cx.run_until_parked();

    panel2.update(cx, |panel, _| {
        for _ in 0..300 {
            panel.sync_receipts();
            panel.refresh_popover_works();
            if panel.popover_works.total_count() == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let snap = &panel.popover_works;
        assert!(
            snap.other_works
                .iter()
                .all(|(_, w)| w.work_id != "legacy-bg-1"),
            "settled legacy task must exit unified task list: {snap:?}"
        );
        assert_eq!(
            snap.total_count(),
            0,
            "once last legacy task settles, unified active view must be empty: {snap:?}"
        );
        assert!(
            panel.router_bg_pill_summary().is_none(),
            "background pill must disappear cleanly once last legacy task settles"
        );
    });

    drop(panel2);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr4_r12_awaiting_approval_legacy_row_hides_stop_button_and_r13_project_without_workspace_fails_closed(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-studio-pr4-r12-r13");
    let sessions_dir = root.join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("create sessions dir");

    let wait_card = flowy_agent::PendingCard::ToolApproval {
        card_id: "legacy-wait-card-1".into(),
        tool_name: "powershell".into(),
        command_preview: "Remove-Item temp".into(),
        args_hash: "hash-r12".into(),
        risk_reason: "destructive command".into(),
        target_summary: "delete temp".into(),
        created_at_ms: 1_760_000_000_550,
    };

    // Persist two legacy Standard sessions:
    // 1. `legacy-wait-1`: parked at PendingCard::ToolApproval (`awaiting_approval`).
    // 2. `legacy-proj-no-ws`: Project origin with missing `workspace: None` (R-13).
    std::fs::write(
        sessions_dir.join("history.json"),
        serde_json::json!({
            "version": 1,
            "active": "legacy-proj-no-ws",
            "sessions": [
                {
                    "id": "legacy-wait-1",
                    "title": "Legacy Waiting Approval",
                    "titled": true,
                    "updated_at": 1_760_000_000_500_u64,
                    "status": { "kind": "waiting_for_user" },
                    "origin": { "kind": "home" },
                    "messages": [],
                    "pending_cards": [wait_card]
                },
                {
                    "id": "legacy-proj-no-ws",
                    "title": "Legacy Project Without Workspace",
                    "titled": true,
                    "updated_at": 1_760_000_000_600_u64,
                    "status": { "kind": "completed" },
                    "origin": { "kind": "project", "project_id": "proj-missing-ws" },
                    "messages": []
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");

    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                drawer_width: 360.0,
                ..crate::test_support::test_studio_config(root.clone())
            },
            ui,
            window,
            cx,
        )
    });

    panel.update(vcx, |panel, cx| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panel.open_session("legacy-proj-no-ws", cx);
        panel.sync_receipts();
        panel.refresh_popover_works();

        // R-13: legacy Project session lacking workspace must fail closed and
        // never silently downgrade to a Home Router session.
        let count_before = panel.agent.list_sessions().len();
        panel.fill_prompt("preserve draft when project workspace missing", cx);
        assert_eq!(
            panel.continue_legacy_in_new_chat(cx),
            Err("project.folder_unavailable")
        );
        assert_eq!(panel.notice, Some("project.folder_unavailable"));
        assert_eq!(panel.agent.list_sessions().len(), count_before);
        assert_eq!(
            visible_prompt(panel, cx),
            "preserve draft when project workspace missing"
        );

        // R-12: folded `awaiting_approval` legacy row is NOT cancellable via Stop,
        // whereas a running legacy row and an awaiting child Worker stay cancellable.
        let (_, legacy_wait_work) = panel
            .popover_works
            .other_works
            .iter()
            .find(|(_, w)| w.work_id == "legacy-wait-1")
            .expect("legacy awaiting row folded into unified other_works");
        assert_eq!(
            legacy_wait_work.state,
            flowy_agent::ChildWorkState::AwaitingApproval
        );
        assert_eq!(legacy_wait_work.work_id, legacy_wait_work.root_session_id);
        assert!(
            !crate::router_works::is_work_row_cancellable(legacy_wait_work),
            "folded awaiting_approval legacy row must hide Stop button"
        );

        let mut running_legacy = legacy_wait_work.clone();
        running_legacy.state = flowy_agent::ChildWorkState::Running;
        assert!(
            crate::router_works::is_work_row_cancellable(&running_legacy),
            "running legacy row must keep Stop button"
        );

        let mut child_waiting_worker = legacy_wait_work.clone();
        child_waiting_worker.work_id = "w-child-1".to_owned();
        assert!(
            crate::router_works::is_work_row_cancellable(&child_waiting_worker),
            "child Worker awaiting_approval row must keep Stop button"
        );

        // Open the unified background tasks popover and verify the rendered UI
        // mounts the popover while omitting the Stop button on the folded
        // `awaiting_approval` legacy row.
        panel.toggle_popover(ActivePopover::BgTasks);
        cx.notify();
    });
    vcx.refresh().expect("render popover");
    assert!(
        vcx.debug_bounds("bg-tasks-scroll").is_some(),
        "background tasks popover must actually render before asserting button absence"
    );
    assert!(
        vcx.debug_bounds("bg-other-work-stop-0").is_none(),
        "Stop button must not render for folded awaiting_approval legacy row"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn inspect_request_from_closed_drawer_opens_diagnostics_focuses_warn_span_and_copies_turn_error(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "inspect-request-diagnostics");
    let mut vcx = VisualTestContext::from_window(cx.windows()[0], cx);

    let sid = panel.update(&mut vcx, |panel, cx| {
        let sid = panel.agent.create_session().expect("create session");
        panel.open_session(&sid, cx);
        panel.close_drawer(cx);
        assert!(!panel.drawer_open);
        assert!(
            panel.cached_diagnostics.is_none(),
            "cached_diagnostics must stay None while drawer and trace modal are closed"
        );
        panel.status = flowy_agent::TurnStatus::Error {
            message: "upstream 401 Authorization: Bearer sk-live-secret-token-1234567890".into(),
        };
        panel.refresh_working(cx);
        sid
    });

    // Emit InspectRequest through the decoupled ChatFeed event channel while
    // the drawer is closed.
    panel.update(&mut vcx, |panel, cx| {
        panel.feed.update(cx, |_, cx| {
            cx.emit(crate::ports::InspectRequest::Diagnostics {
                session_id: Some(sid.clone()),
                sub_view: crate::ports::DiagnosticsSubView::Calls,
                filter: Some(crate::ports::TraceFilter::WarnAndError),
                focus: Some(crate::ports::InspectFocus::TurnError),
            });
        });
    });
    vcx.run_until_parked();

    panel.update(&mut vcx, |panel, cx| {
        assert!(
            panel.drawer_open,
            "InspectRequest from ChatFeed must auto-open a closed drawer"
        );
        assert_eq!(
            *panel.drawer_deck.active(),
            crate::drawer::DrawerTabId::Diagnostics
        );
        assert_eq!(
            panel.diagnostics_sub_view,
            crate::ports::DiagnosticsSubView::Calls
        );
        assert_eq!(panel.trace_filter, crate::ports::TraceFilter::WarnAndError);
        assert!(
            panel.cached_diagnostics.is_some(),
            "cached_diagnostics must populate on demand when Diagnostics opens"
        );

        panel.copy_active_turn_error(cx);
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        assert!(
            !copied.contains("sk-live-secret-token-1234567890"),
            "copy_active_turn_error must redact secrets before writing clipboard: {copied}"
        );
        assert!(
            copied.contains("[REDACTED]"),
            "copy_active_turn_error should preserve [REDACTED] marker: {copied}"
        );

        panel.close_drawer(cx);
        assert!(
            panel.cached_diagnostics.is_none(),
            "closing the drawer must release cached_diagnostics back to None"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn composer_context_ring_hidden_on_home_and_opens_diagnostics_context_in_chat(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "composer-context-ring");
    let mut vcx = VisualTestContext::from_window(cx.windows()[0], cx);

    // Home surface must never render the composer context ring.
    vcx.refresh().expect("render home");
    assert!(
        vcx.debug_bounds("composer-context-ring").is_none(),
        "Home surface must hide composer context ring"
    );

    // Empty Chat session (0 messages) must still keep the ring hidden.
    panel.update(&mut vcx, |panel, cx| {
        let empty_sid = panel
            .agent
            .create_router_session()
            .expect("create router session");
        panel.open_session(&empty_sid, cx);
        panel.set_surface(StudioSurface::Chat, cx);
        panel.refresh_board_snapshot();
        assert!(!panel.agent.has_messages());
    });
    vcx.refresh().expect("render empty chat");
    assert!(
        vcx.debug_bounds("composer-context-ring").is_none(),
        "empty Chat session must hide composer context ring"
    );

    // Submitting a real message transitions to active Chat with messages and
    // populates the cached Router context report -> ring renders & opens Diagnostics -> Context.
    panel.update(&mut vcx, |panel, cx| {
        panel.cloud_ready = true;
        panel.close_drawer(cx);
        panel.fill_prompt("summarize quarterly metrics", cx);
        panel.send_prompt(cx);
    });
    vcx.run_until_parked();
    panel.update(&mut vcx, |panel, cx| {
        panel.refresh_chat(cx);
        panel.refresh_board_snapshot();
        assert_eq!(panel.surface, StudioSurface::Chat);
        assert!(panel.agent.has_messages());
        assert!(!panel.drawer_open);
        assert!(panel.cached_active_context_reports.is_some());
    });
    vcx.refresh().expect("render active chat with ring");
    // Second frame ensures ComposerView repaints after StudioPanel pushes sync_state.
    vcx.refresh().expect("render composer synced context ring");

    let ring_bounds = vcx
        .debug_bounds("composer-context-ring")
        .expect("active Chat with messages must render composer-context-ring");
    vcx.simulate_click(ring_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();

    panel.update(&mut vcx, |panel, _| {
        assert!(
            panel.drawer_open,
            "clicking composer context ring must open right drawer"
        );
        assert_eq!(
            *panel.drawer_deck.active(),
            crate::drawer::DrawerTabId::Diagnostics
        );
        assert_eq!(
            panel.diagnostics_sub_view,
            crate::ports::DiagnosticsSubView::Context
        );
        assert!(
            panel.cached_active_context_reports.is_some(),
            "Diagnostics -> Context must keep cached_active_context_reports populated"
        );
    });

    // Closed-drawer mid-turn telemetry path: when `telemetry_revision` drifts
    // ahead of `last_context_telemetry_revision`, a non-structural Session
    // update with unchanged status must refresh `cached_active_context_reports`
    // and re-sync the composer context ring even while the drawer stays closed.
    panel.update(&mut vcx, |panel, cx| {
        panel.close_drawer(cx);
        assert!(!panel.drawer_open);
        let active_sid = panel
            .agent
            .active_session_id()
            .expect("active session id");
        panel.cached_active_context_reports = None;
        let gen_before = panel.board_generation;
        panel.last_context_telemetry_revision =
            panel.agent.telemetry_revision().wrapping_add(1);
        panel.process_agent_updates(
            vec![flowy_agent::AgentUpdate::Session { id: active_sid }],
            cx,
        );
        assert!(
            panel.board_generation > gen_before,
            "telemetry revision drift must trigger refresh_board_snapshot while drawer is closed"
        );
        assert_eq!(
            panel.last_context_telemetry_revision,
            panel.agent.telemetry_revision()
        );
        assert!(
            panel.cached_active_context_reports.is_some(),
            "closed-drawer telemetry refresh must repopulate cached_active_context_reports"
        );
    });
    vcx.refresh()
        .expect("re-render composer after telemetry refresh");
    vcx.refresh().expect("sync refreshed context ring");
    assert!(
        vcx.debug_bounds("composer-context-ring").is_some(),
        "composer context ring must remain mounted after closed-drawer telemetry refresh"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn conversation_automations_trigger_dot_priority_popover_cancel_and_open_helper(
    cx: &mut TestAppContext,
) {
    use flowy_automation::schedule::{
        CalendarFrequency, CalendarRule, TriggerSpec,
    };
    use flowy_automation::{
        Access, Action, Automation, AutomationId, PausedReason, Run, RunId,
        RunStatus,
    };

    let root = crate::test_support::temp_test_path("flowy-studio-auto-topbar");
    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });

    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&events);
    vcx.update(|_, cx| {
        cx.subscribe(&panel, move |_, event: &StudioEvent, _| {
            if let StudioEvent::Automation(action) = event {
                sink.borrow_mut().push(action.as_ref().clone());
            }
        })
        .detach();
    });

    let make_auto = |title: &str, paused_reason: Option<PausedReason>| {
        let enabled = paused_reason.is_none();
        Automation {
            id: AutomationId::generate(),
            conversation_id: "conv-1".to_owned(),
            title: title.to_owned(),
            action: Action::AgentTask {
                prompt: "check".to_owned(),
            },
            trigger: TriggerSpec::Calendar(CalendarRule {
                time_zone: "Etc/UTC".parse().unwrap(),
                local_time: chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                frequency: CalendarFrequency::Daily,
            }),
            access: Access::Read,
            enabled,
            paused_reason,
            grant: None,
            next_run_at_ms: None,
            created_at_ms: 1_000,
            updated_at_ms: 1_000,
        }
    };
    let make_run = |auto_id: AutomationId, status: RunStatus| Run {
        id: RunId::generate(),
        automation_id: auto_id,
        status,
        work_id: None,
        created_at_ms: 2_000,
        started_at_ms: Some(2_000),
        finished_at_ms: (status != RunStatus::Running).then_some(3_000),
        error: None,
        output: None,
        delivered_at_ms: None,
    };

    // Mount Chat surface with a healthy automation -> trigger shown, NO status dot.
    let healthy = make_auto("Healthy", None);
    let healthy_run = make_run(healthy.id, RunStatus::Succeeded);
    panel.update(vcx, |panel, cx| {
        let sid = panel.agent.create_router_session().unwrap();
        panel.open_session(&sid, cx);
        panel.set_surface(StudioSurface::Chat, cx);
        panel.set_conversation_automations(
            vec![crate::ConversationAutomation {
                automation: healthy.clone(),
                last_run: Some(healthy_run),
            }],
            cx,
        );
    });
    vcx.refresh().expect("draw healthy trigger");
    assert!(
        vcx.debug_bounds("conversation-automations-trigger")
            .is_some()
    );
    assert!(
        vcx.debug_bounds("conversation-automations-status-dot")
            .is_none(),
        "healthy automation must not light up a status dot"
    );

    // Add a running automation alongside an unconfirmed and failed one ->
    // trigger shows 1 status dot AND opening popover exposes Cancel button.
    let failed = make_auto("Failed", None);
    let unconfirmed = make_auto("Pending", Some(PausedReason::Unconfirmed));
    let unconfirmed_id = unconfirmed.id;
    let running_auto = make_auto("Running", None);
    let running_run = make_run(running_auto.id, RunStatus::Running);
    let running_run_id = running_run.id;
    panel.update(vcx, |panel, cx| {
        panel.set_conversation_automations(
            vec![
                crate::ConversationAutomation {
                    automation: failed.clone(),
                    last_run: Some(make_run(failed.id, RunStatus::Failed)),
                },
                crate::ConversationAutomation {
                    automation: unconfirmed,
                    last_run: None,
                },
                crate::ConversationAutomation {
                    automation: running_auto,
                    last_run: Some(running_run),
                },
            ],
            cx,
        );
        // Hostile checks: unknown task ID or non-Chat surface must NOT open popover.
        panel.open_automations_popover(Some(AutomationId::generate()), cx);
        assert_eq!(
            panel.popover,
            ActivePopover::None,
            "unknown AutomationId must not open conversation automations popover"
        );
        panel.set_surface(StudioSurface::Home, cx);
        panel.open_automations_popover(Some(unconfirmed_id), cx);
        assert_eq!(
            panel.popover,
            ActivePopover::None,
            "non-Chat surface must not open conversation automations popover"
        );
        panel.set_surface(StudioSurface::Chat, cx);
        panel.open_automations_popover(Some(unconfirmed_id), cx);
        assert_eq!(panel.popover, ActivePopover::Automations);
    });
    vcx.refresh().expect("draw running popover");
    assert!(
        vcx.debug_bounds("conversation-automations-status-dot")
            .is_some(),
        "running/unconfirmed/failed automations must show status dot"
    );
    let popover_bounds = vcx
        .debug_bounds("conversation-automations-popover")
        .expect("popover container must render");
    let row_bounds: Vec<_> = [
        "conversation-automation-row-0",
        "conversation-automation-row-1",
        "conversation-automation-row-2",
    ]
    .into_iter()
    .map(|selector| {
        vcx.debug_bounds(selector)
            .expect("each popover automation row must render distinctly")
    })
    .collect();
    for bounds in &row_bounds {
        assert!(bounds.size.height > gpui::px(0.));
        assert!(bounds.size.width <= popover_bounds.size.width);
    }
    assert!(row_bounds[0].origin.y < row_bounds[1].origin.y);
    assert!(row_bounds[1].origin.y < row_bounds[2].origin.y);
    let cancel_bounds = vcx
        .debug_bounds("conversation-automation-cancel")
        .expect("running task in popover must render Cancel button");
    vcx.simulate_click(cancel_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(
        events.borrow().iter().any(|action| matches!(
            action,
            crate::AutomationUiAction::Cancel(id) if *id == running_run_id
        )),
        "clicking popover Cancel must emit AutomationUiAction::Cancel(run_id)"
    );

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn queued_followup_cancel_lossless_empty_box_pullback_and_immediate_working_refresh(
    cx: &mut TestAppContext,
) {
    use flowy_agent::{
        AttachmentReference, BranchHeartbeat, ContextReference,
        PendingRouterFollowup, PromptQuote, PromptQuoteRole, PromptSubmission,
        SkillInvocationRef,
    };

    let root =
        crate::test_support::temp_test_path("pr4-panel-followup-pullback");
    std::fs::create_dir_all(&root).expect("create test root");
    let att_file = root.join("sample.txt");
    std::fs::write(&att_file, "hello").expect("write attachment");
    let (panel, vcx) = cx.add_window_view({
        let root = root.clone();
        move |window, cx| {
            let ui =
                UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
            let config = StudioConfig {
                drawer_width: 340.0,
                ..crate::test_support::test_studio_config(root)
            };
            StudioPanel::new(config, ui, window, cx)
        }
    });
    vcx.run_until_parked();

    let (router_id, sub1, sub2) = panel.update(vcx, |panel, cx| {
        let rid = panel.agent.create_router_session().expect("router session");
        panel.open_session(&rid, cx);
        panel.set_surface(StudioSurface::Chat, cx);
        panel.agent.set_session_running_heartbeat_for_test(
            &rid,
            BranchHeartbeat::default(),
        );
        let rich_sub = PromptSubmission {
            text: "check attached summary".into(),
            display_text: None,
            skills: vec![SkillInvocationRef {
                skill_id: "flowy/excel".into(),
                display_label: "Excel".into(),
            }],
            references: vec![ContextReference::DeliverableArtifact {
                artifact_id: "art-1".into(),
                display_name: Some("Q3.xlsx".into()),
            }],
            attachments: vec![
                AttachmentReference {
                    path: att_file.clone(),
                    display_name: "sample.txt".into(),
                    mime: "text/plain".into(),
                    byte_len: 999,
                    staged: true,
                },
                AttachmentReference {
                    path: root.join("deleted.txt"),
                    display_name: "deleted.txt".into(),
                    mime: "text/plain".into(),
                    byte_len: 12,
                    staged: true,
                },
            ],
            quote: Some(PromptQuote {
                role: PromptQuoteRole::Assistant,
                excerpt: "prior conclusion".into(),
                source_message_id: None,
                attachment_summary: None,
                preview_image: None,
            }),
        };
        let sub1 = "submission-00000000000000000000000000000001".to_owned();
        let sub2 = "submission-00000000000000000000000000000002".to_owned();
        panel
            .agent
            .enqueue_router_followup_for_test(
                &rid,
                PendingRouterFollowup {
                    submission_id: sub1.clone(),
                    text: "check attached summary".into(),
                    reply_to_object_id: None,
                    created_at_ms: 100,
                    submission: Some(rich_sub),
                },
            )
            .expect("enqueue #1");
        panel
            .agent
            .enqueue_router_followup_for_test(
                &rid,
                PendingRouterFollowup {
                    submission_id: sub2.clone(),
                    text: "second queued ask".into(),
                    reply_to_object_id: None,
                    created_at_ms: 101,
                    submission: None,
                },
            )
            .expect("enqueue #2");
        panel.refresh_chat(cx);
        assert_eq!(panel.cached_queued_followups.len(), 2);
        (rid, sub1, sub2)
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // 1. Non-empty draft blocks pull-back without cancelling #1!
    panel.update(vcx, |panel, cx| {
        panel.fill_prompt("in-progress draft", cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.update(vcx, |panel, cx| {
        panel.pull_back_queued_followup(&sub1, cx);
        assert_eq!(
            panel.agent.pending_router_followups(&router_id).len(),
            2,
            "non-empty draft must keep queued follow-up intact"
        );
    });

    // 1b. Armed revision_target and submission_pending both block pull-back even on empty editor.
    panel.update(vcx, |panel, cx| {
        panel.set_prompt_text("", cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.update(vcx, |panel, cx| {
        panel.revision_target = Some(crate::composer::ActiveRevisionTarget {
            root_session_id: router_id.clone(),
            work_id: "w-1".into(),
            label: "Worker 1".into(),
        });
        panel.pull_back_queued_followup(&sub1, cx);
        assert_eq!(
            panel.agent.pending_router_followups(&router_id).len(),
            2,
            "armed revision_target must block pull-back"
        );
        panel.revision_target = None;

        panel.submission_pending = true;
        panel.pull_back_queued_followup(&sub1, cx);
        assert_eq!(
            panel.agent.pending_router_followups(&router_id).len(),
            2,
            "in-flight submission_pending must block pull-back"
        );
        panel.submission_pending = false;
    });

    // 2. Real UI click on `composer-queued-edit-0` right after clearing draft
    // (with NO extra StudioPanel::notify after TextareaState clears) must work —
    // verifying Edit button is never stuck disabled after post-send or Backspace clear!
    vcx.update(|window, cx| {
        let prompt = panel.read(cx).prompt.clone();
        prompt.update(cx, |editor, cx| {
            editor.set_value("typed then deleted", window, cx);
        });
    });
    vcx.refresh().expect("draw non-empty draft");
    let edit_disabled_bounds =
        vcx.debug_bounds("composer-queued-edit-0").expect(
            "composer-queued-edit-0 must render disabled while draft non-empty",
        );
    vcx.simulate_click(edit_disabled_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    panel.read_with(vcx, |panel, _| {
        assert_eq!(
            panel.agent.pending_router_followups(&router_id).len(),
            2,
            "clicking disabled edit button while draft non-empty must not cancel"
        );
    });
    vcx.update(|window, cx| {
        let prompt = panel.read(cx).prompt.clone();
        prompt.update(cx, |editor, cx| {
            editor.set_value("", window, cx);
        });
    });
    vcx.refresh()
        .expect("draw cleared editor without StudioPanel notify");
    let edit_bounds = vcx.debug_bounds("composer-queued-edit-0").expect(
        "composer-queued-edit-0 must render enabled after editor clears",
    );
    vcx.simulate_click(edit_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    panel.read_with(vcx, |panel, _| {
        assert_eq!(panel.agent.pending_router_followups(&router_id).len(), 1);
        assert_eq!(
            panel.active_quote.as_ref().map(|q| q.excerpt.as_str()),
            Some("prior conclusion")
        );
        assert_eq!(
            panel.notice,
            Some("composer.attachment_invalid"),
            "missing queued attachment must surface notice rather than silently vanishing"
        );
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.read_with(vcx, |panel, cx| {
        let compiled = panel.composer.read(cx).compile_submission(
            None,
            panel.active_quote.as_ref(),
            cx,
        );
        assert!(compiled.text.contains("check attached summary"));
        assert_eq!(compiled.skills.len(), 1);
        assert_eq!(compiled.skills[0].skill_id, "flowy/excel");
        assert_eq!(compiled.references.len(), 1);
        assert_eq!(compiled.attachments.len(), 1);
        assert_eq!(compiled.attachments[0].display_name, "sample.txt");
        assert_eq!(
            compiled.attachments[0].byte_len, 5,
            "pulled-back attachment byte_len must refresh from disk metadata"
        );
    });

    // 2b. Attachment-free pull-back of #2 durably flushes to composer_drafts.json!
    panel.update(vcx, |panel, cx| {
        panel.active_quote = None;
        panel.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
        });
        panel.set_prompt_text("", cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    panel.update(vcx, |panel, cx| {
        panel.pull_back_queued_followup(&sub2, cx);
        assert_eq!(panel.agent.pending_router_followups(&router_id).len(), 0);
        assert_eq!(panel.cached_queued_followups.len(), 0);
        let persisted = panel
            .composer
            .update(cx, |composer, _| composer.restore_chat_draft(&router_id));
        let (draft_content, _) =
            persisted.expect("attachment-free pulled-back draft must persist");
        assert_eq!(draft_content.text(), "second queued ask");
    });

    // 3. Re-enqueue #2 and cancel removes it and clears banner cache.
    panel.update(vcx, |panel, cx| {
        panel
            .agent
            .enqueue_router_followup_for_test(
                &router_id,
                PendingRouterFollowup {
                    submission_id: sub2.clone(),
                    text: "third queued ask".into(),
                    reply_to_object_id: None,
                    created_at_ms: 102,
                    submission: None,
                },
            )
            .expect("enqueue #3");
        panel.refresh_chat(cx);
        assert_eq!(panel.cached_queued_followups.len(), 1);
        panel.cancel_queued_followup(&sub2, cx);
        assert_eq!(panel.agent.pending_router_followups(&router_id).len(), 0);
        assert_eq!(panel.cached_queued_followups.len(), 0);
    });

    // 4. Mid-turn WorkingIndicator refreshes immediately on heartbeat change
    // while status remains TurnStatus::Running (no 1s lag).
    panel.update(vcx, |panel, cx| {
        panel.agent.set_session_running_heartbeat_for_test(
            &router_id,
            BranchHeartbeat {
                current_action: "web_fetch: https://example.com".into(),
                ..BranchHeartbeat::default()
            },
        );
        panel.refresh_chat(cx);
        let web_label = panel.working.read(cx).label_for_test().to_owned();
        assert!(
            web_label.contains(&panel.t("chat.progress_fetching_web")),
            "expected web_fetch progress label, got {web_label:?}"
        );

        panel.agent.set_session_running_heartbeat_for_test(
            &router_id,
            BranchHeartbeat {
                current_action: "writing".into(),
                ..BranchHeartbeat::default()
            },
        );
        panel.refresh_chat(cx);
        let writing_label = panel.working.read(cx).label_for_test().to_owned();
        assert!(
            writing_label.contains(&panel.t("chat.status_running")),
            "expected immediate writing->status_running refresh without waiting 1s, got {writing_label:?}"
        );
        assert_ne!(writing_label, web_label);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
