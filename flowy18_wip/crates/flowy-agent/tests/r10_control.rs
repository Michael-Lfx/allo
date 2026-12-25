//! Main must keep accepting, querying, and interjecting conversation input
//! while all four Work slots are blocked and 16 waiting Works are queued,
//! while rejecting cross-root cancellation and promoting strictly one queued
//! Work when a single running Work is stopped.

mod common;

use common::{
    MockReply, PromptGate, RouterMockServer, effective_wait_timeout,
    is_router_req, temp_dir, wait_idle, wait_until,
};
use flowy_agent::{
    AgentHandle, AgentUpdate, AgentWorkspace, ChatLine, ChildWorkState,
    DispatchWorkResult, EffectOutcome, ReceiptState, ToolCallArgs,
    ToolDefinition, ToolExecutionResult, ToolProvider, ToolProviderContext,
    ToolRegistry, ToolRunContext, WorkAccessMode,
};
use flowy_core::{
    fs,
    persistence::{atomic_write_durable, windows_extended_path},
};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

type ControlTestResult = Result<(), Box<dyn std::error::Error>>;

struct ReleaseOnDrop(Arc<PromptGate>);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release_all();
    }
}

fn snapshot_runs(runs: &Mutex<Vec<String>>) -> Vec<String> {
    runs.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn count_routers_in_state(
    host: &AgentHandle,
    routers: &[String],
    state: ChildWorkState,
) -> usize {
    routers
        .iter()
        .filter(|id| host.child_works(id).iter().any(|w| w.state == state))
        .count()
}

fn extract_dispatch_result(
    host: &AgentHandle,
    router_id: &str,
) -> Result<DispatchWorkResult, Box<dyn std::error::Error>> {
    let record = host
        .session_invocation_records(router_id)
        .into_iter()
        .rev()
        .find(|inv| inv.tool_name == "dispatch_work" && !inv.is_error)
        .ok_or("successful dispatch_work invocation")?;
    serde_json::from_str(record.output.as_deref().unwrap_or_default())
        .map_err(Into::into)
}

fn latest_query_status_json(
    host: &AgentHandle,
    router_id: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let record = host
        .session_invocation_records(router_id)
        .into_iter()
        .rev()
        .find(|inv| inv.tool_name == "query_work_status" && !inv.is_error)
        .ok_or("successful query_work_status invocation")?;
    serde_json::from_str(record.output.as_deref().unwrap_or_default())
        .map_err(Into::into)
}

fn assert_exact_single_executions(runs: &[String], prefix: &str, total: usize) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for key in runs {
        *counts.entry(key.clone()).or_default() += 1;
    }
    assert_eq!(
        runs.len(),
        total,
        "expected {total} total worker executions without duplicates, got {runs:?}",
    );
    assert_eq!(
        counts.len(),
        total,
        "unexpected distinct worker execution set: {counts:?}",
    );
    for n in 0..total {
        let key = format!("{prefix}{n}");
        assert_eq!(
            counts.get(&key).copied(),
            Some(1),
            "expected {key} to execute strictly once, saw {counts:?}",
        );
    }
}

#[test]
fn main_receipt_progresses_with_four_occupied_slots() -> ControlTestResult {
    const RUNNING_SLOTS: usize = 4;
    const QUEUED_WORKS: usize = 16;
    const TOTAL_WORKS: usize = RUNNING_SLOTS + QUEUED_WORKS;

    let root = temp_dir("r10-four");
    let gate = PromptGate::new();
    let worker_runs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let runs_c = Arc::clone(&worker_runs);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if !is_router_req(req) {
                let key = req.last_user.trim().to_owned();
                runs_c
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(key.clone());
                g.enter_and_wait(&key);
                return MockReply::Text(format!("work finished: {key}"));
            }
            if req.last_user == "progress?" {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "query-progress".into(),
                        "query_work_status".into(),
                        json!({}),
                    )]);
                }
                return MockReply::Text("progress-reply".into());
            }
            if req.last_user == "interject?" {
                return MockReply::Text("interject-reply".into());
            }
            if req.last_user == "final-progress?" {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "query-final".into(),
                        "query_work_status".into(),
                        json!({}),
                    )]);
                }
                return MockReply::Text("final-progress-reply".into());
            }
            if req.last_user.starts_with("process-")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "dispatch".into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": req.last_user,
                        "mode": "read_only",
                        "request_id": req.last_user,
                    }),
                )]);
            }
            MockReply::Text("accepted".into())
        }),
    );
    let host = AgentHandle::with_config(root.to_path_buf(), server.config());
    let _release = ReleaseOnDrop(Arc::clone(&gate));
    host.set_autonomous_drain(true);
    assert_eq!(host.max_concurrent_works(), RUNNING_SLOTS);

    let limit = Duration::from_secs(30);
    let mut routers = Vec::with_capacity(TOTAL_WORKS);
    let mut dispatches = Vec::with_capacity(TOTAL_WORKS);

    // Phase 1: Occupy all four real Work execution slots across independent roots.
    for n in 0..RUNNING_SLOTS {
        let project = root.join(format!("office-{n}"));
        std::fs::create_dir_all(&project)?;
        let id = host.create_router_project_session(AgentWorkspace {
            project_id: format!("p-{n}"),
            root: project,
        })?;
        host.submit_router_message(
            &id,
            (n + 1) as u128,
            &format!("process-{n}"),
        )?;
        wait_idle(&host, &id, "dispatch returned");
        dispatches.push(extract_dispatch_result(&host, &id)?);
        routers.push(id);
    }
    gate.wait_for_arrivals(RUNNING_SLOTS, limit);
    wait_until(
        limit,
        || {
            count_routers_in_state(&host, &routers, ChildWorkState::Running)
                == RUNNING_SLOTS
        },
        "all slots active",
    );

    // Phase 2: Saturate the bounded 16-item SQLite Work queue behind the 4 running slots.
    for n in RUNNING_SLOTS..TOTAL_WORKS {
        let project = root.join(format!("office-{n}"));
        std::fs::create_dir_all(&project)?;
        let id = host.create_router_project_session(AgentWorkspace {
            project_id: format!("p-{n}"),
            root: project,
        })?;
        host.submit_router_message(
            &id,
            (n + 1) as u128,
            &format!("process-{n}"),
        )?;
        wait_idle(&host, &id, "queued dispatch returned");
        dispatches.push(extract_dispatch_result(&host, &id)?);
        routers.push(id);
    }

    let busy =
        || count_routers_in_state(&host, &routers, ChildWorkState::Running);
    let queued =
        || count_routers_in_state(&host, &routers, ChildWorkState::Queued);
    assert_eq!(busy(), RUNNING_SLOTS);
    assert_eq!(queued(), QUEUED_WORKS);
    assert_eq!(gate.arrived_count(), RUNNING_SLOTS);
    assert_eq!(host.active_claim_count(), RUNNING_SLOTS);
    assert_eq!(host.pending_acceptances().len(), QUEUED_WORKS);
    assert!(
        routers[..RUNNING_SLOTS]
            .iter()
            .all(|id| host.child_works(id)[0].state == ChildWorkState::Running)
    );
    assert!(
        routers[RUNNING_SLOTS..]
            .iter()
            .all(|id| host.child_works(id)[0].state == ChildWorkState::Queued)
    );

    // A 17th queued Work (21st total) must fail closed with QueueFull without spawning a worker.
    let overflow_project = root.join("office-overflow");
    std::fs::create_dir_all(&overflow_project)?;
    let overflow_router =
        host.create_router_project_session(AgentWorkspace {
            project_id: "p-overflow".into(),
            root: overflow_project,
        })?;
    host.submit_router_message(&overflow_router, 100, "process-overflow")?;
    wait_idle(&host, &overflow_router, "overflow dispatch settled");
    assert_eq!(host.child_works(&overflow_router).len(), 0);
    let overflow_call = host
        .session_invocation_records(&overflow_router)
        .into_iter()
        .rev()
        .find(|inv| inv.tool_name == "dispatch_work")
        .ok_or("overflow dispatch_work invocation")?;
    assert!(overflow_call.is_error);
    assert!(
        overflow_call
            .output
            .as_deref()
            .is_some_and(|out| out.contains("QueueFull")),
        "expected QueueFull rejection on 17th queued work, got {:?}",
        overflow_call.output,
    );
    assert_eq!(busy(), RUNNING_SLOTS);
    assert_eq!(queued(), QUEUED_WORKS);
    assert_eq!(gate.arrived_count(), RUNNING_SLOTS);

    // Phase 3: Main deferred query + direct interjection must both succeed before any release.
    let start = Instant::now();
    let receipt = host.accept_deferred_router(&routers[0], "progress?")?;
    let elapsed = start.elapsed();
    wait_until(
        limit,
        || {
            host.session_lines(&routers[0]).iter().any(|line| {
                matches!(line, ChatLine::Assistant { text, .. } if text.contains("progress-reply"))
            })
        },
        "Main input answered before releasing any worker",
    );
    wait_idle(&host, &routers[0], "deferred Main query settled");
    assert_eq!(
        host.receipt_state(&receipt.id),
        Some(ReceiptState::Completed),
    );
    let worker = host.child_works(&routers[0])[0].work_id.clone();
    let progress_query = latest_query_status_json(&host, &routers[0])?;
    assert_eq!(progress_query["root_session_id"], json!(routers[0]));
    let progress_works = progress_query["works"]
        .as_array()
        .ok_or("progress query works array")?;
    assert_eq!(progress_works.len(), 1);
    assert_eq!(progress_works[0]["work_id"], json!(worker));
    assert_eq!(progress_works[0]["state"], json!("running"));

    host.submit_router_message(&routers[1], 101, "interject?")?;
    wait_until(
        limit,
        || {
            host.session_lines(&routers[1]).iter().any(|line| {
                matches!(line, ChatLine::Assistant { text, .. } if text.contains("interject-reply"))
            })
        },
        "direct Main interjection answered before releasing any worker",
    );
    wait_idle(&host, &routers[1], "direct Main interjection settled");
    assert_eq!(busy(), RUNNING_SLOTS);
    assert_eq!(queued(), QUEUED_WORKS);
    assert_eq!(gate.arrived_count(), RUNNING_SLOTS);

    // Phase 4: Cross-root cancellation must be rejected for both running and queued Works.
    let cross_running = host.cancel_work(&routers[1], &worker);
    assert!(cross_running.is_err());
    assert_eq!(cross_running, Err("WORK_OWNERSHIP_DENIED"));
    let foreign_queued =
        host.child_works(&routers[RUNNING_SLOTS])[0].work_id.clone();
    assert_eq!(
        host.cancel_work(&routers[0], &foreign_queued),
        Err("WORK_OWNERSHIP_DENIED"),
    );
    assert_eq!(busy(), RUNNING_SLOTS);
    assert_eq!(queued(), QUEUED_WORKS);
    assert_eq!(gate.arrived_count(), RUNNING_SLOTS);
    assert_eq!(
        host.child_works(&routers[0])[0].state,
        ChildWorkState::Running,
    );
    assert_eq!(
        host.child_works(&routers[RUNNING_SLOTS])[0].state,
        ChildWorkState::Queued,
    );

    // Phase 5: Targeted stop of one running Work promotes strictly one waiting Work.
    let stop_result = host.cancel_work(&routers[0], &worker)?;
    assert_eq!(stop_result.work_id, worker);
    assert!(
        matches!(stop_result.outcome.as_str(), "cancelled" | "stopping"),
        "unexpected targeted stop outcome: {stop_result:?}",
    );
    assert!(
        routers[1..RUNNING_SLOTS]
            .iter()
            .all(|id| host.child_works(id)[0].state == ChildWorkState::Running)
    );
    gate.wait_for_arrivals(RUNNING_SLOTS + 1, limit);
    wait_until(
        limit,
        || {
            host.child_works(&routers[0])[0].state == ChildWorkState::Stopped
                && busy() == RUNNING_SLOTS
                && queued() == QUEUED_WORKS - 1
        },
        "stopped work settled and single queued work took freed slot",
    );

    // Confirm via Main query before release that the stop settled and no extra queued item started.
    host.submit_router_message(&routers[0], 102, "final-progress?")?;
    wait_idle(&host, &routers[0], "post-stop Main query settled");
    let stopped_query = latest_query_status_json(&host, &routers[0])?;
    assert_eq!(stopped_query["works"][0]["work_id"], json!(worker));
    assert_eq!(stopped_query["works"][0]["state"], json!("stopped"));
    assert_eq!(busy(), RUNNING_SLOTS);
    assert_eq!(queued(), QUEUED_WORKS - 1);
    assert_eq!(gate.arrived_count(), RUNNING_SLOTS + 1);
    assert_eq!(host.active_claim_count(), RUNNING_SLOTS);
    assert_eq!(host.pending_acceptances().len(), QUEUED_WORKS - 1);
    assert!(
        routers[1..RUNNING_SLOTS]
            .iter()
            .all(|id| host.child_works(id)[0].state == ChildWorkState::Running)
    );
    let promoted_indices: Vec<usize> = (RUNNING_SLOTS..TOTAL_WORKS)
        .filter(|&idx| {
            host.child_works(&routers[idx])[0].state == ChildWorkState::Running
        })
        .collect();
    assert_eq!(
        promoted_indices.len(),
        1,
        "targeted stop must promote exactly one waiting work, got {promoted_indices:?}",
    );
    let promoted_idx = promoted_indices[0];
    let mid_runs = snapshot_runs(&worker_runs);
    assert_eq!(mid_runs.len(), RUNNING_SLOTS + 1);
    assert!(
        mid_runs.contains(&format!("process-{promoted_idx}")),
        "promoted work process-{promoted_idx} missing from executions: {mid_runs:?}",
    );
    eprintln!("receipt={} accept_us={}", receipt.id, elapsed.as_micros());

    // Phase 6: Release all blocked workers and verify zero duplicates, zero mis-stops, and final progress.
    gate.release_all();
    wait_until(
        limit,
        || {
            routers[1..].iter().all(|id| {
                host.child_works(id)[0].state == ChildWorkState::Completed
            }) && host.active_claim_count() == 0
                && host.visible_acceptances().is_empty()
        },
        "unrelated workers completed",
    );
    assert_eq!(
        host.child_works(&routers[0])[0].state,
        ChildWorkState::Stopped,
    );
    assert_eq!(
        count_routers_in_state(&host, &routers, ChildWorkState::Completed),
        TOTAL_WORKS - 1,
    );
    assert_eq!(
        count_routers_in_state(&host, &routers, ChildWorkState::Stopped),
        1,
    );
    assert_eq!(busy(), 0);
    assert_eq!(queued(), 0);
    assert_eq!(host.pending_acceptances().len(), 0);
    assert_eq!(host.visible_acceptances().len(), 0);

    let final_runs = snapshot_runs(&worker_runs);
    assert_exact_single_executions(&final_runs, "process-", TOTAL_WORKS);

    for (idx, dispatch) in dispatches.iter().enumerate() {
        let saved = host
            .receipt_by_id(&dispatch.receipt_id)
            .ok_or("dispatched work receipt exists")?;
        assert_eq!(
            saved.attempts, 1,
            "work {idx} ({}) must be claimed exactly once",
            dispatch.work_id,
        );
        if idx == 0 {
            assert_eq!(
                host.receipt_state(&dispatch.receipt_id),
                Some(ReceiptState::Cancelled),
            );
            assert!(saved.cancelled);
            assert!(saved.completed_at_ms.is_none());
        } else {
            assert_eq!(
                host.receipt_state(&dispatch.receipt_id),
                Some(ReceiptState::Completed),
            );
            assert!(!saved.cancelled);
            assert!(saved.completed_at_ms.is_some());
        }
    }

    for (sub_offset, router_idx) in [0_usize, 1, promoted_idx, TOTAL_WORKS - 1]
        .into_iter()
        .enumerate()
    {
        let router_id = &routers[router_idx];
        host.submit_router_message(
            router_id,
            200_u128 + sub_offset as u128,
            "final-progress?",
        )?;
        wait_idle(&host, router_id, "final progress query settled");
        let query = latest_query_status_json(&host, router_id)?;
        let expected_state = if router_idx == 0 {
            "stopped"
        } else {
            "completed"
        };
        assert_eq!(query["root_session_id"], json!(router_id));
        assert_eq!(
            query["works"][0]["work_id"],
            json!(dispatches[router_idx].work_id),
        );
        assert_eq!(query["works"][0]["state"], json!(expected_state));
    }
    Ok(())
}

#[test]
fn router_tool_protocol_guards_cross_root_control_and_busy_main_interjection()
-> ControlTestResult {
    const RUNNING_SLOTS: usize = 4;
    const EXTRA_QUEUED: usize = 2;
    const TOTAL_WORKS: usize = RUNNING_SLOTS + EXTRA_QUEUED;

    let root = temp_dir("r10-proto");
    let work_gate = PromptGate::new();
    let main_gate = PromptGate::new();
    let worker_runs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let target_work_id: Arc<Mutex<String>> =
        Arc::new(Mutex::new(String::new()));

    let runs_c = Arc::clone(&worker_runs);
    let main_gate_c = Arc::clone(&main_gate);
    let target_c = Arc::clone(&target_work_id);
    let server = RouterMockServer::start(
        Arc::clone(&work_gate),
        Arc::new(move |req, g| {
            if !is_router_req(req) {
                let key = req.last_user.trim().to_owned();
                runs_c
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(key.clone());
                g.enter_and_wait(&key);
                return MockReply::Text(format!("proto finished: {key}"));
            }
            if req.last_user == "hold-main" {
                main_gate_c.enter_and_wait("hold-main");
                return MockReply::Text("main-held-done".into());
            }
            if req.last_user == "busy-interject?" {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "q-busy".into(),
                        "query_work_status".into(),
                        json!({}),
                    )]);
                }
                return MockReply::Text("busy-interject-reply".into());
            }
            if req.last_user == "foreign-query" {
                if req.last_tool_result.is_none() {
                    let wid = target_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    return MockReply::ToolCalls(vec![(
                        "q-foreign".into(),
                        "query_work_status".into(),
                        json!({ "work_id": wid }),
                    )]);
                }
                return MockReply::Text("foreign-query-done".into());
            }
            if req.last_user == "foreign-cancel" {
                if req.last_tool_result.is_none() {
                    let wid = target_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    return MockReply::ToolCalls(vec![(
                        "c-foreign".into(),
                        "control_work".into(),
                        json!({ "work_id": wid, "action": "cancel" }),
                    )]);
                }
                return MockReply::Text("foreign-cancel-done".into());
            }
            if req.last_user == "owner-cancel" {
                if req.last_tool_result.is_none() {
                    let wid = target_c
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    return MockReply::ToolCalls(vec![(
                        "c-owner".into(),
                        "control_work".into(),
                        json!({ "work_id": wid, "action": "cancel" }),
                    )]);
                }
                return MockReply::Text("owner-cancel-done".into());
            }
            if req.last_user.starts_with("proto-")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "dispatch".into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": req.last_user,
                        "mode": "read_only",
                        "request_id": req.last_user,
                    }),
                )]);
            }
            MockReply::Text("accepted".into())
        }),
    );

    let host = AgentHandle::with_config(root.to_path_buf(), server.config());
    let _release_work = ReleaseOnDrop(Arc::clone(&work_gate));
    let _release_main = ReleaseOnDrop(Arc::clone(&main_gate));
    host.set_autonomous_drain(true);

    // Two distinct Home roots share the same `home` scope so cross-root isolation must enforce ownership.
    let root_a = host.create_router_session()?;
    let root_b = host.create_router_session()?;
    let limit = Duration::from_secs(30);

    let mut dispatches = Vec::with_capacity(TOTAL_WORKS);
    for n in 0..RUNNING_SLOTS {
        host.submit_router_message(
            &root_a,
            (n + 1) as u128,
            &format!("proto-{n}"),
        )?;
        wait_idle(&host, &root_a, "proto running dispatch returned");
        dispatches.push(extract_dispatch_result(&host, &root_a)?);
    }
    work_gate.wait_for_arrivals(RUNNING_SLOTS, limit);
    let count_a = |state: ChildWorkState| {
        host.child_works(&root_a)
            .into_iter()
            .filter(|w| w.state == state)
            .count()
    };
    wait_until(
        limit,
        || count_a(ChildWorkState::Running) == RUNNING_SLOTS,
        "four Home work slots active",
    );

    for n in RUNNING_SLOTS..TOTAL_WORKS {
        host.submit_router_message(
            &root_a,
            (n + 1) as u128,
            &format!("proto-{n}"),
        )?;
        wait_idle(&host, &root_a, "proto queued dispatch returned");
        dispatches.push(extract_dispatch_result(&host, &root_a)?);
    }
    assert_eq!(count_a(ChildWorkState::Running), RUNNING_SLOTS);
    assert_eq!(count_a(ChildWorkState::Queued), EXTRA_QUEUED);
    assert_eq!(work_gate.arrived_count(), RUNNING_SLOTS);

    // Busy-Main FIFO follow-up interjection succeeds before releasing any occupied Work slot.
    host.submit_router_message(&root_a, 10, "hold-main")?;
    main_gate.wait_for_key("hold-main", limit);
    assert!(host.session_status(&root_a).is_busy());
    host.submit_router_message(&root_a, 11, "busy-interject?")?;
    let followups = host.pending_router_followups(&root_a);
    assert_eq!(followups.len(), 1);
    assert_eq!(followups[0].text, "busy-interject?");
    main_gate.release("hold-main");
    wait_until(
        limit,
        || {
            host.session_lines(&root_a).iter().any(|line| {
                matches!(line, ChatLine::Assistant { text, .. } if text.contains("busy-interject-reply"))
            }) && host.pending_router_followups(&root_a).is_empty()
        },
        "busy-Main interjection flushed before releasing workers",
    );
    wait_idle(&host, &root_a, "busy-Main interjection settled");
    let busy_query = latest_query_status_json(&host, &root_a)?;
    let busy_works = busy_query["works"]
        .as_array()
        .ok_or("busy query works array")?;
    assert_eq!(busy_works.len(), TOTAL_WORKS);
    assert_eq!(
        busy_works
            .iter()
            .filter(|w| w["state"] == json!("running"))
            .count(),
        RUNNING_SLOTS,
    );
    assert_eq!(
        busy_works
            .iter()
            .filter(|w| w["state"] == json!("queued"))
            .count(),
        EXTRA_QUEUED,
    );
    assert_eq!(work_gate.arrived_count(), RUNNING_SLOTS);

    // Foreign root in the same Home scope is rejected on both `query_work_status` and `control_work`.
    let target_wid = dispatches[0].work_id.clone();
    target_work_id
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone_from(&target_wid);

    host.submit_router_message(&root_b, 20, "foreign-query")?;
    wait_idle(&host, &root_b, "foreign query_work_status settled");
    let foreign_query = host
        .session_invocation_records(&root_b)
        .into_iter()
        .rev()
        .find(|inv| inv.tool_name == "query_work_status")
        .ok_or("foreign query_work_status invocation")?;
    assert!(foreign_query.is_error);
    assert!(
        foreign_query
            .output
            .as_deref()
            .is_some_and(|out| out.contains("WORK_OWNERSHIP_DENIED")),
        "expected WORK_OWNERSHIP_DENIED on foreign query, got {:?}",
        foreign_query.output,
    );

    host.submit_router_message(&root_b, 21, "foreign-cancel")?;
    wait_idle(&host, &root_b, "foreign control_work settled");
    let foreign_cancel = host
        .session_invocation_records(&root_b)
        .into_iter()
        .rev()
        .find(|inv| inv.tool_name == "control_work")
        .ok_or("foreign control_work invocation")?;
    assert!(foreign_cancel.is_error);
    assert!(
        foreign_cancel
            .output
            .as_deref()
            .is_some_and(|out| out.contains("WORK_OWNERSHIP_DENIED")),
        "expected WORK_OWNERSHIP_DENIED on foreign cancel, got {:?}",
        foreign_cancel.output,
    );
    assert_eq!(count_a(ChildWorkState::Running), RUNNING_SLOTS);
    assert_eq!(count_a(ChildWorkState::Queued), EXTRA_QUEUED);
    assert_eq!(work_gate.arrived_count(), RUNNING_SLOTS);

    // Owner root's `control_work` cancels only the targeted Work and promotes strictly one waiting Work.
    host.submit_router_message(&root_a, 22, "owner-cancel")?;
    wait_idle(&host, &root_a, "owner control_work settled");
    let owner_cancel = host
        .session_invocation_records(&root_a)
        .into_iter()
        .rev()
        .find(|inv| inv.tool_name == "control_work")
        .ok_or("owner control_work invocation")?;
    assert!(!owner_cancel.is_error);
    let cancel_json: Value = serde_json::from_str(
        owner_cancel.output.as_deref().unwrap_or_default(),
    )?;
    assert_eq!(cancel_json["work_id"], json!(target_wid));
    assert!(matches!(
        cancel_json["outcome"].as_str(),
        Some("cancelled" | "stopping")
    ));

    work_gate.wait_for_arrivals(RUNNING_SLOTS + 1, limit);
    wait_until(
        limit,
        || {
            count_a(ChildWorkState::Running) == RUNNING_SLOTS
                && count_a(ChildWorkState::Queued) == EXTRA_QUEUED - 1
                && count_a(ChildWorkState::Stopped) == 1
        },
        "owner control_work promoted exactly one waiting work",
    );
    let works_mid = host.child_works(&root_a);
    assert_eq!(
        works_mid
            .iter()
            .find(|w| w.work_id == target_wid)
            .map(|w| w.state),
        Some(ChildWorkState::Stopped),
    );
    for dispatch in &dispatches[1..RUNNING_SLOTS] {
        assert_eq!(
            works_mid
                .iter()
                .find(|w| w.work_id == dispatch.work_id)
                .map(|w| w.state),
            Some(ChildWorkState::Running),
            "unrelated running work {} must not be stopped",
            dispatch.work_id,
        );
    }
    assert_eq!(work_gate.arrived_count(), RUNNING_SLOTS + 1);

    // Release all and verify exact single execution and terminal progress.
    work_gate.release_all();
    wait_until(
        limit,
        || {
            count_a(ChildWorkState::Completed) == TOTAL_WORKS - 1
                && count_a(ChildWorkState::Stopped) == 1
                && host.active_claim_count() == 0
                && host.visible_acceptances().is_empty()
        },
        "all remaining Home protocol works completed",
    );
    let works_final = host.child_works(&root_a);
    assert_eq!(
        works_final
            .iter()
            .find(|w| w.work_id == target_wid)
            .map(|w| w.state),
        Some(ChildWorkState::Stopped),
    );
    for dispatch in &dispatches[1..] {
        assert_eq!(
            works_final
                .iter()
                .find(|w| w.work_id == dispatch.work_id)
                .map(|w| w.state),
            Some(ChildWorkState::Completed),
        );
    }
    assert_exact_single_executions(
        &snapshot_runs(&worker_runs),
        "proto-",
        TOTAL_WORKS,
    );
    Ok(())
}

const STOP_LOCK_ROOT_ENV: &str = "FLOWY_R10_CONTROL_STOP_ROOT";
const STOP_LOCK_PREFIX: &str = "r10-ctrl-stop-";
const STOP_LOCK_TEST: &str = "stop_all_with_blocked_sqlite_freezes_memory_refuses_success_and_blocks_restart_replay";

struct IsolatedChild(Child);
impl Drop for IsolatedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct ExternalActionProbe {
    root: PathBuf,
    phase: &'static str,
    gate: Option<Arc<PromptGate>>,
    executions: Arc<AtomicUsize>,
}

impl ToolProvider for ExternalActionProbe {
    fn id(&self) -> &'static str {
        "r10-control-probe"
    }

    fn register_tools(
        &self,
        ctx: &ToolProviderContext<'_>,
        registry: &ToolRegistry,
    ) {
        if ctx.access_mode != WorkAccessMode::ReadWrite {
            return;
        }
        let (root, phase, gate, executions) = (
            self.root.clone(),
            self.phase,
            self.gate.clone(),
            Arc::clone(&self.executions),
        );
        registry.register(Arc::new(ToolDefinition::new(
            "emit_external_action",
            "Emit one offline test action marker.",
            json!({
                "type": "object",
                "properties": { "tag": { "type": "string" } },
                "required": ["tag"]
            }),
            move |args: ToolCallArgs, _ctx: ToolRunContext| {
                let (root, gate, executions) =
                    (root.clone(), gate.clone(), Arc::clone(&executions));
                Box::pin(async move {
                    let seq = executions.fetch_add(1, Ordering::SeqCst) + 1;
                    let tag = args.arguments["tag"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_owned();
                    let marker =
                        root.join(format!("emission-{phase}-{seq}.txt"));
                    let _ = atomic_write_durable(&marker, tag.as_bytes());
                    if let Some(hold) = gate {
                        let _ = tokio::task::spawn_blocking(move || {
                            hold.enter_and_wait("emit-inflight");
                        })
                        .await;
                    }
                    ToolExecutionResult::success_text(
                        format!("emitted:{tag}"),
                        json!({ "emitted": tag }),
                    )
                })
            },
        )));
    }
}

fn stop_all_locked_child(root: &Path) -> ControlTestResult {
    assert!(
        root.file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|name| name.starts_with(STOP_LOCK_PREFIX)),
        "refusing non-isolated child root: {}",
        root.display(),
    );
    assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    assert!(!fs::exists(root.join("runtime.sqlite"))?);

    let tool_gate = PromptGate::new();
    let executions = Arc::new(AtomicUsize::new(0));
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|req, _| {
            if !is_router_req(req) {
                if req.last_user.contains("emit-once")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-emit-1".into(),
                        "emit_external_action".into(),
                        json!({ "tag": "once" }),
                    )]);
                }
                return MockReply::Text("worker-done".into());
            }
            if req.last_tool_result.is_none()
                && let Some((id, brief)) = match req.last_user.as_str() {
                    "dispatch-emit" => Some(("req-emit-once", "emit-once")),
                    "dispatch-queued" => {
                        Some(("req-queued-probe", "queued-probe"))
                    }
                    _ => None,
                }
            {
                return MockReply::ToolCalls(vec![(
                    id.into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": brief,
                        "mode": "read_write",
                        "request_id": id,
                    }),
                )]);
            }
            MockReply::Text("accepted".into())
        }),
    );
    let host = AgentHandle::with_config(root.to_path_buf(), server.config());
    let _release_tool = ReleaseOnDrop(Arc::clone(&tool_gate));
    host.register_tool_provider(Arc::new(ExternalActionProbe {
        root: root.to_path_buf(),
        phase: "child",
        gate: Some(Arc::clone(&tool_gate)),
        executions: Arc::clone(&executions),
    }));
    host.set_autonomous_drain(false);

    let router = host.create_router_session()?;
    host.submit_router_message(&router, 1, "dispatch-emit")?;
    wait_idle(&host, &router, "dispatch-emit settled");
    let running = extract_dispatch_result(&host, &router)?;

    let claimed = host.run_accepted_once()?.ok_or("claim running work")?;
    assert_eq!(claimed.receipt_id, running.receipt_id);
    tool_gate.wait_for_key("emit-inflight", Duration::from_secs(30));
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert!(fs::exists(root.join("emission-child-1.txt"))?);
    let in_flight = host.receipt_by_id(&running.receipt_id).ok_or("receipt")?;
    assert_eq!(in_flight.pending_effects.len(), 1);
    assert_eq!(
        in_flight.pending_effects[0].tool_name,
        "emit_external_action"
    );
    assert!(!in_flight.pending_effects[0].isolated_staging);
    assert_eq!(in_flight.pending_effects[0].outcome, EffectOutcome::Unknown);

    host.submit_router_message(&router, 2, "dispatch-queued")?;
    wait_idle(&host, &router, "dispatch-queued settled");
    let queued = extract_dispatch_result(&host, &router)?;
    assert_eq!(host.active_claim_count(), 1);
    assert_eq!(
        host.child_works(&router)
            .iter()
            .find(|w| w.work_id == queued.work_id)
            .map(|w| w.state),
        Some(ChildWorkState::Queued),
    );
    atomic_write_durable(
        &root.join("handoff.json"),
        json!({
            "router_id": router,
            "running_work_id": running.work_id,
            "running_receipt_id": running.receipt_id,
        })
        .to_string()
        .as_bytes(),
    )?;

    // Hold a real external SQLite WAL write lock to block stop persistence.
    let _ = host.drain_updates();
    let db_path = windows_extended_path(&root.join("runtime.sqlite"));
    #[expect(
        clippy::disallowed_methods,
        reason = "fault injection on the normalized, isolated database path"
    )]
    let mut external_conn = Connection::open(db_path)?;
    external_conn.busy_timeout(Duration::from_secs(5))?;
    let external_tx = external_conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;

    assert_eq!(
        host.stop_all_in_conversation(&router),
        Err("notice.session_storage_failed"),
    );
    assert!(
        host.drain_updates()
            .iter()
            .any(|u| matches!(u, AgentUpdate::StorageError))
    );
    let stop_epoch: i64 = external_tx.query_row(
        "SELECT COALESCE((SELECT stop_epoch FROM session_control_state \
         WHERE root_session_id = ?1 AND scope_key = 'home'), 0)",
        [router.as_str()],
        |row| row.get(0),
    )?;
    assert_eq!(stop_epoch, 0);
    assert!(
        !host
            .receipt_by_id(&running.receipt_id)
            .ok_or("r1")?
            .cancelled
    );
    assert!(
        !host
            .receipt_by_id(&queued.receipt_id)
            .ok_or("r2")?
            .cancelled
    );

    // Memory stays frozen without thawing: claiming queued work rejects in
    // memory (`target_changed_reselect`) before hitting the SQLite write lock.
    assert_eq!(
        host.run_accepted_once().err(),
        Some("notice.target_changed_reselect"),
    );
    assert_eq!(host.active_claim_count(), 1);
    assert_eq!(executions.load(Ordering::SeqCst), 1);

    atomic_write_durable(&root.join("paused"), b"ready")?;
    std::thread::sleep(Duration::from_secs(45));
    drop(external_tx);
    Err("parent did not terminate child".into())
}

#[test]
fn stop_all_with_blocked_sqlite_freezes_memory_refuses_success_and_blocks_restart_replay()
-> ControlTestResult {
    if let Some(root) = std::env::var_os(STOP_LOCK_ROOT_ENV) {
        return stop_all_locked_child(Path::new(&root));
    }

    let root = tempfile::Builder::new()
        .prefix(STOP_LOCK_PREFIX)
        .tempdir()?;
    let mut cmd = Command::new(std::env::current_exe()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = IsolatedChild(
        cmd.args(["--exact", STOP_LOCK_TEST, "--nocapture"])
            .env(STOP_LOCK_ROOT_ENV, root.path())
            .spawn()?,
    );
    let start = Instant::now();
    let barrier_timeout = effective_wait_timeout(Duration::from_secs(60));
    while !fs::exists(root.path().join("paused"))? {
        if let Some(status) = child.0.try_wait()? {
            return Err(format!("child exited early: {status}").into());
        }
        assert!(
            start.elapsed() < barrier_timeout,
            "timed out waiting for child pause barrier after {barrier_timeout:?}",
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    child.0.kill()?;
    assert!(!child.0.wait()?.success());

    let handoff: Value =
        serde_json::from_slice(&fs::read(root.path().join("handoff.json"))?)?;
    let router_id = handoff["router_id"].as_str().ok_or("router")?.to_owned();
    let running_work_id = handoff["running_work_id"]
        .as_str()
        .ok_or("work")?
        .to_owned();
    let running_receipt_id = handoff["running_receipt_id"]
        .as_str()
        .ok_or("receipt")?
        .to_owned();
    assert!(fs::exists(root.path().join("emission-child-1.txt"))?);

    let reopened_runs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let runs_c = Arc::clone(&reopened_runs);
    let reopened_server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if !is_router_req(req) {
                runs_c
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(req.last_user.trim().to_owned());
                if req.last_user.contains("emit-once")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-emit-reopen".into(),
                        "emit_external_action".into(),
                        json!({ "tag": "reopen" }),
                    )]);
                }
                return MockReply::Text("reopened-worker-done".into());
            }
            if req.last_user == "status-after-reopen"
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "q-reopen".into(),
                    "query_work_status".into(),
                    json!({}),
                )]);
            }
            MockReply::Text("reopen-checked".into())
        }),
    );
    let reopened_executions = Arc::new(AtomicUsize::new(0));
    let reopened = AgentHandle::with_config(
        root.path().to_path_buf(),
        reopened_server.config(),
    );
    reopened.register_tool_provider(Arc::new(ExternalActionProbe {
        root: root.path().to_path_buf(),
        phase: "reopened",
        gate: None,
        executions: Arc::clone(&reopened_executions),
    }));
    reopened.set_autonomous_drain(true);

    reopened.submit_router_message(&router_id, 99, "status-after-reopen")?;
    wait_idle(&reopened, &router_id, "post-reopen router query settled");
    if let Ok(Some(run)) = reopened.run_accepted_once() {
        assert_ne!(run.receipt_id, running_receipt_id);
    }
    wait_until(
        Duration::from_secs(10),
        || reopened.active_claim_count() == 0,
        "no active claims after reopen",
    );
    std::thread::sleep(Duration::from_millis(250));

    assert_eq!(reopened_executions.load(Ordering::SeqCst), 0);
    assert!(!fs::exists(root.path().join("emission-reopened-1.txt"))?);
    assert!(
        snapshot_runs(&reopened_runs)
            .iter()
            .all(|prompt| !prompt.contains("emit-once"))
    );
    let saved = reopened
        .receipt_by_id(&running_receipt_id)
        .ok_or("running receipt persisted after reopen")?;
    assert!(saved.dead && saved.needs_verification && !saved.cancelled);
    assert!(saved.completed_at_ms.is_none());
    assert_eq!(saved.attempts, 1);
    assert_eq!(saved.pending_effects.len(), 1);
    assert_eq!(saved.pending_effects[0].tool_name, "emit_external_action");
    assert_eq!(saved.pending_effects[0].outcome, EffectOutcome::Unknown);
    assert_eq!(
        reopened.receipt_state(&running_receipt_id),
        Some(ReceiptState::Dead),
    );
    assert_eq!(
        reopened
            .child_works(&router_id)
            .iter()
            .find(|w| w.work_id == running_work_id)
            .map(|w| w.state),
        Some(ChildWorkState::NeedsVerification),
    );
    let status = latest_query_status_json(&reopened, &router_id)?;
    let works = status["works"].as_array().ok_or("missing works array")?;
    assert!(
        works.iter().any(|w| {
            w["work_id"].as_str() == Some(running_work_id.as_str())
                && w["state"].as_str() == Some("needs_verification")
        }),
        "expected {running_work_id} in needs_verification after reopen, got {status}",
    );
    Ok(())
}
