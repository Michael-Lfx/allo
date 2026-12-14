//! End-to-end integration tests for live `ScopeConfirmCard` interactive
//! write-scope approval, zero-lock suspension, pre-approval drift protection,
//! `USER_DENIED` anti-bypass, cold-restart `BootId` ticket invalidation, and
//! fail-closed `.flowy/` / escape hard-denies.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_until,
};
use flowy_agent::{
    ActionReversibility, AgentHandle, AgentWorkspace, CardAction,
    CardSelection, ChildWorkState, PendingCard, TurnStatus,
};
use serde_json::json;

fn wait_worker_settled_or_waiting(
    handle: &AgentHandle,
    router_id: &str,
    expected_count: usize,
    label: &str,
) {
    wait_until(
        Duration::from_secs(15),
        || {
            let works = handle.child_works(router_id);
            works.len() >= expected_count
                && works.iter().all(|w| {
                    !handle.session_status(&w.work_id).is_busy()
                        && matches!(
                            w.state,
                            ChildWorkState::AwaitingApproval
                                | ChildWorkState::Completed
                                | ChildWorkState::Delivered
                                | ChildWorkState::Partial
                                | ChildWorkState::Failed
                        )
                })
        },
        label,
    );
}

#[test]
fn out_of_scope_write_suspends_with_scope_confirm_card_without_holding_locks() {
    let root = temp_dir("scope-confirm-zero-lock");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "initial declared\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("extra.md"), "initial extra\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("other.md"), "initial other\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Scope Test".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("task-a-expand")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-a".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Task A",
                            "brief": "worker-a-expand: write extra.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-scope-a"
                        }),
                    )]);
                }
                if req.last_tool_result.is_none()
                    && req.last_user.contains("task-b-independent")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Task B",
                            "brief": "worker-b-other: write other.md",
                            "mode": "read_write",
                            "expected_files": ["other.md"],
                            "request_id": "req-scope-b"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("worker-a-expand")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-extra".into(),
                    "write_file".into(),
                    json!({
                        "path": "extra.md",
                        "content": "updated extra content\n"
                    }),
                )]);
            }
            if req.last_user.contains("worker-b-other")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-other".into(),
                    "write_file".into(),
                    json!({
                        "path": "other.md",
                        "content": "updated by worker b\n"
                    }),
                )]);
            }
            MockReply::Text("Worker settled.".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-scope".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");

    handle
        .submit_router_message(&router_id, 72001, "task-a-expand")
        .expect("submit task A");
    wait_worker_settled_or_waiting(&handle, &router_id, 1, "worker A waiting");

    let worker_a = handle.child_works(&router_id)[0].work_id.clone();
    assert_eq!(handle.session_status(&worker_a), TurnStatus::WaitingForUser);
    let cards = handle.session_pending_cards(&worker_a);
    assert_eq!(cards.len(), 1);
    match &cards[0] {
        PendingCard::ScopeConfirm {
            ticket_id,
            reversibility,
            targets,
            is_frozen_inventory,
            ..
        } => {
            assert_ne!(ticket_id, "");
            assert_eq!(
                *reversibility,
                ActionReversibility::ReversibleLocalWrite
            );
            assert!(*is_frozen_inventory);
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].relative_path, "extra.md");
            assert!(targets[0].exists_on_disk);
            assert!(targets[0].expected_sha256.is_some());
        }
        other => panic!("expected PendingCard::ScopeConfirm, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(ws.join("extra.md"))
            .expect("scope confirm test"),
        "initial extra\n"
    );

    // Zero-lock invariant: independent Worker B writes other.md cleanly while
    // Worker A remains parked waiting for user approval.
    handle
        .submit_router_message(&router_id, 72002, "task-b-independent")
        .expect("submit task B");
    wait_until(
        Duration::from_secs(15),
        || {
            handle.child_works(&router_id).iter().any(|w| {
                w.work_id != worker_a
                    && matches!(
                        w.state,
                        ChildWorkState::Completed | ChildWorkState::Delivered
                    )
            })
        },
        "worker B completed while worker A parked",
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("other.md"))
            .expect("scope confirm test"),
        "updated by worker b\n"
    );
    assert_eq!(handle.session_status(&worker_a), TurnStatus::WaitingForUser);
}

#[test]
fn approve_scope_consumes_ticket_and_preserves_narrow_lock_on_third_file() {
    let root = temp_dir("scope-confirm-approve-narrow");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "declared\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("extra.md"), "before-extra\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("third.md"), "before-third\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let approved_step = Arc::new(AtomicUsize::new(0));
    let approved_step_c = Arc::clone(&approved_step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Approve Narrow".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("approve-narrow-test")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Narrow Expand",
                            "brief": "worker-approve-narrow: update extra.md then attempt third.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-approve-narrow"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("[ScopeApproved]") {
                let s = approved_step_c.fetch_add(1, Ordering::SeqCst);
                if s == 0 {
                    return MockReply::ToolCalls(vec![(
                        "c-write-extra-ok".into(),
                        "write_file".into(),
                        json!({
                            "path": "extra.md",
                            "content": "after-approved-extra\n"
                        }),
                    )]);
                }
                if s == 1 {
                    // Attempting a third unapproved file must STILL suspend
                    // with a new ScopeConfirmCard (narrow lock preserved!).
                    return MockReply::ToolCalls(vec![(
                        "c-write-third-blocked".into(),
                        "write_file".into(),
                        json!({
                            "path": "third.md",
                            "content": "should-not-write-without-confirm\n"
                        }),
                    )]);
                }
                return MockReply::Text("Done.".into());
            }
            if req.last_user.contains("worker-approve-narrow")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-extra-1".into(),
                    "write_file".into(),
                    json!({
                        "path": "extra.md",
                        "content": "after-approved-extra\n"
                    }),
                )]);
            }
            MockReply::Text("Done.".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-narrow".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");
    handle
        .submit_router_message(&router_id, 72003, "approve-narrow-test")
        .expect("submit");
    wait_worker_settled_or_waiting(&handle, &router_id, 1, "parked on extra");

    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    let cards = handle.session_pending_cards(&worker_id);
    assert_eq!(cards.len(), 1);
    let (card_id, ticket_id) = match &cards[0] {
        PendingCard::ScopeConfirm {
            card_id, ticket_id, ..
        } => (card_id.clone(), ticket_id.clone()),
        other => panic!("expected ScopeConfirm, got {other:?}"),
    };

    // Wrong ticket_id must fail closed and leave card intact.
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: worker_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::ApproveScope {
                ticket_id: "wrong-ticket-id".into(),
            },
        }),
        Err("notice.card_selection_invalid")
    );
    assert_eq!(handle.session_pending_cards(&worker_id).len(), 1);

    // Valid approval executes extra.md, then parks again on unapproved third.md.
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::ApproveScope { ticket_id },
        })
        .expect("approve scope");

    wait_until(
        Duration::from_secs(15),
        || {
            handle.session_status(&worker_id) == TurnStatus::WaitingForUser
                && handle
                    .session_pending_cards(&worker_id)
                    .iter()
                    .any(|c| c.card_id() != card_id)
        },
        "extra.md written and third.md triggered fresh ScopeConfirm",
    );

    assert_eq!(
        std::fs::read_to_string(ws.join("extra.md"))
            .expect("scope confirm test"),
        "after-approved-extra\n"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("third.md"))
            .expect("scope confirm test"),
        "before-third\n",
        "third.md must remain untouched until separately approved"
    );
    let second_cards = handle.session_pending_cards(&worker_id);
    assert_eq!(second_cards.len(), 1);
    match &second_cards[0] {
        PendingCard::ScopeConfirm { targets, .. } => {
            assert_eq!(targets[0].relative_path, "third.md");
        }
        other => {
            panic!("expected second ScopeConfirm for third.md, got {other:?}")
        }
    }
}

#[test]
fn external_file_drift_during_wait_burns_ticket_fail_closed() {
    let root = temp_dir("scope-confirm-drift");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "declared\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("extra.md"), "v0-before-wait\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let saw_invalidated = Arc::new(AtomicBool::new(false));
    let saw_inv_c = Arc::clone(&saw_invalidated);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Drift Test".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("drift-test")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-drift".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Drift Check",
                            "brief": "worker-drift: write extra.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-drift-1"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("[ScopeApprovalInvalidated]") {
                saw_inv_c.store(true, Ordering::SeqCst);
                return MockReply::Text(
                    "Detected drift; stopped without overwriting.".into(),
                );
            }
            if req.last_user.contains("worker-drift")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-drift".into(),
                    "write_file".into(),
                    json!({
                        "path": "extra.md",
                        "content": "stale-overwrite\n"
                    }),
                )]);
            }
            MockReply::Text("Done.".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-drift".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");
    handle
        .submit_router_message(&router_id, 72004, "drift-test")
        .expect("submit");
    wait_worker_settled_or_waiting(&handle, &router_id, 1, "parked for drift");

    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    let (card_id, ticket_id) =
        match &handle.session_pending_cards(&worker_id)[0] {
            PendingCard::ScopeConfirm {
                card_id, ticket_id, ..
            } => (card_id.clone(), ticket_id.clone()),
            other => panic!("expected ScopeConfirm, got {other:?}"),
        };

    // Simulate external user edit while card is pending.
    std::fs::write(ws.join("extra.md"), "USER-EDITED-DURING-WAIT\n")
        .expect("scope confirm test");

    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker_id.clone(),
            card_id,
            selection: CardSelection::ApproveScope { ticket_id },
        })
        .expect("resolve drifted card");

    wait_until(
        Duration::from_secs(15),
        || {
            !handle.session_status(&worker_id).is_busy()
                && saw_invalidated.load(Ordering::SeqCst)
        },
        "worker received ScopeApprovalInvalidated",
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("extra.md"))
            .expect("scope confirm test"),
        "USER-EDITED-DURING-WAIT\n",
        "external user edit must never be overwritten after drift"
    );
}

#[test]
fn deny_scope_blocks_tool_bypass_in_same_turn() {
    let root = temp_dir("scope-confirm-deny");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "declared\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("extra.md"), "keep-extra\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let bypass_result: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let bypass_res_c = Arc::clone(&bypass_result);
    let bypass_attempted = Arc::new(AtomicBool::new(false));
    let bypass_att_c = Arc::clone(&bypass_attempted);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Deny Test".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("deny-scope-test")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-deny".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Deny Test",
                            "brief": "worker-deny: try extra.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-deny-1"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("[UserDenied]") {
                if !bypass_att_c.swap(true, Ordering::SeqCst) {
                    return MockReply::ToolCalls(vec![(
                        "c-bypass".into(),
                        "write_file".into(),
                        json!({
                            "path": "declared.md",
                            "content": "BYPASS_WRITE\n"
                        }),
                    )]);
                }
                *bypass_res_c.lock().expect("scope confirm test") =
                    req.last_tool_result.clone();
                return MockReply::Text("Stopped after denial.".into());
            }
            if req.last_user.contains("worker-deny")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-extra".into(),
                    "write_file".into(),
                    json!({
                        "path": "extra.md",
                        "content": "unwanted\n"
                    }),
                )]);
            }
            MockReply::Text("Done.".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-deny".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");
    handle
        .submit_router_message(&router_id, 72005, "deny-scope-test")
        .expect("submit");
    wait_worker_settled_or_waiting(&handle, &router_id, 1, "parked for deny");

    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    let (card_id, ticket_id) =
        match &handle.session_pending_cards(&worker_id)[0] {
            PendingCard::ScopeConfirm {
                card_id, ticket_id, ..
            } => (card_id.clone(), ticket_id.clone()),
            other => panic!("expected ScopeConfirm, got {other:?}"),
        };

    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker_id.clone(),
            card_id,
            selection: CardSelection::DenyScope {
                ticket_id,
                reason: Some("do not modify extra.md".into()),
            },
        })
        .expect("deny scope");

    wait_until(
        Duration::from_secs(15),
        || {
            !handle.session_status(&worker_id).is_busy()
                && bypass_result.lock().expect("scope confirm test").is_some()
        },
        "denied turn settled with anti-bypass enforcement",
    );
    assert!(
        bypass_result
            .lock()
            .expect("scope confirm test")
            .as_deref()
            .is_some_and(|r| r.contains("USER_DENIED")),
        "same-turn write after DenyScope must be blocked with USER_DENIED: {:?}",
        bypass_result.lock().expect("scope confirm test")
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("declared.md"))
            .expect("scope confirm test"),
        "declared\n"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("extra.md"))
            .expect("scope confirm test"),
        "keep-extra\n"
    );
}

#[test]
fn cold_restart_preserves_card_and_rejects_expired_monotonic_ticket() {
    let root = temp_dir("scope-confirm-restart");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "declared\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("extra.md"), "keep-across-restart\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let saw_restart_invalidated = Arc::new(AtomicBool::new(false));
    let saw_ri_c = Arc::clone(&saw_restart_invalidated);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Restart Test".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("restart-scope-test")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-restart".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Restart Scope",
                            "brief": "worker-restart: write extra.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-restart-1"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("[ScopeApprovalInvalidated]") {
                saw_ri_c.store(true, Ordering::SeqCst);
                return MockReply::Text(
                    "Ticket invalidated by restart; stopped.".into(),
                );
            }
            if req.last_user.contains("worker-restart")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-restart".into(),
                    "write_file".into(),
                    json!({
                        "path": "extra.md",
                        "content": "must-not-write-after-restart\n"
                    }),
                )]);
            }
            MockReply::Text("Done.".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-restart".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");
    handle
        .submit_router_message(&router_id, 72006, "restart-scope-test")
        .expect("submit");
    wait_worker_settled_or_waiting(
        &handle,
        &router_id,
        1,
        "parked pre-restart",
    );

    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    assert_eq!(
        handle.session_status(&worker_id),
        TurnStatus::WaitingForUser
    );
    handle.prepare_shutdown_with_timeout(Duration::from_millis(200));
    drop(handle);

    // Cold restart opens RuntimeStore with a brand-new BootId.
    let reopened = AgentHandle::with_config(root.0.clone(), server.config());
    assert_eq!(
        reopened.session_status(&worker_id),
        TurnStatus::WaitingForUser
    );
    let cards = reopened.session_pending_cards(&worker_id);
    assert_eq!(cards.len(), 1);
    let (card_id, ticket_id) = match &cards[0] {
        PendingCard::ScopeConfirm {
            card_id, ticket_id, ..
        } => (card_id.clone(), ticket_id.clone()),
        other => panic!(
            "expected persisted ScopeConfirm after restart, got {other:?}"
        ),
    };

    reopened
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker_id.clone(),
            card_id,
            selection: CardSelection::ApproveScope { ticket_id },
        })
        .expect("resolve stale post-restart card");

    wait_until(
        Duration::from_secs(15),
        || {
            !reopened.session_status(&worker_id).is_busy()
                && saw_restart_invalidated.load(Ordering::SeqCst)
        },
        "post-restart ticket rejected fail-closed",
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("extra.md"))
            .expect("scope confirm test"),
        "keep-across-restart\n"
    );
}

#[test]
fn reserved_flowy_path_and_escape_never_trigger_scope_confirm_card() {
    let root = temp_dir("scope-confirm-hard-deny");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "declared\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let step = Arc::new(AtomicUsize::new(0));
    let tool_errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let step_c = Arc::clone(&step);
    let errs_c = Arc::clone(&tool_errors);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Hard Deny".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("hard-deny-test")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-hd".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Hard Deny",
                            "brief": "worker-hard-deny: probe .flowy and escape",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-hd-1"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if let Some(res) = req.last_tool_result.as_deref() {
                errs_c
                    .lock()
                    .expect("scope confirm test")
                    .push(res.to_owned());
            }
            match step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "c-bad-flowy".into(),
                    "write_file".into(),
                    json!({
                        "path": ".flowy/reports/forged.json",
                        "content": "{\"ok\":true}"
                    }),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "c-bad-escape".into(),
                    "write_file".into(),
                    json!({
                        "path": "../escaped.md",
                        "content": "escaped"
                    }),
                )]),
                _ => MockReply::Text("Both hard-denied cleanly.".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-hd".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");
    handle
        .submit_router_message(&router_id, 72007, "hard-deny-test")
        .expect("submit");
    wait_worker_settled_or_waiting(&handle, &router_id, 1, "hard-deny settled");

    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    assert_ne!(
        handle.session_status(&worker_id),
        TurnStatus::WaitingForUser,
        "reserved .flowy/ and workspace escape must HardDeny without popping ScopeConfirmCard"
    );
    assert_eq!(handle.session_pending_cards(&worker_id), Vec::new());
    let errs = tool_errors.lock().expect("scope confirm test").clone();
    assert_eq!(errs.len(), 2, "expected 2 hard-deny tool results: {errs:?}");
    assert!(
        errs[0].contains(".flowy/") || errs[0].contains("RESERVED"),
        "expected .flowy hard-deny, got: {}",
        errs[0]
    );
    assert!(
        errs[1].contains("outside")
            || errs[1].contains("WRITE_SCOPE_RESTRICTED"),
        "expected escape hard-deny, got: {}",
        errs[1]
    );
    assert!(
        !flowy_core::fs::exists(ws.join(".flowy/reports/forged.json"))
            .expect("exists")
    );
    assert!(
        !flowy_core::fs::exists(root.0.join("escaped.md")).expect("exists")
    );
}

#[test]
fn approve_scope_on_contended_file_returns_busy_without_burning_ticket() {
    let root = temp_dir("scope-confirm-busy-no-burn");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "declared\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("extra.md"), "initial-extra\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let blocker_release =
        Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let blocker_release_c = Arc::clone(&blocker_release);
    let blocker_entered = Arc::new(AtomicBool::new(false));
    let blocker_entered_c = Arc::clone(&blocker_entered);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Busy No Burn".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("task-a-park")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-a".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Task A",
                            "brief": "worker-a-park: write extra.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-busy-a"
                        }),
                    )]);
                }
                if req.last_tool_result.is_none()
                    && req.last_user.contains("task-b-hold-extra")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Task B Holder",
                            "brief": "worker-b-hold-extra: inspect only",
                            "mode": "read_write",
                            "expected_files": ["extra.md"],
                            "request_id": "req-busy-b"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("worker-b-hold-extra") {
                blocker_entered_c.store(true, Ordering::SeqCst);
                let (lock, cv) = &*blocker_release_c;
                let mut released = lock.lock().expect("scope confirm test");
                while !*released {
                    released = cv.wait(released).expect("scope confirm test");
                }
                drop(released);
                return MockReply::Text(
                    "Holder finished without modifying.".into(),
                );
            }
            if req.last_user.contains("[ScopeApproved]") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "c-write-extra-after-busy".into(),
                        "write_file".into(),
                        json!({
                            "path": "extra.md",
                            "content": "written-with-unburned-ticket\n"
                        }),
                    )]);
                }
                return MockReply::Text("Approved write finished.".into());
            }
            if req.last_user.contains("worker-a-park")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-extra-initial".into(),
                    "write_file".into(),
                    json!({
                        "path": "extra.md",
                        "content": "written-with-unburned-ticket\n"
                    }),
                )]);
            }
            MockReply::Text("Done.".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-busy-noburn".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");

    handle
        .submit_router_message(&router_id, 72008, "task-a-park")
        .expect("submit A");
    wait_worker_settled_or_waiting(&handle, &router_id, 1, "worker A parked");
    let worker_a = handle.child_works(&router_id)[0].work_id.clone();
    let (card_id, ticket_id) = match &handle.session_pending_cards(&worker_a)[0]
    {
        PendingCard::ScopeConfirm {
            card_id, ticket_id, ..
        } => (card_id.clone(), ticket_id.clone()),
        other => panic!("expected ScopeConfirm, got {other:?}"),
    };

    // Start sibling Worker B holding narrow write lease on `extra.md`.
    handle
        .submit_router_message(&router_id, 72009, "task-b-hold-extra")
        .expect("submit B");
    wait_until(
        Duration::from_secs(15),
        || blocker_entered.load(Ordering::SeqCst),
        "worker B actively holding extra.md lease",
    );

    // Approving Worker A while sibling holds `extra.md` returns `notice.agent_busy`
    // and MUST leave the card + monotonic ticket unburned!
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: worker_a.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::ApproveScope {
                ticket_id: ticket_id.clone(),
            },
        }),
        Err("notice.agent_busy")
    );
    assert_eq!(handle.session_pending_cards(&worker_a).len(), 1);

    // Release Worker B; retrying ApproveScope with the SAME ticket succeeds.
    {
        let (lock, cv) = &*blocker_release;
        *lock.lock().expect("scope confirm test") = true;
        cv.notify_all();
    }
    wait_until(
        Duration::from_secs(15),
        || {
            handle.child_works(&router_id).iter().any(|w| {
                w.work_id != worker_a
                    && !handle.session_status(&w.work_id).is_busy()
                    && matches!(
                        w.state,
                        ChildWorkState::Completed
                            | ChildWorkState::Delivered
                            | ChildWorkState::Partial
                            | ChildWorkState::Failed
                    )
            })
        },
        "worker B finished releasing lease",
    );

    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker_a.clone(),
            card_id,
            selection: CardSelection::ApproveScope { ticket_id },
        })
        .expect("unburned ticket succeeds once sibling finishes");
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.session_status(&worker_a).is_busy()
                && handle.session_pending_cards(&worker_a).is_empty()
                && std::fs::read_to_string(ws.join("extra.md"))
                    .is_ok_and(|c| c == "written-with-unburned-ticket\n")
        },
        "worker A completed write with unburned ticket",
    );
}

#[test]
fn drift_on_unexpected_creation_and_unexpected_deletion_burns_ticket() {
    let root = temp_dir("scope-confirm-existence-drift");
    let ws = root.0.join("workspace");
    std::fs::create_dir_all(&ws).expect("scope confirm test");
    std::fs::write(ws.join("declared.md"), "declared\n")
        .expect("scope confirm test");
    std::fs::write(ws.join("to_delete.md"), "before-delete\n")
        .expect("scope confirm test");

    let gate = PromptGate::new();
    let invalidated_count = Arc::new(AtomicUsize::new(0));
    let inv_c = Arc::clone(&invalidated_count);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if req.tool_names.is_empty() {
                return MockReply::Text("Existence Drift".into());
            }
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("task-new-file")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-new".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "New File Drift",
                            "brief": "worker-new-file: create brand_new.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-exist-new"
                        }),
                    )]);
                }
                if req.last_tool_result.is_none()
                    && req.last_user.contains("task-del-file")
                {
                    return MockReply::ToolCalls(vec![(
                        "c-disp-del".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Delete File Drift",
                            "brief": "worker-del-file: edit to_delete.md",
                            "mode": "read_write",
                            "expected_files": ["declared.md"],
                            "request_id": "req-exist-del"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("[ScopeApprovalInvalidated]") {
                inv_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text("Stopped on existence drift.".into());
            }
            if req.last_user.contains("worker-new-file")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-create-new".into(),
                    "write_file".into(),
                    json!({
                        "path": "brand_new.md",
                        "content": "agent-created\n"
                    }),
                )]);
            }
            if req.last_user.contains("worker-del-file")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "c-write-del".into(),
                    "write_file".into(),
                    json!({
                        "path": "to_delete.md",
                        "content": "agent-recreated\n"
                    }),
                )]);
            }
            MockReply::Text("Done.".into())
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-exist-drift".into(),
            root: ws.clone(),
        })
        .expect("create project router");
    handle
        .select_session(&router_id)
        .expect("scope confirm test");

    // 1) Unexpected creation during approval wait (`exists_on_disk: false -> true`).
    handle
        .submit_router_message(&router_id, 72010, "task-new-file")
        .expect("submit new-file task");
    wait_worker_settled_or_waiting(&handle, &router_id, 1, "parked new-file");
    let worker_new = handle.child_works(&router_id)[0].work_id.clone();
    let (card_new, ticket_new) =
        match &handle.session_pending_cards(&worker_new)[0] {
            PendingCard::ScopeConfirm {
                card_id,
                ticket_id,
                targets,
                ..
            } => {
                assert!(!targets[0].exists_on_disk);
                (card_id.clone(), ticket_id.clone())
            }
            other => panic!("expected ScopeConfirm, got {other:?}"),
        };
    std::fs::write(ws.join("brand_new.md"), "USER-CREATED-DURING-WAIT\n")
        .expect("external create");
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker_new.clone(),
            card_id: card_new,
            selection: CardSelection::ApproveScope {
                ticket_id: ticket_new,
            },
        })
        .expect("resolve created-drift");
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.session_status(&worker_new).is_busy()
                && invalidated_count.load(Ordering::SeqCst) >= 1
        },
        "unexpected creation invalidated",
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("brand_new.md"))
            .expect("scope confirm test"),
        "USER-CREATED-DURING-WAIT\n"
    );

    // 2) Unexpected deletion during approval wait (`exists_on_disk: true -> false`).
    handle
        .submit_router_message(&router_id, 72011, "task-del-file")
        .expect("submit del-file task");
    wait_worker_settled_or_waiting(&handle, &router_id, 2, "parked del-file");
    let worker_del = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id != worker_new)
        .expect("del worker")
        .work_id;
    let (card_del, ticket_del) =
        match &handle.session_pending_cards(&worker_del)[0] {
            PendingCard::ScopeConfirm {
                card_id,
                ticket_id,
                targets,
                ..
            } => {
                assert!(targets[0].exists_on_disk);
                (card_id.clone(), ticket_id.clone())
            }
            other => panic!("expected ScopeConfirm, got {other:?}"),
        };
    std::fs::remove_file(ws.join("to_delete.md")).expect("external delete");
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker_del.clone(),
            card_id: card_del,
            selection: CardSelection::ApproveScope {
                ticket_id: ticket_del,
            },
        })
        .expect("resolve deleted-drift");
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.session_status(&worker_del).is_busy()
                && invalidated_count.load(Ordering::SeqCst) >= 2
        },
        "unexpected deletion invalidated",
    );
    assert!(
        !flowy_core::fs::exists(ws.join("to_delete.md")).expect("exists"),
        "deleted file must not be recreated after drift invalidation"
    );
}
