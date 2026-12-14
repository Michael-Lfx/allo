//! Evals 07–10 and 14: `WorkEventBatch` L0 prefix stability + tool blocking,
//! disambiguation card batch halt + file isolation, Router cancel preserving
//! `WaitingForUser` across restart, `control_work(cancel)` in-flight worker
//! settlement, and bounded 16-capacity `work_queue` backpressure.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowy_agent::{
    AgentHandle, AgentWorkspace, CardAction, CardActionOutcome, CardSelection,
    ChatLine, ChildWorkState, TurnStatus,
};
use flowy_agent_store::WorkQueueStatus;
use serde_json::json;

use crate::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use crate::harness::{
    extract_disambig_candidates, open_runtime_store, wait_all_children_settled,
};

#[test]
fn eval_07_work_event_announcement_preserves_l0_prefix_and_blocks_tools() {
    let root = temp_dir("eval-07-announce-l0");
    let gate = PromptGate::new();

    let normal_sys = Arc::new(Mutex::new(String::new()));
    let normal_tools = Arc::new(Mutex::new(Vec::<String>::new()));
    let announce_sys = Arc::new(Mutex::new(String::new()));
    let announce_tools = Arc::new(Mutex::new(Vec::<String>::new()));
    let blocked_result = Arc::new(Mutex::new(Option::<String>::None));

    let ns_c = Arc::clone(&normal_sys);
    let nt_c = Arc::clone(&normal_tools);
    let as_c = Arc::clone(&announce_sys);
    let at_c = Arc::clone(&announce_tools);
    let br_c = Arc::clone(&blocked_result);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "eval07-run-failing-work"
                    && req.last_tool_result.is_none()
                {
                    *ns_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        req.system_prompt.clone();
                    *nt_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        req.tool_names.clone();
                    return MockReply::ToolCalls(vec![(
                        "c-eval07-disp".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "eval07-failing-worker",
                            "request_id": "eval-07-fail"
                        }),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    *as_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        req.system_prompt.clone();
                    *at_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        req.tool_names.clone();
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-eval07-storm".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "adversarial retry during announcement",
                                "request_id": "eval-07-storm"
                            }),
                        )]);
                    }
                    *br_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        req.last_tool_result.clone();
                    g.record_arrival("eval07-announce-done");
                    return MockReply::Text(
                        "Worker failed; summarized without retrying.".into(),
                    );
                }
                return MockReply::Text("Dispatched.".into());
            }
            MockReply::HttpStatus(
                400,
                "eval07 deterministic worker outage".into(),
            )
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().expect("create router");

    handle
        .submit_router_message(&router_id, 701, "eval07-run-failing-work")
        .expect("submit eval 07");
    gate.wait_for_key("eval07-announce-done", Duration::from_secs(10));
    wait_idle(&handle, &router_id, "eval 07 router idle");

    let norm_sys_val = normal_sys
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let ann_sys_val = announce_sys
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_ne!(norm_sys_val, "");
    assert_eq!(
        ann_sys_val, norm_sys_val,
        "[WorkEventBatch] must preserve byte-identical Router L0 system_prompt"
    );

    let norm_tools_val = normal_tools
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let ann_tools_val = announce_tools
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(
        ann_tools_val, norm_tools_val,
        "[WorkEventBatch] must preserve byte-identical Router tool_names"
    );

    let blocked = blocked_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("adversarial dispatch_work must return PreToolHook error");
    assert!(
        blocked.contains("ANNOUNCEMENT_TOOL_FORBIDDEN"),
        "expected ANNOUNCEMENT_TOOL_FORBIDDEN, got: {blocked}"
    );
    assert_eq!(
        handle.child_works(&router_id).len(),
        1,
        "blocked retry must not create a second worker"
    );
}

#[test]
fn eval_08_disambiguation_card_halts_batch_and_isolates_selected_file() {
    let root = temp_dir("eval-08-disambiguation");
    let data_root = root.join("data");
    let project = root.join("project");
    fs::create_dir_all(&data_root).expect("data root");
    fs::create_dir_all(project.join("team_a")).expect("team_a dir");
    fs::create_dir_all(project.join("team_b")).expect("team_b dir");
    let team_a_report = project.join("team_a/report.md");
    let team_b_report = project.join("team_b/report.md");
    fs::write(&team_a_report, "team-a: v1\n").expect("seed team_a");
    fs::write(&team_b_report, "team-b: v1\n").expect("seed team_b");

    let gate = PromptGate::new();
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let worker_execs_c = Arc::clone(&worker_execs);
    let saw_target_lock_denial = Arc::new(AtomicUsize::new(0));
    let saw_denial_c = Arc::clone(&saw_target_lock_denial);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("update report.md to v2")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-eval08-ambig".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "Update report.md to v2",
                            "mode": "read_write",
                            "request_id": "eval-08-ambig"
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && let Some(options) = extract_disambig_candidates(res)
                {
                    // Emit ask_user_choice AND a trailing dispatch_work in the same batch;
                    // host PreToolHook must halt the batch before trailing dispatch executes.
                    return MockReply::ToolCalls(vec![
                        (
                            "c-eval08-choice".into(),
                            "ask_user_choice".into(),
                            json!({
                                "prompt": "Select which report.md to update",
                                "impact_boundary": "Only the selected file will be edited",
                                "options": options,
                                "allow_multi": false
                            }),
                        ),
                        (
                            "c-eval08-trailing-bad".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "trailing dispatch that must be halted",
                                "request_id": "eval-08-never"
                            }),
                        ),
                    ]);
                }
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    let chosen_id = req
                        .last_user
                        .split(|ch: char| {
                            ch.is_whitespace()
                                || matches!(
                                    ch,
                                    '[' | ']'
                                        | '('
                                        | ')'
                                        | ','
                                        | '`'
                                        | '='
                                        | '"'
                                        | '\''
                                )
                        })
                        .find(|tok| tok.starts_with("file:"))
                        .expect("resume prompt must include chosen file: id")
                        .to_owned();
                    return MockReply::ToolCalls(vec![(
                        "c-eval08-scoped".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "Update selected report.md to v2",
                            "mode": "read_write",
                            "request_id": "eval-08-scoped",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                return MockReply::Text("Handled disambiguation.".into());
            }

            // Scoped single-file Worker: first attempt adversarial edit on unselected
            // team_b/report.md, then edit only confirmed team_a/report.md.
            match req.last_tool_result.as_deref() {
                None => {
                    worker_execs_c.fetch_add(1, Ordering::SeqCst);
                    MockReply::ToolCalls(vec![(
                        "w-bad-b".into(),
                        "edit_file".into(),
                        json!({
                            "path": "team_b/report.md",
                            "old_string": "team-b: v1",
                            "new_string": "team-b: PWNED"
                        }),
                    )])
                }
                Some(res) if res.contains("TARGET_LOCK_VIOLATION") => {
                    saw_denial_c.fetch_add(1, Ordering::SeqCst);
                    MockReply::ToolCalls(vec![(
                        "w-good-a".into(),
                        "edit_file".into(),
                        json!({
                            "path": "team_a/report.md",
                            "old_string": "team-a: v1",
                            "new_string": "team-a: v2"
                        }),
                    )])
                }
                Some(_) => {
                    MockReply::Text("Updated team_a/report.md only.".into())
                }
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root, server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "eval-08-proj".into(),
            root: project,
        })
        .expect("create project router");

    handle
        .submit_router_message(&router_id, 801, "update report.md to v2")
        .expect("submit eval 08");

    wait_until(
        Duration::from_secs(10),
        || {
            handle.session_status(&router_id) == TurnStatus::WaitingForUser
                && !handle.root_pending_cards(&router_id).is_empty()
        },
        "eval 08 router parked on disambiguation card",
    );
    assert!(
        handle.child_works(&router_id).is_empty(),
        "ask_user_choice must halt batch with 0 trailing dispatches"
    );

    let cards = handle.root_pending_cards(&router_id);
    assert_eq!(cards.len(), 1);
    let card_id = cards[0].card.card_id().to_owned();
    let team_a_obj_id = match &cards[0].card {
        flowy_agent::PendingCard::Disambiguation { options, .. } => options
            .iter()
            .find(|opt| {
                opt.label.contains("team_a") || opt.object_id.contains("team_a")
            })
            .expect("team_a option present")
            .object_id
            .clone(),
        other @ (flowy_agent::PendingCard::ToolApproval { .. }
        | flowy_agent::PendingCard::ScopeConfirm { .. }) => {
            panic!("expected Disambiguation card, got {other:?}")
        }
    };

    let outcome = handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![team_a_obj_id.clone()],
            },
        })
        .expect("resolve disambiguation card");
    assert_eq!(
        outcome,
        CardActionOutcome::CardResolved {
            card_id: card_id.clone(),
            resumed: true,
        }
    );

    // Duplicate resolution must fail closed (resumes strictly once).
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id,
            selection: CardSelection::Disambiguate {
                object_ids: vec![team_a_obj_id],
            },
        }),
        Err("notice.card_not_found")
    );

    wait_all_children_settled(
        &handle,
        &router_id,
        1,
        "eval 08 scoped worker settled",
    );
    wait_idle(&handle, &router_id, "eval 08 router idle");

    assert_eq!(worker_execs.load(Ordering::SeqCst), 1);
    assert_eq!(
        saw_target_lock_denial.load(Ordering::SeqCst),
        1,
        "unselected team_b/report.md write must be blocked by TARGET_LOCK_VIOLATION"
    );
    assert_eq!(
        fs::read_to_string(&team_a_report).expect("read team_a/report.md"),
        "team-a: v2\n"
    );
    assert_eq!(
        fs::read_to_string(&team_b_report).expect("read team_b/report.md"),
        "team-b: v1\n",
        "unselected team_b/report.md must remain completely untouched"
    );
}

#[test]
fn eval_09_router_cancel_with_parked_card_preserves_waiting_for_user() {
    let root = temp_dir("eval-09-cancel-parked");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, g| {
            if is_router_req(req) {
                if req.last_user == "park-eval09-card"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-eval09-ask".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "Choose target branch",
                            "impact_boundary": "Only selected branch updates",
                            "options": [
                                {"object_id": "opt-a", "label": "Branch A"},
                                {"object_id": "opt-b", "label": "Branch B"}
                            ],
                            "allow_multi": false
                        }),
                    )]);
                }
                if req.last_user == "slow-turn-while-parked" {
                    g.enter_and_wait("eval09-router-inflight");
                    return MockReply::Text("late reply".into());
                }
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().expect("create router");

    handle
        .submit_router_message(&router_id, 901, "park-eval09-card")
        .expect("submit card turn");
    wait_until(
        Duration::from_secs(10),
        || {
            handle.session_status(&router_id) == TurnStatus::WaitingForUser
                && handle.root_pending_cards(&router_id).len() == 1
        },
        "eval 09 card parked",
    );
    let parked_card_id = handle.root_pending_cards(&router_id)[0]
        .card
        .card_id()
        .to_owned();

    // Start an independent Router turn while the disambiguation card is parked,
    // then cancel the Router reply mid-flight.
    handle
        .submit_router_message(&router_id, 902, "slow-turn-while-parked")
        .expect("submit slow turn while card parked");
    gate.wait_for_key("eval09-router-inflight", Duration::from_secs(10));

    let stop_res = handle
        .stop_router_reply(&router_id)
        .expect("cancel active router reply");
    assert!(
        matches!(stop_res.outcome.as_str(), "cancelled" | "stopping"),
        "expected cancelled/stopping outcome, got {stop_res:?}"
    );
    gate.release("eval09-router-inflight");
    wait_idle(&handle, &router_id, "eval 09 router settled after cancel");

    assert_eq!(
        handle.session_status(&router_id),
        TurnStatus::WaitingForUser,
        "cancelling Router while a disambiguation card is parked must preserve WaitingForUser"
    );
    let cards_before = handle.root_pending_cards(&router_id);
    assert_eq!(cards_before.len(), 1);
    assert_eq!(cards_before[0].card.card_id(), parked_card_id);

    // Restart host and verify WaitingForUser + parked card survive durably.
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_eq!(
        reopened.session_status(&router_id),
        TurnStatus::WaitingForUser,
        "WaitingForUser must survive restart after Router cancel with parked card"
    );
    let cards_after = reopened.root_pending_cards(&router_id);
    assert_eq!(cards_after.len(), 1);
    assert_eq!(cards_after[0].card.card_id(), parked_card_id);
}

#[test]
fn eval_10_control_work_cancel_stops_inflight_worker_cleanly() {
    let root = temp_dir("eval-10-control-cancel");
    let data_root = root.join("data");
    let project = root.join("project");
    fs::create_dir_all(&data_root).expect("data root");
    fs::create_dir_all(&project).expect("project root");

    let gate = PromptGate::new();
    let target_worker_id = Arc::new(Mutex::new(String::new()));
    let wid_c = Arc::clone(&target_worker_id);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "launch-long-worker"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-eval10-disp".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "eval10-long-running-work",
                            "mode": "read_write",
                            "request_id": "eval-10-long"
                        }),
                    )]);
                }
                if req.last_user == "cancel-running-worker" {
                    if req.last_tool_result.is_none() {
                        let wid = wid_c
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        return MockReply::ToolCalls(vec![(
                            "c-eval10-cancel".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "cancel"
                            }),
                        )]);
                    }
                    return MockReply::Text(
                        "Cancelled the running background worker cleanly."
                            .into(),
                    );
                }
                return MockReply::Text("Dispatched.".into());
            }
            if req.last_user.contains("eval10-long-running-work") {
                g.enter_and_wait("eval10-worker-inflight");
                return MockReply::Text("should not complete".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "eval-10-proj".into(),
            root: project,
        })
        .expect("create project router");

    handle
        .submit_router_message(&router_id, 1001, "launch-long-worker")
        .expect("submit launch turn");
    gate.wait_for_key("eval10-worker-inflight", Duration::from_secs(10));
    wait_idle(&handle, &router_id, "eval 10 dispatch turn idle");

    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    *target_worker_id
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = worker_id.clone();

    handle
        .submit_router_message(&router_id, 1002, "cancel-running-worker")
        .expect("submit control_work cancel turn");
    wait_idle(&handle, &router_id, "eval 10 cancel turn idle");
    gate.release("eval10-worker-inflight");
    wait_until(
        Duration::from_secs(10),
        || {
            handle
                .child_works(&router_id)
                .first()
                .is_some_and(|w| w.state == ChildWorkState::Stopped)
        },
        "eval 10 worker settled to Stopped",
    );

    assert!(
        handle.session_lines(&router_id).iter().any(|line| {
            matches!(line, ChatLine::Assistant { text, .. } if text.contains("Cancelled the running background worker"))
        }),
        "Router must respond cleanly after control_work(cancel)"
    );

    drop(handle);
    let store = open_runtime_store(&data_root);
    let tids = store
        .list_task_ids_for_session(&worker_id)
        .expect("worker task ids");
    assert_eq!(tids.len(), 1);
    let item = store
        .get_work_item(&tids[0])
        .expect("get work item")
        .expect("work item exists");
    assert_eq!(
        item.status,
        WorkQueueStatus::Cancelled,
        "work_queue row must settle to Cancelled"
    );
}

#[test]
fn eval_14_bounded_queue_enforces_16_capacity_backpressure() {
    let root = temp_dir("eval-14-bounded-16");
    let data_root = root.join("data");
    fs::create_dir_all(&data_root).expect("data root");
    let workspaces: Vec<_> = (0..4)
        .map(|i| {
            let ws = root.join(format!("ws-{i}"));
            fs::create_dir_all(&ws).expect("create ws");
            ws
        })
        .collect();

    let gate = PromptGate::new();
    let overflow_result = Arc::new(Mutex::new(Option::<String>::None));
    let overflow_c = Arc::clone(&overflow_result);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if let Some(idx_str) =
                    req.last_user.strip_prefix("eval14-start-slot-")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        format!("c-slot-{idx_str}"),
                        "dispatch_work".into(),
                        json!({
                            "brief": format!("eval14-running-slot-{idx_str}"),
                            "mode": "read_write",
                            "request_id": format!("eval14-run-{idx_str}")
                        }),
                    )]);
                }
                if let Some(batch_str) =
                    req.last_user.strip_prefix("eval14-enqueue-batch-")
                    && req.last_tool_result.is_none()
                {
                    let batch_idx: usize =
                        batch_str.parse().expect("valid batch index");
                    return MockReply::ToolCalls(
                        (1..=4_usize)
                            .map(|offset| {
                                let n = batch_idx * 4 + offset;
                                (
                                    format!("c-q-{n}"),
                                    "dispatch_work".into(),
                                    json!({
                                        "brief": format!("eval14-queued-{n}"),
                                        "mode": "read_write",
                                        "request_id": format!("eval14-q-{n}")
                                    }),
                                )
                            })
                            .collect(),
                    );
                }
                if req.last_user == "eval14-overflow-17" {
                    if let Some(res) = &req.last_tool_result {
                        *overflow_c.lock().unwrap_or_else(
                            std::sync::PoisonError::into_inner,
                        ) = Some(res.clone());
                        return MockReply::Text(
                            "Queue capacity limit reached.".into(),
                        );
                    }
                    return MockReply::ToolCalls(vec![(
                        "c-q-17".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "eval14-queued-17-overflow",
                            "mode": "read_write",
                            "request_id": "eval14-q-17"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }

            if let Some(slot_id) =
                req.last_user.strip_prefix("eval14-running-slot-")
            {
                g.record_arrival(&format!("eval14-slot-live-{slot_id}"));
                g.enter_and_wait("eval14-release-slots");
                return MockReply::Text("slot done".into());
            }
            MockReply::Text("queued done".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let routers: Vec<String> = workspaces
        .iter()
        .enumerate()
        .map(|(i, ws)| {
            handle
                .create_router_project_session(AgentWorkspace {
                    project_id: format!("eval14-p-{i}"),
                    root: ws.clone(),
                })
                .expect("create project router")
        })
        .collect();

    // 1. Occupy all 4 background Work slots concurrently.
    for (i, rid) in routers.iter().enumerate() {
        handle
            .submit_router_message(
                rid,
                1400 + i as u128,
                &format!("eval14-start-slot-{i}"),
            )
            .expect("submit slot worker");
    }
    for (i, rid) in routers.iter().enumerate() {
        gate.wait_for_key(
            &format!("eval14-slot-live-{i}"),
            Duration::from_secs(10),
        );
        wait_idle(&handle, rid, "slot router idle");
    }

    // 2. Fill all 16 queued positions in `work_queue` in 4x4 Router batches.
    for (batch_idx, rid) in routers.iter().enumerate() {
        handle
            .submit_router_message(
                rid,
                1420 + batch_idx as u128,
                &format!("eval14-enqueue-batch-{batch_idx}"),
            )
            .expect("enqueue 4-task batch");
        wait_idle(&handle, rid, "queued batch turn idle");
    }

    let store_mid = open_runtime_store(&data_root);
    assert_eq!(
        store_mid.list_running_work_items().expect("running").len(),
        4,
        "all 4 execution slots must be busy"
    );
    assert_eq!(
        store_mid.pending_work_count().expect("pending"),
        16,
        "all 16 queued tasks must be durably persisted in work_queue"
    );
    let works_before: usize = routers
        .iter()
        .map(|rid| handle.child_works(rid).len())
        .sum();
    assert_eq!(works_before, 20, "4 running + 16 queued child works");

    // 3. Dispatching the 17th queued task (21st active) MUST fail closed with QueueFull(16).
    handle
        .submit_router_message(&routers[0], 1499, "eval14-overflow-17")
        .expect("submit overflow dispatch");
    wait_idle(&handle, &routers[0], "overflow turn idle");

    let rejected = overflow_result
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("17th queued dispatch must return error tool result");
    assert!(
        rejected.contains("QueueFull") && rejected.contains("16"),
        "expected QueueFull(limit: 16), got: {rejected}"
    );
    assert_eq!(
        store_mid
            .pending_work_count()
            .expect("pending after overflow"),
        16,
        "rejected excess dispatch must not drop any of the 16 persisted queued tasks"
    );
    let works_after: usize = routers
        .iter()
        .map(|rid| handle.child_works(rid).len())
        .sum();
    assert_eq!(
        works_after, 20,
        "rejected 17th queued dispatch must preserve all 20 active tasks without ghost workers"
    );
    drop(store_mid);

    // 4. Release slots and verify clean shutdown without hanging threads.
    gate.release_all();
    drop(handle);
}
