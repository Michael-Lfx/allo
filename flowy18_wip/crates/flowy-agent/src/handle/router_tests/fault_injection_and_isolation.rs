use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::{
    ObjectVerifyState, PendingCard, RequiredDeliverable, SessionRole,
    TrackedObject, TrackedObjectKind, WorkAccessMode, WorkContract,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::super::*;

// =========================================================================
// Test 5: P1-2 Fault injection between worker create & enqueue + strict_target
// missing target termination (never spawns orphan Home session).
// =========================================================================
#[test]
fn fault_injection_delete_parent_between_worker_create_and_enqueue_terminates_strict_receipt()
 {
    let root = temp_dir("fault-strict-target");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, _| {
            if is_router_req(req) && req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![(
                    "c-1".into(),
                    "dispatch_work".into(),
                    json!({"brief": "will fail enqueue", "request_id": "req-fail-1"}),
                )]);
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    // Part A: Inject failure right between worker creation and accept_strict ->
    // dispatch rolls back the newly created empty worker AND removes its
    // freshly created Home workspace directory cleanly.
    let rolled_back_worker = Arc::new(Mutex::new(None::<String>));
    let rolled_back_c = Arc::clone(&rolled_back_worker);
    handle.set_before_worker_strict_enqueue_hook(Some(Arc::new(
        move |_router, worker| {
            *rolled_back_c.lock().unwrap() = Some(worker.to_owned());
            Err("INJECTED_ENQUEUE_FAILURE")
        },
    )));
    handle
        .submit_router_message(&router_id, 5001, "trigger fault")
        .unwrap();
    wait_idle(
        &handle,
        &router_id,
        "router finished after injected enqueue error",
    );
    handle.set_before_worker_strict_enqueue_hook(None);
    assert!(
        handle.child_works(&router_id).is_empty(),
        "failed strict enqueue must roll back freshly created worker"
    );
    let aborted_wid = rolled_back_worker
        .lock()
        .unwrap()
        .clone()
        .expect("fault hook observed rolled-back worker id");
    assert!(
        !flowy_core::fs::exists(
            root.join("sessions").join("workspaces").join(&aborted_wid)
        )
        .unwrap_or(false),
        "rollback must delete empty Home workspace directory for `{aborted_wid}`"
    );

    // Part B: Simulate a stale strict_target receipt pointing to a deleted worker
    // (e.g. parent + worker deleted concurrently or after crash).
    let before_sessions = handle.list_sessions().len();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let orphan_strict = queue
        .accept_strict(
            "w-deleted-ghost",
            "must never spawn orphan home",
            Some("req-ghost"),
            now_ms(),
        )
        .unwrap();
    assert!(orphan_strict.strict_target);

    let claimed = handle.run_accepted_once().expect("pump queue");
    assert!(
        claimed.is_none(),
        "strict receipt for missing worker must not be claimed or fallback-forked"
    );
    assert_eq!(
        handle.receipt_state(&orphan_strict.id),
        Some(ReceiptState::Cancelled),
        "strict receipt for missing target must transition to Cancelled"
    );
    assert_eq!(
        handle.list_sessions().len(),
        before_sessions,
        "strict receipt termination must create ZERO orphan Home sessions"
    );

    // Part C: Simulate an empty unqueued Worker left on disk from a hard crash ->
    // boot() deterministically cleans it up without creating orphan sessions.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .create_session_with_role(
            "w-crashed-empty".into(),
            now_ms(),
            SessionOrigin::Home,
            None,
            SessionRole::Worker,
            Some(router_id.clone()),
            WorkAccessMode::ReadWrite,
        )
        .unwrap();
    drop(engine);
    drop(handle);

    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(
        reopened.child_works(&router_id).is_empty(),
        "boot() must reconcile and prune empty unqueued crashed worker"
    );
}

// =========================================================================
// Test 7: P1-2 Crash after first child deleted -> boot() finishes cascade
// cleanup of remaining child, parent Router, queued receipts, and artifacts.
// =========================================================================
#[test]
fn fault_injection_crash_after_first_child_deleted_finishes_cascade_cleanup_on_boot()
 {
    let root = temp_dir("fault-cascade-del");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, _| {
            if is_router_req(req) && req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![
                    (
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "child-1", "request_id": "del-c1"}),
                    ),
                    (
                        "c-2".into(),
                        "dispatch_work".into(),
                        json!({"brief": "child-2", "request_id": "del-c2"}),
                    ),
                ]);
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 7001, "spawn two children")
        .unwrap();
    wait_idle(&handle, &router_id, "router spawned 2 children");
    let children = handle.child_works(&router_id);
    assert_eq!(children.len(), 2);
    let child_2_id = children[1].work_id.clone();

    // Commit a durable Library artifact on child #2 so we prove cascade recovery
    // also cleans up child artifacts.
    let store = handle.artifact_store().unwrap();
    let src_dir = root.join("child2-src");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::write(src_dir.join("note.txt"), b"child 2 deliverable").unwrap();
    let prepared = store
        .prepare(crate::artifact_store::PrepareArtifact {
            source_root: src_dir,
            relative_path: "note.txt".into(),
            source_relative_path: "note.txt".into(),
            conversation_import: false,
            session_id: child_2_id.clone(),
            submission_id: "submission-00000000000000000000000000000077".into(),
            tool_call_id: "tc-77".into(),
            delivery_key: "note.txt".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    let commit = DeliveryCommit {
        session_id: child_2_id,
        submission_id: "submission-00000000000000000000000000000077".into(),
        artifact_ids: vec![prepared.artifact_id],
        completed_successfully: true,
        committed_at_ms: now_ms(),
        origin: SessionOrigin::Home,
        origin_title_snapshot: "child 2".into(),
        dependency: None,
    };
    lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .record_delivery_commit(&commit)
        .unwrap();
    store.commit_prepared(&commit).unwrap();
    assert_eq!(handle.artifacts().unwrap().len(), 1);

    // Inject crash right after child #1 is removed from history.json!
    handle.set_after_first_child_deleted_hook(Some(Arc::new(
        |_parent, _first_child| Err("INJECTED_CRASH_AFTER_CHILD_1"),
    )));
    assert_eq!(
        handle.delete_session(&router_id),
        Err("INJECTED_CRASH_AFTER_CHILD_1")
    );
    // Simulate process crash right at the half-deleted point.
    drop(handle);

    // Reopen fresh handle -> boot() MUST roll forward cascade deletion!
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(
        reopened.list_sessions().is_empty(),
        "parent router must be deleted on boot recovery"
    );
    assert!(
        reopened.child_works(&router_id).is_empty(),
        "remaining child worker must be deleted on boot recovery"
    );
    assert!(
        reopened.artifacts().unwrap().is_empty(),
        "child worker committed artifacts must be cleaned up on boot recovery"
    );
    assert!(
        reopened.pending_acceptances().is_empty(),
        "queued worker receipts must be cancelled on cascade recovery"
    );
}

// =========================================================================
// Test 8: Cross-root isolation across two Routers (query, dispatch, object
// targeting, control, ask_user_choice, and card routing).
// =========================================================================
#[test]
fn two_routers_cross_root_query_dispatch_control_and_card_routing_all_rejected()
{
    let root = temp_dir("cross-root");
    let gate = PromptGate::new();
    let foreign_work_slot = Arc::new(Mutex::new(String::new()));
    let foreign_c = Arc::clone(&foreign_work_slot);
    let results_b = Arc::new(Mutex::new(Vec::<String>::new()));
    let results_b_c = Arc::clone(&results_b);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if let Some(tr) = &req.last_tool_result
                    && req.last_user.starts_with("attack-")
                {
                    results_b_c.lock().unwrap().push(tr.clone());
                }
                if req.last_user == "spawn-a" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "ca-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "work a", "request_id": "ra-1"}),
                    )]);
                }
                let foreign_wid = foreign_c.lock().unwrap().clone();
                if req.last_user == "attack-query"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-1".into(),
                        "query_work_status".into(),
                        json!({"work_id": foreign_wid}),
                    )]);
                }
                if req.last_user == "attack-dispatch-work"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-2".into(),
                        "dispatch_work".into(),
                        json!({"brief": "hijack", "target_work_id": foreign_wid}),
                    )]);
                }
                if req.last_user == "attack-dispatch-object"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-3".into(),
                        "dispatch_work".into(),
                        json!({"brief": "hijack obj", "target_object_ids": ["obj-secret-a"]}),
                    )]);
                }
                if req.last_user == "attack-control"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-4".into(),
                        "control_work".into(),
                        json!({"work_id": foreign_wid, "action": "cancel"}),
                    )]);
                }
                if req.last_user == "attack-choice"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "cb-5".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "Pick foreign object?",
                            "options": [{"object_id": "obj-secret-a", "label": "secret.pptx"}]
                        }),
                    )]);
                }
                return MockReply::Text("done".into());
            }
            MockReply::Text("worker".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_a = handle.create_router_session().unwrap();
    let router_b = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_a, 8001, "spawn-a")
        .unwrap();
    wait_idle(&handle, &router_a, "router_a spawned worker");
    let worker_a = handle.child_works(&router_a)[0].work_id.clone();
    *foreign_work_slot.lock().unwrap() = worker_a.clone();

    // Attach a tracked object + pending approval card on worker_a.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .set_session_work_contract(
            &worker_a,
            WorkContract {
                revision: 1,
                required_items: vec![RequiredDeliverable {
                    filename: Some("secret.pptx".into()),
                    extension: "pptx".into(),
                }],
                min_slides: Some(3),
                pinned_facts: BTreeMap::new(),
                objects: vec![TrackedObject {
                    object_id: "obj-secret-a".into(),
                    kind: TrackedObjectKind::Deliverable,
                    filename: Some("secret.pptx".into()),
                    extension: "pptx".into(),
                    anchor_summary: "secret.pptx".into(),
                    overrides: BTreeMap::new(),
                    verify_state: ObjectVerifyState::Unverified,
                }],
                goal_capability: None,
            },
            None,
        )
        .unwrap();
    engine
        .park_pending_card(
            &worker_a,
            PendingCard::ToolApproval {
                card_id: "card-a-1".into(),
                created_at_ms: 10,
                tool_name: "powershell".into(),
                target_summary: "secret".into(),
                args_hash: "hash-a".into(),
                risk_reason: "risk".into(),
                command_preview: "rm".into(),
            },
            None,
        )
        .unwrap();

    for (sub, attack) in [
        (8010_u128, "attack-query"),
        (8011, "attack-dispatch-work"),
        (8012, "attack-dispatch-object"),
        (8013, "attack-control"),
        (8014, "attack-choice"),
    ] {
        handle
            .submit_router_message(&router_b, sub, attack)
            .unwrap();
        wait_until(
            Duration::from_secs(5),
            || !handle.session_status(&router_b).is_busy(),
            attack,
        );
    }

    let attacks = results_b.lock().unwrap().clone();
    assert_eq!(
        attacks.len(),
        5,
        "all 5 attack tool calls must report errors"
    );
    assert!(attacks[0].contains("WORK_OWNERSHIP_DENIED"), "{attacks:?}");
    assert!(attacks[1].contains("WORK_OWNERSHIP_DENIED"), "{attacks:?}");
    assert!(
        attacks[2].contains("OBJECT_OWNERSHIP_DENIED"),
        "{attacks:?}"
    );
    assert!(attacks[3].contains("WORK_OWNERSHIP_DENIED"), "{attacks:?}");
    assert!(
        attacks[4].contains("OBJECT_OWNERSHIP_DENIED"),
        "{attacks:?}"
    );

    // Direct host API cross-root calls and card routing are strictly isolated too.
    assert_eq!(
        handle.cancel_work(&router_b, &worker_a),
        Err("WORK_OWNERSHIP_DENIED")
    );
    assert_eq!(
        handle.revise_work(&router_b, &worker_a, "steal", "rev-steal"),
        Err("WORK_OWNERSHIP_DENIED")
    );
    assert_eq!(handle.root_pending_cards(&router_b).len(), 0);
    assert_eq!(handle.root_pending_cards(&router_a).len(), 1);
    assert_eq!(handle.session_pending_cards(&router_b).len(), 0);
}

// =========================================================================
// Test 12: P1-5 cancel_work (Queued / Running / WaitingForUser / terminal),
// stop_router_reply isolation, and idempotent revise_work never duplicates.
// =========================================================================
#[test]
fn control_work_cancel_queued_running_finalizing_and_idempotent_revise_never_duplicates()
 {
    let root = temp_dir("control-matrix");
    let gate = PromptGate::new();
    let revised_runs = Arc::new(AtomicUsize::new(0));
    let rev_c = Arc::clone(&revised_runs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "spawn-3" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-q".into(),
                            "dispatch_work".into(),
                            json!({"brief": "queued-work", "request_id": "cw-q"}),
                        ),
                        (
                            "c-r".into(),
                            "dispatch_work".into(),
                            json!({"brief": "running-work", "request_id": "cw-r"}),
                        ),
                        (
                            "c-w".into(),
                            "dispatch_work".into(),
                            json!({"brief": "waiting-work", "request_id": "cw-w"}),
                        ),
                    ]);
                }
                if req.last_user == "hold-router-stop" {
                    g.enter_and_wait("hold-router-stop");
                    return MockReply::Text("should-be-stopped".into());
                }
                return MockReply::Text("ok".into());
            }
            if req.last_user == "running-work" {
                g.enter_and_wait("running-work");
                return MockReply::Text("run-done".into());
            }
            if req.last_user == "revised-brief-v2" {
                rev_c.fetch_add(1, Ordering::SeqCst);
                g.record_arrival("revised-v2-ran");
                return MockReply::Text("v2-done".into());
            }
            MockReply::Text("worker-done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 12001, "spawn-3")
        .unwrap();
    wait_idle(&handle, &router_id, "router spawned 3 workers");
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 3);
    let w_queued = works
        .iter()
        .find(|w| w.title.contains("queued-work"))
        .unwrap()
        .work_id
        .clone();
    let w_running = works
        .iter()
        .find(|w| w.title.contains("running-work"))
        .unwrap()
        .work_id
        .clone();
    let w_waiting = works
        .iter()
        .find(|w| w.title.contains("waiting-work"))
        .unwrap()
        .work_id
        .clone();

    // 1. Cancel Queued worker -> cancels receipt immediately.
    let c_queued = handle.cancel_work(&router_id, &w_queued).unwrap();
    assert_eq!(c_queued.outcome, "cancelled");
    assert_eq!(c_queued.cancelled_receipt_ids.len(), 1);
    assert_eq!(
        handle.receipt_state(&c_queued.cancelled_receipt_ids[0]),
        Some(ReceiptState::Cancelled)
    );

    // 2. Park w_waiting in WaitingForUser and cancel it -> clears card + receipts.
    lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .park_pending_card(
            &w_waiting,
            PendingCard::ToolApproval {
                card_id: "card-w-wait".into(),
                created_at_ms: 1,
                tool_name: "powershell".into(),
                target_summary: "t".into(),
                args_hash: "h".into(),
                risk_reason: "r".into(),
                command_preview: "cmd".into(),
            },
            None,
        )
        .unwrap();
    let c_wait = handle.cancel_work(&router_id, &w_waiting).unwrap();
    assert_eq!(c_wait.outcome, "cancelled");
    assert_eq!(handle.session_pending_cards(&w_waiting).len(), 0);

    // 3. Start running-work, then test `stop_router_reply` stops ONLY Router!
    handle.set_autonomous_drain(true);
    gate.wait_for_key("running-work", Duration::from_secs(5));
    handle
        .submit_router_message(&router_id, 12002, "hold-router-stop")
        .unwrap();
    gate.wait_for_key("hold-router-stop", Duration::from_secs(5));
    let stop_r = handle.stop_router_reply(&router_id).unwrap();
    assert!(
        matches!(stop_r.outcome.as_str(), "cancelled" | "stopping"),
        "{stop_r:?}"
    );
    gate.release("hold-router-stop");
    wait_idle(&handle, &router_id, "router stopped");
    assert_eq!(
        handle.session_status(&w_running),
        TurnStatus::Running,
        "stop_router_reply must NOT cancel child workers"
    );

    // 4. Revise running-work idempotently -> cancels old run, settles, enqueues strictly ONE receipt!
    let rev1 = handle
        .revise_work(&router_id, &w_running, "revised-brief-v2", "rev-id-1")
        .unwrap();
    gate.release("running-work");
    assert!(!rev1.deduplicated);
    let rev2 = handle
        .revise_work(&router_id, &w_running, "revised-brief-v2", "rev-id-1")
        .unwrap();
    assert!(rev2.deduplicated);
    assert_eq!(rev1.receipt_id, rev2.receipt_id);
    assert_eq!(
        handle.revise_work(
            &router_id,
            &w_running,
            "conflicting-brief",
            "rev-id-1"
        ),
        Err("IDEMPOTENCY_CONFLICT")
    );
    gate.wait_for_key("revised-v2-ran", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.receipt_state(&rev1.receipt_id)
                == Some(ReceiptState::Completed)
                && !handle.session_status(&w_running).is_busy()
        },
        "revised brief v2 completed",
    );
    assert_eq!(
        revised_runs.load(Ordering::SeqCst),
        1,
        "idempotent revise must execute strictly once"
    );

    // 5. Terminal worker cancel -> already_settled.
    let c_term = handle.cancel_work(&router_id, &w_running).unwrap();
    assert_eq!(c_term.outcome, "already_settled");
}
