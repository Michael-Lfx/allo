use super::super::*;
use super::{open_cold_panel, open_panel, submission_panel, visible_prompt};
use flowy_agent::{AgentWorkspace, LlmConfig};
use gpui::{AppContext, TestAppContext};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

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
            super::open_opus(panel, cx);
            panel.fill_prompt("hello", cx);
            panel.send_prompt(cx);
            assert!(panel.submission_pending);
            panel.set_surface(StudioSurface::Board, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|cx| {
        panel.update(cx, |panel, cx| {
            let updates = panel.agent.drain_updates();
            panel.process_agent_updates(updates, cx);
            assert_eq!(panel.surface, StudioSurface::Board);
            panel.process_agent_updates(
                vec![flowy_agent::AgentUpdate::StorageError],
                cx,
            );
            assert_eq!(panel.notice, Some("notice.session_storage_failed"));
            assert_eq!(panel.surface, StudioSurface::Board);
        });
    });
    cx.update(|cx| panel.update(cx, StudioPanel::new_task));
    assert_eq!(notices.borrow().last(), Some(&None));
    drop(subscription);
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn switching_to_home_neither_settles_a_running_claim_nor_binds_home(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "claim-isolation");
    panel.update(cx, |panel, cx| {
        panel.agent.set_creation_enabled(true);
        let hinted = super::open_opus(panel, cx);
        let receipt = panel.agent.accept_opus_submission(&hinted, flowy_agent::PromptSubmission {
            text: "finish in hinted session".into(),
            ..Default::default()
        }).unwrap();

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
        assert_eq!(panel.agent.receipt_state(&receipt.id), Some(flowy_agent::ReceiptState::Completed));
        assert_eq!(panel.agent.active_session_id(), None);
        assert_eq!(panel.agent.list_sessions().len(), 1);
        assert_eq!(panel.agent.session_lines(&hinted).iter().filter(|line|
            matches!(line, flowy_agent::ChatLine::User { text, .. } if text == "finish in hinted session")
        ).count(), 1);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn switching_to_home_keeps_a_legacy_hint_visible_without_starting_a_turn(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "legacy-hint-isolation");
    panel.update(cx, |panel, cx| {
        let hinted = panel.agent.create_home_session().unwrap();
        panel.open_session(&hinted, cx);
        let before = panel.agent.session_lines(&hinted);
        let receipt = panel
            .agent
            .accept_deferred("finish in hinted session")
            .unwrap();
        assert_eq!(receipt.session_hint.as_deref(), Some(hinted.as_str()));
        panel.new_task(cx);
        panel.initialized = true;
        panel.refresh_pending_receipts(cx);
        assert_eq!(panel.surface, StudioSurface::Home);
        assert!(panel.agent.active_session_id().is_none());
        assert_eq!(panel.agent.list_sessions().len(), 1);
        assert_eq!(panel.agent.session_lines(&hinted), before);
        assert_legacy_receipts(panel, &[receipt]);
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
fn opus_submission_stays_with_a_when_switching_to_workspace_b(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "pr2b-switch-ab");
    let dir_a = root.join("proj-a");
    let dir_b = root.join("proj-b");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();
    let (bound_a, bound_b) = panel.update(cx, |panel, cx| {
        let a = panel.bind_draft_workspace(&dir_a, cx).unwrap();
        let sid = panel
            .agent
            .create_router_project_session(AgentWorkspace::for_root(a.clone()))
            .unwrap();
        panel.agent.bind_opus_for_test(&sid).unwrap();
        panel.open_session(&sid, cx);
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
        assert_eq!(
            panel
                .agent
                .active_workspace()
                .as_ref()
                .map(|w| w.root.as_path()),
            Some(bound_b.as_path()),
            "mid-send switch to Workspace B must not be reverted to Workspace A"
        );
        assert_eq!(visible_prompt(panel, cx), "unsent draft for B");
        // An explicit creation session must never allocate or bind a Home Router.
        let sessions = panel.agent.list_sessions();
        assert_eq!(sessions.len(), 1);
        assert!(panel.agent.primary_router_id().is_none());
        assert_eq!(panel.agent.session_bound_workspace(&sessions[0].id), Some(bound_a));
        assert_eq!(
            panel.agent.session_role(&sessions[0].id),
            flowy_agent::SessionRole::Router
        );
        panel.agent.select_session(&sessions[0].id).unwrap();
        let history = panel.agent.chat_history();
        let saw_a = history.rows.iter().any(|line| {
            matches!(line, flowy_agent::ChatLine::User { text, .. } if text == "message strictly for A")
        });
        let leaked_b = history.rows.iter().any(|line| {
            matches!(line, flowy_agent::ChatLine::User { text, .. } if text == "unsent draft for B")
        });
        assert!(saw_a, "bound opus must contain the submitted turn for A");
        assert!(
            !leaked_b,
            "unsent draft for B must not leak into the submitted turn"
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

        let before = panel.agent.list_sessions().len();
        panel.show_legacy_notice(cx);
        assert_eq!(panel.notice, Some("chat.legacy_session_handoff_hint"));
        assert_eq!(panel.agent.list_sessions().len(), before);
        assert_eq!(
            panel.agent.active_session_id().as_ref(),
            Some(&standard_id)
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

// Compare the full journal (including terminal records) with the pre-drain
// inputs. Only an explicit cancellation may remove a receipt from the UI.
fn assert_legacy_receipts(
    panel: &StudioPanel,
    expected: &[flowy_agent::AcceptedMessage],
) {
    assert!(!panel.agent.has_active_claim());
    let journal = flowy_agent::AcceptanceQueue::new(panel.store_root.clone())
        .all()
        .unwrap();
    assert_eq!(journal.len(), expected.len());
    let queued = expected.iter().filter(|r| !r.cancelled).count();
    assert_eq!(panel.pending_receipts.len(), queued);
    assert_eq!(panel.visible_receipts.len(), queued);
    for receipt in expected {
        assert_eq!(receipt.attempts, 0);
        assert!(receipt.completed_at_ms.is_none());
        assert!(journal.contains(receipt));
        if receipt.cancelled {
            assert_eq!(
                panel.agent.receipt_state(&receipt.id),
                Some(flowy_agent::ReceiptState::Cancelled)
            );
        } else {
            assert!(panel.pending_receipts.contains(receipt));
            assert!(panel.visible_receipts.contains(&(
                receipt.clone(),
                flowy_agent::ReceiptState::Queued
            )));
        }
    }
}

// Recreate the journal left by a pre-R3 cold submit, without a new Studio send.
fn seed_previous_cold_receipt(
    panel: &mut StudioPanel,
    text: &str,
    cx: &mut gpui::Context<'_, StudioPanel>,
) -> flowy_agent::AcceptedMessage {
    let scope = panel.draft_workspace.clone().map(AgentWorkspace::for_root);
    let receipt = panel
        .agent
        .accept_cold_start_draft_submission(
            flowy_agent::PromptSubmission {
                text: text.to_owned(),
                ..Default::default()
            },
            flowy_agent::SessionOrigin::Project { project_id: None },
            scope,
            flowy_agent::SessionRole::Router,
        )
        .unwrap();
    panel.refresh_pending_receipts(cx);
    receipt
}

#[gpui::test]
fn cold_start_workspace_a_draft_switch_to_b_keeps_a_queued_and_preserves_b_draft(
    cx: &mut TestAppContext,
) {
    let (panel, root) = open_cold_panel(cx, "cold-proj");
    let proj_a_dir = root.join("proj-a");
    let proj_b_dir = root.join("proj-b");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    std::fs::create_dir_all(&proj_b_dir).unwrap();
    let bound_a = Rc::new(RefCell::new(std::path::PathBuf::new()));
    let bound_b = Rc::new(RefCell::new(std::path::PathBuf::new()));
    let receipt = panel.update(cx, |panel, cx| {
        *bound_a.borrow_mut() = panel
            .bind_draft_workspace(&proj_a_dir, cx)
            .expect("bind workspace A");
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.initialized = true;
        let receipt = seed_previous_cold_receipt(
            panel,
            "first cold task for workspace A",
            cx,
        );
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

        // Cloud readiness must not turn an old draft into a fresh assignment.
        panel.agent.apply_config(LlmConfig::default()).unwrap();
        panel.catalog_loading = false;
        panel.cloud_ready = true;
        panel.notify_cloud_ready(cx);
        panel.refresh_pending_receipts(cx);
        receipt
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        panel.refresh_pending_receipts(cx);
        assert_legacy_receipts(panel, &[receipt]);
        assert!(panel.agent.list_sessions().is_empty());
        assert!(panel.agent.primary_router_id().is_none());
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
        panel.agent.bind_opus_for_test(&rid).unwrap();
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
        let deadline = std::time::Instant::now()
            + flowy_core::test_wait_timeout(std::time::Duration::from_secs(3));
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
fn a2_return_to_router_preserves_wide_drawer_open_and_closed_state(
    cx: &mut gpui::TestAppContext,
) {
    let root = crate::test_support::temp_test_path("flowy-a2-return-drawer");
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
        panel.set_host_owns_shell_top_bar(true, cx);
        assert_eq!(panel.surface, crate::StudioSurface::Chat);
        panel.process_agent_updates(vec![flowy_agent::AgentUpdate::Initialized], cx);
        assert_eq!(panel.surface, crate::StudioSurface::Chat);
        assert!(!panel.session_opened_by_user);
        panel.workspace_width_px = 1280.0;
        panel.fill_prompt("主对话未发草稿", cx);

        assert!(!panel.is_drawer_open(cx));
        panel.return_to_router_from_host(cx);
        assert!(
            !panel.is_drawer_open(cx),
            "returning to Router in wide mode must keep a closed drawer closed"
        );
        assert_eq!(super::visible_prompt(panel, cx), "主对话未发草稿");

        panel.toggle_deliverables_from_host(cx);
        assert!(panel.is_drawer_open(cx));
        panel.open_primary_router(cx);
        assert!(
            panel.is_drawer_open(cx),
            "opening primary Router in wide mode must preserve an already-open drawer"
        );
        assert_eq!(super::visible_prompt(panel, cx), "主对话未发草稿");
        assert_eq!(panel.agent.list_sessions().len(), 0);
    });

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
        panel.show_legacy_notice(cx);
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
fn pr4_legacy_standard_keeps_history_cards_stop_and_drafts_without_handoff(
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

    let history = panel.update(cx, |panel, cx| {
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

        // (b) A historical approval stays visible even if an obsolete UI callback arrives.
        let cards = panel.agent.root_pending_cards("legacy-std-1");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].card.card_id(), "legacy-card-1");
        let history = panel.agent.session_lines("legacy-std-1");
        panel.resolve_pending_card(
            "legacy-std-1".into(),
            "legacy-std-1".into(),
            "legacy-card-1".into(),
            flowy_agent::CardSelection::DenyTool { reason: None },
            cx,
        );
        history
    });
    cx.run_until_parked();

    let mut history = history;
    history.push(flowy_agent::ChatLine::Status {
        text: "chat.status_waiting_for_user".into(),
    });
    let inflight_rcpt = panel.update(cx, |panel, cx| {
        assert_eq!(panel.agent.session_pending_cards("legacy-std-1").as_slice(), std::slice::from_ref(&approval_card));
        let cards = panel.agent.root_pending_cards("legacy-std-1");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].card, approval_card);
        assert_eq!(panel.agent.session_lines("legacy-std-1"), history);
        assert_eq!(panel.agent.list_sessions().len(), 1);
        assert_legacy_receipts(panel, &[]);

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

    panel.update(cx, |panel, cx| {
        assert_eq!(
            panel.agent.receipt_state(&inflight_rcpt.id),
            Some(flowy_agent::ReceiptState::Cancelled),
            "stop on legacy Standard session must cancel in-flight legacy work"
        );

        panel.sync_receipts();
        let mut cancelled = inflight_rcpt;
        cancelled.cancelled = true;
        assert_legacy_receipts(panel, std::slice::from_ref(&cancelled));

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

        // Repeated activations must not create a session or consume local data.
        panel.draft_quotes.insert(
            "legacy-std-1".to_owned(),
            crate::quote::ActiveQuote::plain(
                crate::quote::QuoteRole::User,
                "stale quote",
            ),
        );
        let before = panel.agent.list_sessions().len();
        for _ in 0..2 {
            panel.show_legacy_notice(cx);
            assert_eq!(panel.notice, Some("chat.legacy_session_handoff_hint"));
            assert_eq!(panel.agent.list_sessions().len(), before);
            assert_eq!(
                panel.agent.active_session_id().as_deref(),
                Some("legacy-std-1")
            );
            assert_eq!(
                panel.agent.session_bound_workspace("legacy-std-1").as_ref(),
                Some(&clean_bound)
            );
            assert_eq!(
                visible_prompt(panel, cx),
                "draft carried into new router chat"
            );
            assert!(panel.draft_quotes.contains_key("legacy-std-1"));
            assert_eq!(
                panel.agent.session_lines("legacy-std-1").len(),
                lines_before
            );
        }
        panel.sync_receipts();
        assert_legacy_receipts(panel, &[cancelled]);
        assert_eq!(panel.agent.session_lines("legacy-std-1"), history);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn pr4_legacy_background_task_survives_restart_and_only_receipt_is_cancelled(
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
            panel.refresh_popover_works(cx);
        });
        p
    };

    // 1. Before restart: active legacy work folds cleanly into the unified
    //    `other_works` + `other_receipts` lists (no parallel legacy-only bucket).
    let panel1 = open_studio(cx);
    let history = cx.read_entity(&panel1, |panel, _| {
        assert_legacy_receipts(panel, std::slice::from_ref(&legacy_rcpt));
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
        panel.agent.session_lines("legacy-bg-1")
    });

    // 2. Simulate crash / cold restart over the same store root.
    drop(panel1);
    super::close_test_windows(cx);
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

        assert_legacy_receipts(panel, std::slice::from_ref(&legacy_rcpt));
        assert_eq!(panel.agent.session_lines("legacy-bg-1"), history);
        // 3. A stale card action cannot resume the session. Receipt cancellation is independent.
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

    panel2.update(cx, |panel, cx| {
        panel.sync_receipts();
        panel.refresh_popover_works(cx);
        let mut history = history;
        history.push(flowy_agent::ChatLine::Status {
            text: "chat.status_waiting_for_user".into(),
        });
        let mut cancelled = legacy_rcpt;
        cancelled.cancelled = true;
        assert_legacy_receipts(panel, &[cancelled]);
        assert_eq!(
            panel.agent.session_pending_cards("legacy-bg-1"),
            vec![approval_card]
        );
        assert_eq!(panel.agent.session_lines("legacy-bg-1"), history);
        assert_eq!(panel.agent.list_sessions().len(), 2);
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some("r-active-1")
        );
        let snap = &panel.popover_works;
        assert_eq!(
            snap.total_count(),
            1,
            "only the unresolved card remains: {snap:?}"
        );
        assert_eq!(snap.other_receipts.len(), 0);
        assert!(
            snap.other_works
                .iter()
                .any(|(_, w)| w.work_id == "legacy-bg-1"
                    && w.root_session_id == "legacy-bg-1"
                    && w.state
                        == flowy_agent::ChildWorkState::AwaitingApproval)
        );
        let pill = panel
            .router_bg_pill_summary()
            .expect("unresolved approval remains visible");
        assert_eq!(pill.tone, crate::router_works::BgPillTone::Attention);
        assert_eq!(pill.count, 1);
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
        panel.refresh_popover_works(cx);

        // R-13: legacy Project session lacking workspace must fail closed and
        // never silently downgrade to a Home Router session.
        let count_before = panel.agent.list_sessions().len();
        panel.fill_prompt("preserve draft when project workspace missing", cx);
        panel.show_legacy_notice(cx);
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
    // First lay out the background-task pill, then position its popover.
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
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
fn fix03_cold_start_leaves_existing_primary_and_unbound_draft_untouched(
    cx: &mut TestAppContext,
) {
    let (panel, root) = open_cold_panel(cx, "fix03-existing-primary-cold");
    let proj_b_dir = root.join("proj-b");
    std::fs::create_dir_all(&proj_b_dir).unwrap();
    let primary_id = Rc::new(RefCell::new(String::new()));
    let (receipt, before) = panel.update(cx, |panel, cx| {
        let rid = panel
            .agent
            .ensure_primary_router_session()
            .expect("bind primary router");
        let before = panel.agent.session_lines(&rid);
        *primary_id.borrow_mut() = rid;
        panel.agent.clear_active().expect("clear active session");
        assert_eq!(panel.agent.active_session_id(), None);
        panel
            .bind_draft_workspace(&proj_b_dir, cx)
            .expect("bind workspace B");
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.initialized = true;
        let receipt = seed_previous_cold_receipt(
            panel,
            "cold start prompt with existing primary router",
            cx,
        );
        assert_eq!(panel.notice, None);
        assert_eq!(visible_prompt(panel, cx), "");
        assert_eq!(panel.agent.pending_acceptances().len(), 1);

        panel.agent.apply_config(LlmConfig::default()).unwrap();
        panel.catalog_loading = false;
        panel.cloud_ready = true;
        panel.notify_cloud_ready(cx);
        panel.refresh_pending_receipts(cx);
        (receipt, before)
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        panel.refresh_pending_receipts(cx);
        assert_legacy_receipts(panel, &[receipt]);
        assert_eq!(panel.agent.active_session_id(), None);
        let sessions = panel.agent.list_sessions();
        assert_eq!(
            sessions.len(),
            1,
            "an unbound cold receipt must not spawn another Router"
        );
        let expected_id = primary_id.borrow().clone();
        assert_eq!(sessions[0].id, expected_id);
        assert_eq!(panel.agent.primary_router_id(), Some(expected_id.clone()));
        assert_eq!(
            sessions[0].workspace_root, None,
            "primary Router must remain Home-scoped rather than permanently binding the turn workspace"
        );
        assert_eq!(panel.agent.session_lines(&expected_id), before);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn hosted_chat_recovers_bound_primary_without_allocating_another_root(
    cx: &mut TestAppContext,
) {
    let (panel, root) = open_cold_panel(cx, "hosted-cold-primary");
    panel.update(cx, |panel, cx| {
        let sid = panel.agent.ensure_primary_router_session().unwrap();
        panel.agent.clear_active().unwrap();
        assert!(panel.agent.active_session_id().is_none());
        panel.set_host_owns_shell_top_bar(true, cx);
        panel.initialized = false;
        panel.process_agent_updates(
            vec![flowy_agent::AgentUpdate::Initialized],
            cx,
        );
        assert_eq!(panel.surface, crate::StudioSurface::Chat);
        assert_eq!(panel.agent.active_session_id().as_ref(), Some(&sid));
        assert_eq!(panel.agent.list_sessions().len(), 1);
        assert!(!panel.session_opened_by_user);
        assert_eq!(panel.agent.pending_acceptances().len(), 0);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn fix03_two_previously_accepted_cold_drafts_survive_restart_without_replay(
    cx: &mut TestAppContext,
) {
    let (panel, root) = open_cold_panel(cx, "fix03-empty-two-cold");
    let proj_a_dir = root.join("proj-a");
    let proj_b_dir = root.join("proj-b");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    std::fs::create_dir_all(&proj_b_dir).unwrap();
    let mut receipts = panel.update(cx, |panel, cx| {
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.initialized = true;

        panel
            .bind_draft_workspace(&proj_a_dir, cx)
            .expect("bind workspace A");
        let first =
            seed_previous_cold_receipt(panel, "empty db first cold task", cx);
        assert_eq!(panel.notice, None);

        panel
            .bind_draft_workspace(&proj_b_dir, cx)
            .expect("bind workspace B");
        let second =
            seed_previous_cold_receipt(panel, "empty db second cold task", cx);
        assert_eq!(panel.notice, None);
        assert_eq!(panel.agent.pending_acceptances().len(), 2);

        panel.agent.apply_config(LlmConfig::default()).unwrap();
        panel.catalog_loading = false;
        panel.cloud_ready = true;
        panel.notify_cloud_ready(cx);
        panel.refresh_pending_receipts(cx);
        [first, second]
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        panel.refresh_pending_receipts(cx);
        assert!(panel.agent.list_sessions().is_empty());
        assert!(panel.agent.primary_router_id().is_none());
        assert_legacy_receipts(panel, &receipts);
    });
    drop(panel);
    super::close_test_windows(cx);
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
            std::thread::sleep(Duration::from_millis(5));
        }
        panel.initialized = true;
        panel.cloud_ready = true;
        panel.catalog_loading = false;
        panel.refresh_pending_receipts(cx);
        assert_legacy_receipts(panel, &receipts);
        assert!(panel.agent.list_sessions().is_empty());
        assert!(panel.agent.primary_router_id().is_none());
        panel.cancel_receipt(&receipts[0].id, cx);
    });
    cx.run_until_parked();
    receipts[0].cancelled = true;
    panel.update(cx, |panel, cx| {
        panel.refresh_pending_receipts(cx);
        assert_legacy_receipts(panel, &receipts);
        assert!(panel.agent.list_sessions().is_empty());
        assert!(panel.agent.primary_router_id().is_none());
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn bound_opus_cannot_be_redirected_by_an_unrelated_project_picker(
    cx: &mut TestAppContext,
) {
    let (panel, root) = open_cold_panel(cx, "fix02-existing-router-proj-b");
    let proj_b_dir = root.join("proj-b");
    std::fs::create_dir_all(&proj_b_dir).unwrap();
    panel.update(cx, |panel, cx| {
        panel.host_owns_shell_top_bar = true;
        let project_a = root.join("proj-a");
        std::fs::create_dir_all(&project_a).unwrap();
        let rid = panel
            .agent
            .create_router_project_session(AgentWorkspace::for_root(
                project_a.clone(),
            ))
            .unwrap();
        panel.agent.bind_opus_for_test(&rid).unwrap();
        panel.open_session(&rid, cx);
        let bound_b = panel
            .bind_draft_workspace(&proj_b_dir, cx)
            .expect("select Project B while viewing an opus in A");
        assert_eq!(
            panel.agent.active_session_id().as_deref(),
            Some(rid.as_str())
        );
        panel.catalog_loading = true;
        panel.cloud_ready = false;
        panel.initialized = true;
        panel.fill_prompt("existing router catalog loading project B", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, None);

        let pending = panel.agent.pending_acceptances();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].target_session_id.as_deref(), Some(rid.as_str()));
        let draft = pending[0]
            .draft_target
            .as_deref()
            .expect("deferred receipt must carry the bound opus project");
        assert_eq!(draft.role, flowy_agent::SessionRole::Router);
        assert!(matches!(
            draft.origin,
            flowy_agent::SessionOrigin::Project { .. }
        ));
        // Windows TEMP can use an 8.3 alias while workspace roots are
        // resolved to long paths. Compare both actual directory identities.
        let actual = flowy_core::fs::canonicalize(
            &draft.workspace.as_ref().unwrap().root,
        )
        .unwrap();
        assert_eq!(actual, flowy_core::fs::canonicalize(&project_a).unwrap());
        assert_ne!(actual, flowy_core::fs::canonicalize(&bound_b).unwrap());
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
