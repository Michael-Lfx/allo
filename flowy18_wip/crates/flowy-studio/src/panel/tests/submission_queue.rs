use super::super::*;
use super::{open_panel, submission_panel};
use flowy_agent::{AgentWorkspace, LlmConfig};
use gpui::{AppContext, TestAppContext};
use std::sync::atomic::Ordering;

#[gpui::test]
fn exact_progress_command_stays_local(cx: &mut TestAppContext) {
    let (panel, root) = submission_panel(cx, "progress-command");
    panel.update(cx, |panel, cx| {
        let sid = panel.agent.create_router_session().unwrap();
        panel.open_session(&sid, cx);
        panel.catalog_loading = true;
        panel.fill_prompt("/progress", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, None);
        panel.emit_notice(Some("notice.prompt_empty"), cx);
        panel.agent.clear_active().unwrap();
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert_eq!(panel.notice, Some("notice.prompt_empty"));
        let sid = panel.agent.create_router_session().unwrap();
        panel.open_session(&sid, cx);
        panel.catalog_loading = true;
        for _ in 0..2 {
            panel.fill_prompt("/progress", cx);
            panel.send_prompt(cx);
            assert!(!panel.submission_pending);
            assert_eq!(panel.prompt_text(cx), "");
            assert_eq!(panel.agent.pending_acceptances().len(), 0);
        }
    });
    cx.run_until_parked();
    panel.update(cx, |panel, cx| {
        assert_eq!(panel.notice, Some("notice.goal_none"));
        panel.fill_prompt("/progress 先别发", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.pending_receipts.len(), 1);
        assert_eq!(panel.pending_receipts[0].text, "/progress 先别发");
        panel.set_active_quote(
            crate::quote::QuoteRole::User,
            "先暂停，等我确认",
            cx,
        );
        panel.fill_prompt("/progress", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.pending_receipts.len(), 2);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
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
    super::close_test_windows(cx);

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
        panel.work_actions.update(cx, |runner, _| {
            runner.set_retrying_delivery(Some(id.clone()));
        });
        panel.refresh_working(cx);

        let label = panel.working.read(cx).label_for_test().to_owned();
        assert_eq!(label, panel.t("chat.status_saving_files"));
        assert!(!panel.working.read(cx).retry_enabled());

        // A second activation while the background retry is in flight is
        // ignored instead of queueing another job behind the dispatcher.
        panel.retry_delivery(cx);
        assert_eq!(
            panel.work_actions.read(cx).retrying_delivery(),
            Some(id.as_str())
        );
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
        assert_eq!(*panel.visible_receipts, panel.agent.visible_acceptances());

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
        panel.work_actions.update(cx, |runner, _| {
            runner.insert_retrying_receipt(receipt.id);
        });
        panel.diagnostics_cache.cached_trace = Some(("s1".into(), Vec::new()));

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
        assert_eq!(panel.work_actions.read(cx).retrying_receipts().len(), 0);
        assert!(panel.diagnostics_cache.cached_trace.is_none());
        assert_eq!(panel.visible_receipts.len(), 0);
        assert_eq!(panel.agent.pending_acceptances().len(), 0);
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
        panel.refresh_popover_works(cx);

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
        let a11y_labels = crate::router_works::disambiguated_action_labels(
            &panel.i18n,
            &[
                (stop_word.as_str(), "查北京天气"),
                (stop_word.as_str(), "查北京天气"),
            ],
        );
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
        crate::drawer::WorkbenchDrawer::session_inspector_badge_spec_key(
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
        crate::drawer::WorkbenchDrawer::session_inspector_badge_spec_key(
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
        crate::drawer::WorkbenchDrawer::session_inspector_badge_spec_key(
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
                    turn_scope: Some(flowy_agent::TurnScope::home()),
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
                    turn_scope: Some(flowy_agent::TurnScope::home()),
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
                    turn_scope: Some(flowy_agent::TurnScope::home()),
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
            writing_label.contains(&panel.t("chat.reply_writing")),
            "expected immediate writing->reply_writing refresh without waiting 1s, got {writing_label:?}"
        );
        assert_ne!(writing_label, web_label);
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn send_prompt_rejects_deleted_knowledge_and_unconfirmed_route_until_confirmed(
    cx: &mut TestAppContext,
) {
    let (panel, root) = submission_panel(cx, "dm05-dm08-panel-gates");
    panel.update(cx, |panel, cx| {
        // 1. DM-05: A draft token referencing deleted entry A MUST be rejected
        // cleanly even when a same-name entry B still exists in the catalog.
        let remaining_b = crate::composer::KnowledgeMentionSeed {
            entry_id: "kn-live-b".into(),
            source_kind: "profile_local".into(),
            name: "Runbook".into(),
            usage: Some("Deploy".into()),
            excerpt: "Body B".into(),
        };
        let mut bodies = std::collections::HashMap::new();
        bodies.insert("kn-live-b".into(), "Body B".into());
        panel.set_knowledge_catalog(
            std::sync::Arc::from([remaining_b]),
            std::sync::Arc::new(bodies),
            cx,
        );
        let token =
            flowy_ui::InlineToken::new("knowledge:kn-deleted-a", "@Runbook")
                .with_label("@Runbook");
        let content = flowy_ui::InputContent::new("Check @Runbook now")
            .with_token(6..14, token)
            .expect("valid knowledge token span");
        panel.set_prompt_content(content, cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, Some("notice.knowledge_not_found"));
        assert!(!panel.submission_pending);

        // 2. DM-08: An existing session opened under a different verified
        // service route MUST reject send_prompt until explicitly confirmed.
        let route_a = flowy_agent::ServiceRouteDescriptor {
            channel: "flowy_cloud".into(),
            issuer: "https://auth.example.com".into(),
            service: "flowy".into(),
            endpoint: "https://api.example.com".into(),
            verified_subject: Some("uid:101".into()),
            billing_identity: "flowy_cloud_jwt".into(),
            credential_ref_version: None,
        };
        let route_b = flowy_agent::ServiceRouteDescriptor {
            channel: "flowy_cloud".into(),
            issuer: "https://auth.example.com".into(),
            service: "flowy".into(),
            endpoint: "https://api.example.com".into(),
            verified_subject: Some("uid:202".into()),
            billing_identity: "flowy_cloud_jwt".into(),
            credential_ref_version: None,
        };
        panel.agent.set_service_route(Some(route_a));
        let sid = panel.agent.create_router_session().unwrap();
        panel.open_session(&sid, cx);
        // Simulate route switch to account B (no persisted route_b on session).
        panel.agent.set_service_route(Some(route_b.clone()));
        assert!(
            panel.route_confirmation_banner(&sid, cx).is_some(),
            "ConfirmationRequired must render inline route confirmation Notice"
        );
        panel.fill_prompt("should be blocked before confirm", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, Some("notice.route_confirmation_required"));
        assert!(!panel.submission_pending);

        // Explicit confirmation clears the gate, banner, and notice.
        let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation: confirm_token,
            ..
        } = panel.agent.session_route_status(&sid)
        else {
            panic!("expected ConfirmationRequired before confirm");
        };
        let confirmed_key = panel
            .confirm_session_route(&confirm_token, cx)
            .expect("route confirmation succeeds");
        assert_eq!(confirmed_key, route_b.canonical_route_key().unwrap());
        assert_eq!(panel.notice, None);
        assert!(panel.route_confirmation_banner(&sid, cx).is_none());
        assert!(matches!(
            panel.agent.session_route_status(&sid),
            flowy_agent::SessionRouteStatus::Confirmed { .. }
        ));

        // 3. DestinationUnverified renders a warning Notice and rejects
        //    both `confirm_session_route` and `send_prompt`.
        panel.agent.set_service_route(None);
        assert!(
            panel.route_confirmation_banner(&sid, cx).is_some(),
            "DestinationUnverified must render warning Notice"
        );
        assert_eq!(
            panel.confirm_session_route(&confirm_token, cx),
            Err("notice.route_identity_unverified")
        );
        panel.fill_prompt("blocked while unverified", cx);
        panel.send_prompt(cx);
        assert_eq!(panel.notice, Some("notice.route_identity_unverified"));
        assert!(!panel.submission_pending);
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn stale_route_confirm_banner_clicks_reject_session_switch_b_to_c_and_b_c_b_and_preserve_draft(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestQueryExt as _;

    let root =
        crate::test_support::temp_test_path("flowy-studio-stale-route-confirm");
    let (panel, vcx) = cx.add_window_view(|window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    vcx.run_until_parked();

    let route_a = flowy_agent::ServiceRouteDescriptor {
        channel: "flowy_cloud".into(),
        issuer: "https://auth.example.com".into(),
        service: "flowy".into(),
        endpoint: "https://api.example.com".into(),
        verified_subject: Some("uid:101".into()),
        billing_identity: "flowy_cloud_jwt".into(),
        credential_ref_version: None,
    };
    let route_b = flowy_agent::ServiceRouteDescriptor {
        verified_subject: Some("uid:202".into()),
        ..route_a.clone()
    };
    let route_c = flowy_agent::ServiceRouteDescriptor {
        verified_subject: Some("uid:303".into()),
        ..route_a.clone()
    };
    let key_b = route_b.canonical_route_key().expect("key B");

    let (sid_1, sid_2, confirm_label) = panel.update(vcx, |panel, cx| {
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        panel.agent.set_service_route(Some(route_a));
        let sid_1 = panel.agent.create_router_session().expect("sid_1");
        let sid_2 = panel.agent.create_router_session().expect("sid_2");
        panel.open_session(&sid_1, cx);
        panel.set_surface(StudioSurface::Chat, cx);
        panel.agent.set_service_route(Some(route_b.clone()));
        panel.fill_prompt("preserve my unsent draft", cx);
        let label = panel.t("chat.route_confirm_action");
        cx.notify();
        (sid_1, sid_2, label)
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    // Helper: find the currently rendered confirmation CTA button center.
    let find_confirm_center = |vcx: &mut gpui::VisualTestContext| {
        vcx.update(|window, _| {
            window
                .find_all_by_label(&confirm_label)
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("route confirmation button must be visible")
                .bounds()
                .center()
        })
    };

    // 1. Session switch stale click: banner rendered for `sid_1` under route B,
    //    then active session switches to `sid_2` BEFORE repainting; BOTH a real
    //    mouse click on the stale rendered button AND direct stale-token click
    //    MUST NOT confirm `sid_1` or `sid_2`, and MUST preserve the draft.
    let stale_token_s1_b = panel.read_with(vcx, |panel, _| {
        let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = panel.agent.session_route_status(&sid_1)
        else {
            panic!("expected ConfirmationRequired on sid_1 under route B");
        };
        confirmation
    });
    let stale_btn_s1 = find_confirm_center(vcx);
    panel.update(vcx, |panel, _| {
        panel.agent.select_session(&sid_2).expect("switch to sid_2");
    });
    vcx.simulate_click(stale_btn_s1, gpui::Modifiers::none());
    vcx.run_until_parked();
    panel.update(vcx, |panel, cx| {
        assert_eq!(
            panel.confirm_session_route(&stale_token_s1_b, cx),
            Err("notice.route_confirmation_required"),
            "direct stale sid_1 token click after session switch must fail closed"
        );
        assert!(
            matches!(
                panel.agent.session_route_status(&sid_1),
                flowy_agent::SessionRouteStatus::ConfirmationRequired { .. }
            ),
            "stale sid_1 click after session switch must NOT confirm sid_1"
        );
        assert!(
            matches!(
                panel.agent.session_route_status(&sid_2),
                flowy_agent::SessionRouteStatus::ConfirmationRequired { .. }
            ),
            "stale sid_1 click after session switch must NOT confirm sid_2"
        );
        assert_eq!(panel.notice, Some("notice.route_confirmation_required"));
        assert_eq!(super::visible_prompt(panel, cx), "preserve my unsent draft");
        assert!(!panel.submission_pending);
    });

    // 2. `B -> C` stale click: render banner for `sid_1` under route B, switch
    //    active route to C WITHOUT repainting, then exercise BOTH real stale
    //    button click AND direct stale-token invocation.
    panel.update(vcx, |panel, cx| {
        panel.open_session(&sid_1, cx);
        panel.set_surface(StudioSurface::Chat, cx);
        panel.fill_prompt("draft across B->C", cx);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let stale_token_b = panel.read_with(vcx, |panel, _| {
        let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = panel.agent.session_route_status(&sid_1)
        else {
            panic!("expected ConfirmationRequired on route B");
        };
        confirmation
    });
    let stale_btn_b = find_confirm_center(vcx);
    panel.update(vcx, |panel, _| {
        panel.agent.set_service_route(Some(route_c.clone()));
    });
    vcx.simulate_click(stale_btn_b, gpui::Modifiers::none());
    vcx.run_until_parked();
    panel.update(vcx, |panel, cx| {
        assert_eq!(
            panel.confirm_session_route(&stale_token_b, cx),
            Err("notice.route_confirmation_required"),
            "direct stale B token click after B -> C must fail closed"
        );
        assert!(
            matches!(
                panel.agent.session_route_status(&sid_1),
                flowy_agent::SessionRouteStatus::ConfirmationRequired { .. }
            ),
            "stale route B click after B -> C switch must NOT confirm route C"
        );
        assert_eq!(panel.notice, Some("notice.route_confirmation_required"));
        assert!(panel.route_confirmation_banner(&sid_1, cx).is_some());
        assert_eq!(super::visible_prompt(panel, cx), "draft across B->C");
        assert!(!panel.submission_pending);
    });

    // 3. `B -> C -> B` stale epoch click: render banner for `sid_1` under route B
    //    (epoch E), switch B -> C -> B (epoch E+2) WITHOUT repainting, then
    //    exercise BOTH real stale button click AND direct stale-epoch token.
    panel.update(vcx, |panel, cx| {
        panel.agent.set_service_route(Some(route_b.clone()));
        panel.fill_prompt("draft across B->C->B", cx);
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let stale_token_b_old_epoch = panel.read_with(vcx, |panel, _| {
        let flowy_agent::SessionRouteStatus::ConfirmationRequired {
            confirmation,
            ..
        } = panel.agent.session_route_status(&sid_1)
        else {
            panic!("expected ConfirmationRequired on route B before B->C->B");
        };
        confirmation
    });
    let stale_btn_b_old_epoch = find_confirm_center(vcx);
    panel.update(vcx, |panel, _| {
        panel.agent.set_service_route(Some(route_c));
        panel.agent.set_service_route(Some(route_b.clone()));
    });
    vcx.simulate_click(stale_btn_b_old_epoch, gpui::Modifiers::none());
    vcx.run_until_parked();
    panel.update(vcx, |panel, cx| {
        assert_eq!(
            panel.confirm_session_route(&stale_token_b_old_epoch, cx),
            Err("notice.route_confirmation_required"),
            "direct stale-epoch B token click after B -> C -> B must fail closed"
        );
        assert!(
            matches!(
                panel.agent.session_route_status(&sid_1),
                flowy_agent::SessionRouteStatus::ConfirmationRequired {
                    ref confirmation,
                    ..
                } if confirmation.current_route_key == key_b
                    && confirmation.service_epoch
                        > stale_token_b_old_epoch.service_epoch
            ),
            "stale epoch click after B -> C -> B must NOT confirm route B in newer epoch"
        );
        assert_eq!(panel.notice, Some("notice.route_confirmation_required"));
        assert!(panel.route_confirmation_banner(&sid_1, cx).is_some());
        assert_eq!(super::visible_prompt(panel, cx), "draft across B->C->B");
        assert!(!panel.submission_pending);
    });

    // 4. Valid normal confirm: repaint banner so it captures the fresh epoch
    //    snapshot, click Confirm -> unlocks session, preserves draft, and MUST
    //    NOT auto-send until the user explicitly sends.
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let fresh_btn = find_confirm_center(vcx);
    vcx.simulate_click(fresh_btn, gpui::Modifiers::none());
    vcx.run_until_parked();
    panel.read_with(vcx, |panel, cx| {
        assert_eq!(
            panel.agent.session_route_status(&sid_1),
            flowy_agent::SessionRouteStatus::Confirmed {
                route_key: key_b.clone(),
            }
        );
        assert_eq!(panel.notice, None);
        assert_eq!(super::visible_prompt(panel, cx), "draft across B->C->B");
        assert!(
            !panel.submission_pending,
            "confirming route must NOT auto-send the draft"
        );
        assert!(
            !panel
                .agent
                .session_lines(&sid_1)
                .iter()
                .any(|row| matches!(row, flowy_agent::ChatLine::User { .. })),
            "confirming route must wait for explicit user send"
        );
    });

    // Explicit user send now succeeds.
    panel.update(vcx, |panel, cx| {
        panel.send_prompt(cx);
    });
    vcx.run_until_parked();
    panel.read_with(vcx, |panel, cx| {
        assert!(!panel.submission_pending);
        assert_eq!(super::visible_prompt(panel, cx), "");
        assert_eq!(
            panel
                .agent
                .session_lines(&sid_1)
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
fn fix02_unverified_queued_followup_renders_reconfirm_pill_and_reconfirms_without_fallback(
    cx: &mut TestAppContext,
) {
    let root = crate::test_support::temp_test_path("fix02-studio-reconfirm");
    let _ = std::fs::remove_dir_all(&root);
    let proj_b = root.join("proj-b");
    let vanished = root.join("vanished-dir");
    std::fs::create_dir_all(&proj_b).unwrap();
    let (panel, vcx) = cx.add_window_view({
        let root = root.clone();
        move |window, cx| {
            let ui =
                UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
            let mut panel = StudioPanel::new(
                crate::test_support::test_studio_config(root),
                ui,
                window,
                cx,
            );
            panel.host_owns_shell_top_bar = true;
            panel
        }
    });
    vcx.run_until_parked();
    let (router_id, sub_legacy, sub_missing_dir) =
        panel.update(vcx, |panel, cx| {
            let rid = panel
                .agent
                .ensure_primary_router_session()
                .expect("bind primary router");
            panel.open_session(&rid, cx);
            let sub_legacy = format!("submission-{:032x}", 0x2901_u128);
            let sub_missing = format!("submission-{:032x}", 0x2902_u128);
            panel
                .agent
                .enqueue_router_followup_for_test(
                    &rid,
                    flowy_agent::PendingRouterFollowup {
                        submission_id: sub_legacy.clone(),
                        text: "legacy queued without scope".into(),
                        reply_to_object_id: None,
                        created_at_ms: 100,
                        submission: None,
                        turn_scope: None,
                    },
                )
                .expect("enqueue legacy followup");
            panel
                .agent
                .enqueue_router_followup_for_test(
                    &rid,
                    flowy_agent::PendingRouterFollowup {
                        submission_id: sub_missing.clone(),
                        text: "queued for vanished folder".into(),
                        reply_to_object_id: None,
                        created_at_ms: 101,
                        submission: None,
                        turn_scope: Some(flowy_agent::TurnScope::project(
                            None,
                            vanished.clone(),
                        )),
                    },
                )
                .expect("enqueue vanished-folder followup");
            panel.set_surface(StudioSurface::Chat, cx);
            panel.refresh_chat(cx);
            assert_eq!(panel.cached_queued_followups.len(), 2);
            assert_eq!(
                panel.cached_queued_followups[0].scope_notice_key,
                Some("project.folder_unavailable")
            );
            assert_eq!(
                panel.cached_queued_followups[1].scope_notice_key,
                Some("project.folder_unavailable")
            );
            (rid, sub_legacy, sub_missing)
        });
    vcx.refresh().expect("render queued reconfirmation pills");
    vcx.refresh()
        .expect("sync composer queued reconfirmation pills");
    assert!(
        vcx.debug_bounds("composer-queued-reconfirm-0").is_some(),
        "legacy missing-scope followup must display reconfirmation pill"
    );
    assert!(
        vcx.debug_bounds("composer-queued-reconfirm-1").is_some(),
        "vanished-folder followup must display reconfirmation pill"
    );

    // Explicit UI reconfirmation: select Project B AND keep non-empty draft text
    // (pull-back disabled), then click the real `composer-queued-reconfirm-0`
    // button. Unconditionally verify persisted durable scope is Project B
    // (never Home) and the reconfirmation button clears.
    let bound_b = panel.update(vcx, |panel, cx| {
        panel.fill_prompt("unsent draft kept during reconfirm", cx);
        panel
            .bind_draft_workspace(&proj_b, cx)
            .expect("select Project B for reconfirmation")
    });
    vcx.refresh().expect("redraw before clicking reconfirm");
    panel.read_with(vcx, |panel, cx| {
        assert_eq!(
            panel.prompt.read(cx).value(),
            "unsent draft kept during reconfirm",
            "real editor must hold non-empty unsent draft before reconfirm"
        );
    });
    let reconfirm_bounds = vcx
        .debug_bounds("composer-queued-reconfirm-0")
        .expect("clickable reconfirm button for sub_legacy");
    vcx.simulate_click(reconfirm_bounds.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.refresh().expect("refresh after UI reconfirm click");
    panel.read_with(vcx, |panel, cx| {
        assert_eq!(
            panel.prompt.read(cx).value(),
            "unsent draft kept during reconfirm",
            "reconfirming queued scope must preserve the real unsent draft verbatim"
        );
    });

    panel.update(vcx, |panel, cx| {
        panel.cancel_queued_followup(&sub_missing_dir, cx);
        let remaining = panel.agent.pending_router_followups(&router_id);
        let log_path = root.join("sessions").join(format!("{router_id}.jsonl"));
        let log_text =
            std::fs::read_to_string(&log_path).expect("read persisted router log");
        let latest_record: serde_json::Value = log_text
            .lines()
            .rev()
            .find_map(|line| {
                let entry: serde_json::Value =
                    serde_json::from_str(line).ok()?;
                entry.get("record").cloned()
            })
            .expect("latest persisted router record");
        let confirmed_in_pending = remaining
            .iter()
            .find(|f| f.submission_id == sub_legacy)
            .and_then(|item| item.turn_scope.as_ref())
            .and_then(|scope| scope.workspace.as_ref())
            .map(|ws| ws.root.clone());
        let confirmed_in_scopes = latest_record["submission_scopes"]
            .get(&sub_legacy)
            .and_then(|scope| scope["workspace"]["root"].as_str())
            .map(std::path::PathBuf::from);
        let persisted_root = confirmed_in_pending.or(confirmed_in_scopes);
        assert_eq!(
            persisted_root.as_deref(),
            Some(bound_b.as_path()),
            "UI reconfirm click MUST unconditionally persist Project B scope (pending or submission_scopes); record={latest_record}"
        );
        assert!(
            panel
                .cached_queued_followups
                .iter()
                .all(|item| item.submission_id != sub_legacy
                    || item.scope_notice_key.is_none()),
            "reconfirmed sub_legacy must clear its scope_notice_key"
        );
    });

    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn foreground_wait_tracks_the_active_session_and_preserves_confirmation(
    cx: &mut TestAppContext,
) {
    use flowy_agent::{BranchHeartbeat, TurnStatus};
    let (panel, root) = submission_panel(cx, "foreground-wait");
    panel.update(cx, |panel, cx| {
        let first = panel.agent.create_router_session().unwrap();
        panel.open_session(&first, cx);
        panel.submission_pending = true;
        panel.refresh_working(cx);
        assert_eq!(panel.working.read(cx).label(), panel.t("chat.sending"));

        for (action, key) in [
            ("thinking", "chat.thinking"),
            ("read_file: private.txt", "chat.reading_file"),
            ("read_file: private.txt", "chat.reading_file"),
            ("unknown: private", "chat.question_processing"),
        ] {
            panel.agent.set_session_running_heartbeat_for_test(
                &first,
                BranchHeartbeat {
                    current_action: action.into(),
                    ..BranchHeartbeat::default()
                },
            );
            panel.refresh_chat(cx);
            assert_eq!(panel.working.read(cx).label(), panel.t(key));
        }
        panel.status = TurnStatus::WaitingForUser;
        panel.refresh_working(cx);
        assert_eq!(
            panel.working.read(cx).label(),
            panel.t("chat.status_waiting_for_user")
        );
        panel.invalidate_submission(cx);
        let other = panel.agent.create_router_session().unwrap();
        panel.open_session(&other, cx);
        panel.agent.set_session_running_heartbeat_for_test(
            &first,
            BranchHeartbeat {
                current_action: "web_search: late".into(),
                ..BranchHeartbeat::default()
            },
        );
        panel.refresh_chat(cx);
        assert!(!panel.working.read(cx).is_visible());
    });
    drop(panel);
    let _ = std::fs::remove_dir_all(root);
}
