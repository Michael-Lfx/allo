//! Black-box public-API integration tests extracted from `handle/router_tests.rs`.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent::{
    AgentHandle, AgentWorkspace, CardAction, CardActionOutcome, CardSelection,
    ChatLine, ChildWorkState, LlmConfig, MessageSource, SessionOrigin,
    SessionRole, TurnStatus, WorkAccessMode,
};
use serde_json::{Value, json};

// =========================================================================
// Test 1: Vertical main line (Router dispatches write Worker holding Project
// lock, takes 2nd message immediately, persists 3rd during streaming, and
// reconciles across restart without re-running Worker 1).
// =========================================================================
#[test]
fn router_dispatches_write_worker_takes_second_message_durably_and_reconciles_across_restart()
 {
    let root = temp_dir("vertical-main");
    let project = root.join("project-alpha");
    std::fs::create_dir_all(&project).unwrap();
    let gate = PromptGate::new();
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let worker_execs_c = Arc::clone(&worker_execs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("heavy-write") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-disp-1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-heavy-write",
                                "mode": "read_write",
                                "request_id": "req-heavy-1"
                            }),
                        )]);
                    }
                    return MockReply::Text("已派后台写任务".into());
                }
                if req.last_user.contains("second user question") {
                    return MockReply::Text("second-answered-fast".into());
                }
                if req.last_user.contains("third-hold") {
                    g.enter_and_wait("router-turn3");
                    return MockReply::Text("third-done".into());
                }
                if req.last_user.contains("fourth-durable") {
                    g.record_arrival("fourth-ran");
                    return MockReply::Text("fourth-reconciled".into());
                }
                return MockReply::Text("ack".into());
            }
            if req.last_user.contains("worker-heavy-write") {
                worker_execs_c.fetch_add(1, Ordering::SeqCst);
                g.enter_and_wait("worker-heavy-write");
                return MockReply::Text("worker-heavy-done".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-alpha".into(),
            root: project,
        })
        .expect("create router project session");
    assert_eq!(handle.session_role(&router_id), SessionRole::Router);
    handle.set_autonomous_drain(true);

    // Turn 1: Router dispatches heavy write Worker onto `project-alpha`.
    handle
        .submit_router_message(&router_id, 1001, "heavy-write task 1")
        .unwrap();
    gate.wait_for_key("worker-heavy-write", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "router turn 1 idle");
    // Worker is hidden from `list_sessions()` while visible in `child_works`.
    assert_eq!(handle.list_sessions().len(), 1);
    assert_eq!(handle.child_works(&router_id).len(), 1);
    assert_eq!(
        handle.child_works(&router_id)[0].state,
        ChildWorkState::Running
    );

    // While Worker STILL holds the Project Write lock, Turn 2 succeeds immediately!
    let second = handle.submit_router_message(
        &router_id,
        1002,
        "second user question while busy",
    );
    assert_eq!(second.as_deref(), Ok(router_id.as_str()));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.session_lines(&router_id).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("second-answered-fast"))
            })
        },
        "second router turn answered while worker holds project lock",
    );

    // Release Worker so Turn 1 Worker completes once.
    gate.release("worker-heavy-write");
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&router_id)
                .first()
                .is_some_and(|w| w.state == ChildWorkState::Completed)
        },
        "heavy worker completed",
    );
    wait_idle(&handle, &router_id, "router idle after announcement");

    // Start Turn 3 (held while streaming) and enqueue durable Turn 4, then simulate crash!
    handle
        .submit_router_message(&router_id, 1003, "third-hold")
        .unwrap();
    gate.wait_for_key("router-turn3", Duration::from_secs(5));
    assert_eq!(
        handle
            .submit_router_message(&router_id, 1004, "fourth-durable")
            .as_deref(),
        Ok(router_id.as_str())
    );
    assert_eq!(handle.pending_router_followups(&router_id).len(), 1);

    // Crash / restart host.
    gate.release("router-turn3");
    drop(handle);

    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    gate.wait_for_key("fourth-ran", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            reopened.pending_router_followups(&router_id).is_empty()
                && reopened.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("fourth-reconciled"))
                })
        },
        "fourth durable message reconciled after restart",
    );
    assert_eq!(
        worker_execs.load(Ordering::SeqCst),
        1,
        "completed worker must never re-run across restart"
    );

    assert!(
        server.recorded().iter().any(|r| {
            is_router_req(r)
                && !r.system_prompt.contains("[ChildWorksReadOnlySnapshot]")
                && r.dynamic_context_tail
                    .as_deref()
                    .is_some_and(|t| t.contains("[ChildWorksReadOnlySnapshot]"))
        }),
        "Router turns must inject bounded [ChildWorksReadOnlySnapshot] in dynamic_context_tail while keeping L0 system_prompt stable"
    );
}

// =========================================================================
// Test 3: P1-1 Two ReadOnly Workers run concurrently on same project while
// ReadWrite Worker waits, AND ReadOnly tool whitelist ==
// ["glob","grep","read_file","web_fetch","web_search"]
// on BOTH Project and Home paths.
// =========================================================================
// Test 3: Stage B homogeneous ReadWrite Work pool:
// - Same-project Workers serialize safely on the directory write lock (legacy
//   `mode: "read_only"` normalizes to homogeneous `ReadWrite`);
// - Distinct project workspaces run concurrently with unified toolset.
// =========================================================================
#[test]
fn homogeneous_workers_serialize_on_same_project_and_run_concurrently_across_projects()
 {
    let root = temp_dir("homogeneous-concurrency");
    let project_a = root.join("shared-proj-a");
    let project_b = root.join("shared-proj-b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let gate = PromptGate::new();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let in_c = Arc::clone(&in_flight);
    let max_c = Arc::clone(&max_in_flight);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("dispatch-proj-a")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-a1".into(),
                            "dispatch_work".into(),
                            json!({"brief": "proj-a-task-1", "mode": "read_only", "request_id": "a-1"}),
                        ),
                        (
                            "c-a2".into(),
                            "dispatch_work".into(),
                            json!({"brief": "proj-a-task-2", "mode": "read_write", "request_id": "a-2"}),
                        ),
                    ]);
                }
                if req.last_user.contains("dispatch-proj-b")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-b1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "proj-b-task-1", "mode": "read_only", "request_id": "b-1"}),
                    )]);
                }
                if req.last_user.contains("dispatch-home-ro")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-hro".into(),
                        "dispatch_work".into(),
                        json!({"brief": "home-task", "mode": "read_only", "request_id": "hro-1"}),
                    )]);
                }
                return MockReply::Text("dispatched".into());
            }
            if req.last_user.contains("proj-a-task-1")
                || req.last_user.contains("proj-b-task-1")
            {
                let cur = in_c.fetch_add(1, Ordering::SeqCst) + 1;
                max_c.fetch_max(cur, Ordering::SeqCst);
                g.enter_and_wait(&req.last_user);
                in_c.fetch_sub(1, Ordering::SeqCst);
                return MockReply::Text("proj-done".into());
            }
            if req.last_user.contains("proj-a-task-2") {
                g.record_arrival("proj-a-task-2-started");
                return MockReply::Text("a2-done".into());
            }
            if req.last_user.contains("home-task") {
                g.record_arrival("home-task-ran");
                return MockReply::Text("home-done".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let proj_a_router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-shared-a".into(),
            root: project_a,
        })
        .unwrap();
    let proj_b_router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-shared-b".into(),
            root: project_b,
        })
        .unwrap();

    handle
        .submit_router_message(&proj_a_router, 3001, "dispatch-proj-a")
        .unwrap();
    handle
        .submit_router_message(&proj_b_router, 3002, "dispatch-proj-b")
        .unwrap();

    // Distinct project workspaces execute concurrently on homogeneous ReadWrite slots!
    gate.wait_for_key("proj-a-task-1", Duration::from_secs(5));
    gate.wait_for_key("proj-b-task-1", Duration::from_secs(5));
    assert!(
        max_in_flight.load(Ordering::SeqCst) >= 2,
        "two homogeneous workers on distinct projects must run concurrently"
    );

    // Same-project second worker waits safely while first holds directory write lock.
    thread::sleep(Duration::from_millis(120));
    let works_a = handle.child_works(&proj_a_router);
    assert_eq!(works_a.len(), 2);
    assert!(
        works_a
            .iter()
            .all(|w| w.access_mode == WorkAccessMode::ReadWrite),
        "all Router-dispatched workers must normalize to homogeneous ReadWrite"
    );
    assert!(
        works_a.iter().any(|w| w.state == ChildWorkState::Queued),
        "second worker on same project must wait while first holds the write lock: {works_a:?}"
    );

    // Release project A task 1 -> project A task 2 immediately wakes!
    gate.release("proj-a-task-1");
    gate.release("proj-b-task-1");
    gate.wait_for_key("proj-a-task-2-started", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&proj_a_router)
                .iter()
                .all(|w| w.state == ChildWorkState::Completed)
                && handle
                    .child_works(&proj_b_router)
                    .iter()
                    .all(|w| w.state == ChildWorkState::Completed)
        },
        "all 3 project workers completed",
    );

    // Home-origin Worker also normalizes to homogeneous ReadWrite.
    let home_router = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&home_router, 3003, "dispatch-home-ro")
        .unwrap();
    gate.wait_for_key("home-task-ran", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&home_router)
                .first()
                .is_some_and(|w| w.state == ChildWorkState::Completed)
        },
        "home worker completed",
    );
    assert_eq!(
        handle.child_works(&home_router)[0].access_mode,
        WorkAccessMode::ReadWrite
    );

    // Assert unified homogeneous toolset across all dispatched Workers!
    let recorded = server.recorded();
    for key in ["proj-a-task-1", "proj-b-task-1", "home-task"] {
        let req = recorded
            .iter()
            .find(|r| r.last_user == key)
            .unwrap_or_else(|| panic!("missing recorded request for {key}"));
        for required in [
            "edit_file",
            "glob",
            "grep",
            "read_file",
            "web_fetch",
            "web_search",
            "write_file",
        ] {
            assert!(
                req.tool_names.iter().any(|name| name == required),
                "homogeneous ReadWrite worker `{key}` missing `{required}`: {:?}",
                req.tool_names
            );
        }
    }
}

// =========================================================================
// Test 3b: both Worker modes expose web_search and web_fetch. A leftover
// `web_access` argument is ignored and does not reject read_write.
// =========================================================================
#[test]
fn workers_expose_web_search_and_web_fetch_in_both_modes() {
    let root = temp_dir("ro-web-access");
    let project = root.join("web-proj");
    std::fs::create_dir_all(&project).unwrap();
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.contains("dispatch-web")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-web".into(),
                            "dispatch_work".into(),
                            json!({"brief": "web-task", "mode": "read_only", "request_id": "web-1"}),
                        ),
                        (
                            "c-write".into(),
                            "dispatch_work".into(),
                            json!({"brief": "write-task", "mode": "read_write", "web_access": true, "request_id": "write-1"}),
                        ),
                    ]);
                }
                return MockReply::Text("dispatched".into());
            }
            MockReply::Text("done".into())
        }),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-web".into(),
            root: project,
        })
        .unwrap();
    handle
        .submit_router_message(&router, 3101, "dispatch-web")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            let works = handle.child_works(&router);
            works.len() == 2
                && works.iter().all(|w| w.state == ChildWorkState::Completed)
        },
        "read_only and read_write workers completed",
    );
    let works = handle.child_works(&router);
    assert_eq!(works.len(), 2);
    assert!(
        works
            .iter()
            .all(|w| w.access_mode == WorkAccessMode::ReadWrite),
        "Stage B normalizes both legacy `read_only` and `read_write` to homogeneous ReadWrite"
    );
    let recorded = server.recorded();
    let tools_of = |key: &str| {
        let req = recorded
            .iter()
            .find(|r| r.last_user == key)
            .unwrap_or_else(|| panic!("missing recorded request for {key}"));
        let mut names = req.tool_names.clone();
        names.sort();
        names
    };
    let legacy_ro = tools_of("web-task");
    let readwrite = tools_of("write-task");
    assert_eq!(
        legacy_ro, readwrite,
        "homogeneous background Workers must share the exact same unified toolset"
    );
    for required in [
        "edit_file",
        "glob",
        "grep",
        "read_file",
        "web_fetch",
        "web_search",
        "write_file",
    ] {
        assert!(
            readwrite.iter().any(|name| name == required),
            "homogeneous worker missing {required}: {readwrite:?}"
        );
    }
}

// =========================================================================
// Test 4: P1-2 AWS Idempotent dispatch_work retry & payload conflict rejection.
// =========================================================================
#[test]
fn dispatch_work_idempotent_retry_returns_same_work_and_rejects_conflicting_payload()
 {
    let root = temp_dir("idem-dispatch");
    let gate = PromptGate::new();
    let tool_results = Arc::new(Mutex::new(Vec::<String>::new()));
    let tr_c = Arc::clone(&tool_results);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if let Some(tr) = &req.last_tool_result {
                tr_c.lock().unwrap().push(tr.clone());
            }
            if is_router_req(req) {
                if req.last_user == "call-1" && req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "make deck", "request_id": "req-idem-1"}),
                    )]);
                }
                if req.last_user == "call-2-dup"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-2".into(),
                        "dispatch_work".into(),
                        json!({"brief": "make deck", "request_id": "req-idem-1"}),
                    )]);
                }
                if req.last_user == "call-3-conflict"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-3".into(),
                        "dispatch_work".into(),
                        json!({"brief": "DIFFERENT brief", "request_id": "req-idem-1"}),
                    )]);
                }
                return MockReply::Text("done".into());
            }
            MockReply::Text("worker".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    for (sub, prompt) in [
        (4001_u128, "call-1"),
        (4002, "call-2-dup"),
        (4003, "call-3-conflict"),
    ] {
        handle
            .submit_router_message(&router_id, sub, prompt)
            .unwrap();
        wait_until(
            Duration::from_secs(5),
            || !handle.session_status(&router_id).is_busy(),
            prompt,
        );
    }

    assert_eq!(
        handle.child_works(&router_id).len(),
        1,
        "idempotent retry and conflict must leave strictly 1 child worker"
    );
    assert_eq!(
        handle.pending_acceptances().len(),
        1,
        "only 1 receipt must exist in AcceptanceQueue"
    );
    let results = tool_results.lock().unwrap().clone();
    let r1: Value = serde_json::from_str(&results[0]).unwrap();
    let r2: Value = serde_json::from_str(&results[1]).unwrap();
    assert_eq!(r1["work_id"], r2["work_id"]);
    assert_eq!(r1["receipt_id"], r2["receipt_id"]);
    assert_eq!(r1["deduplicated"], json!(false));
    assert_eq!(r2["deduplicated"], json!(true));
    assert!(
        results[2].contains("IDEMPOTENCY_CONFLICT"),
        "conflicting payload must fail with IDEMPOTENCY_CONFLICT; got {}",
        results[2]
    );
}

// =========================================================================
// Test 6: P1-2 / P1-3 Crash after durable follow-ups accepted -> resumes FIFO
// strictly once, handles duplicate submission_id vs distinct same text, and
// enforces max queue capacity.
// =========================================================================
#[test]
fn fault_injection_crash_after_second_user_message_accepted_resumes_fifo_exactly_once()
 {
    let root = temp_dir("fault-fifo-resume");
    let gate = PromptGate::new();
    let observed_order = Arc::new(Mutex::new(Vec::<String>::new()));
    let order_c = Arc::clone(&observed_order);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if req.last_user == "turn-1-hold" {
                g.enter_and_wait("turn-1-hold");
                return MockReply::Text("t1-done".into());
            }
            order_c.lock().unwrap().push(req.last_user.clone());
            g.record_arrival(&format!("ran:{}", req.last_user));
            MockReply::Text(format!("ok:{}", req.last_user))
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 6001, "turn-1-hold")
        .unwrap();
    gate.wait_for_key("turn-1-hold", Duration::from_secs(5));

    // Queue FIFO follow-ups while Router is busy:
    assert_eq!(
        handle
            .submit_router_message(&router_id, 6002, "followup-1")
            .as_deref(),
        Ok(router_id.as_str())
    );
    // Exact same submission_id retry is idempotent (no duplicate).
    assert_eq!(
        handle
            .submit_router_message(&router_id, 6002, "followup-1")
            .as_deref(),
        Ok(router_id.as_str())
    );
    // Same text with DIFFERENT submission_id is treated as two distinct user commands!
    assert_eq!(
        handle
            .submit_router_message(&router_id, 6003, "repeat-text")
            .as_deref(),
        Ok(router_id.as_str())
    );
    assert_eq!(
        handle
            .submit_router_message(&router_id, 6004, "repeat-text")
            .as_deref(),
        Ok(router_id.as_str())
    );
    assert_eq!(
        handle
            .submit_router_message(&router_id, 6005, "followup-final")
            .as_deref(),
        Ok(router_id.as_str())
    );
    assert_eq!(handle.pending_router_followups(&router_id).len(), 4);
    assert!(
        handle.pending_acceptances().is_empty(),
        "Router follow-ups must NEVER enter background AcceptanceQueue"
    );

    // Simulate abrupt host crash while Turn 1 is held & 4 follow-ups are on disk.
    drop(handle);

    // Reopen fresh handle -> durable FIFO follow-ups resume automatically in exact order!
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    gate.wait_for_key("ran:followup-final", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            reopened.pending_router_followups(&router_id).is_empty()
                && !reopened.session_status(&router_id).is_busy()
        },
        "all 4 durable FIFO follow-ups completed",
    );
    assert_eq!(
        *observed_order.lock().unwrap(),
        vec![
            "followup-1".to_owned(),
            "repeat-text".to_owned(),
            "repeat-text".to_owned(),
            "followup-final".to_owned(),
        ],
        "follow-ups must resume in exact FIFO order and execute strictly once"
    );
}

// =========================================================================
// Test 9: P1-3 FIFO follow-ups beat WorkEventBatch AND announcement uses
// `MessageSource::SystemEvent { event_kind: "work_event_batch" }` with zero
// user bubble pollution across restarts.
// =========================================================================
#[test]
fn router_fifo_followups_persist_in_order_beat_work_events_and_announcement_uses_system_event_source()
 {
    let root = temp_dir("priority-source");
    let gate = PromptGate::new();
    let router_turns = Arc::new(Mutex::new(Vec::<String>::new()));
    let rt_c = Arc::clone(&router_turns);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "turn1-dispatch" {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![
                            (
                                "c-1".into(),
                                "dispatch_work".into(),
                                json!({"brief": "fast-worker", "request_id": "req-fast"}),
                            ),
                            (
                                "c-2".into(),
                                "dispatch_work".into(),
                                json!({"brief": "fast-worker-2", "request_id": "req-fast-2"}),
                            ),
                        ]);
                    }
                    g.enter_and_wait("hold-router-turn1");
                    return MockReply::Text("turn1-replied".into());
                }
                rt_c.lock().unwrap().push(req.last_user.clone());
                if req.last_user.starts_with("[WorkEventBatch]") {
                    g.record_arrival("announcement-ran");
                    return MockReply::Text(
                        "worker-finished-announcement".into(),
                    );
                }
                g.record_arrival(&format!("user-ran:{}", req.last_user));
                return MockReply::Text(format!("reply:{}", req.last_user));
            }
            if req.last_user == "fast-worker" {
                g.record_arrival("fast-worker-done");
                return MockReply::Text("worker-complete".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 9001, "turn1-dispatch")
        .unwrap();
    gate.wait_for_key("hold-router-turn1", Duration::from_secs(5));
    // Worker finishes WHILE Router Turn 1 is still streaming, pushing WorkEvent into inbox!
    gate.wait_for_key("fast-worker-done", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            let works = handle.child_works(&router_id);
            works.len() == 2
                && works.iter().all(|w| w.state == ChildWorkState::Completed)
        },
        "both workers settled while router turn 1 held",
    );

    // Enqueue user follow-up while Router Turn 1 is STILL held.
    handle
        .submit_router_message(&router_id, 9002, "urgent-user-followup")
        .unwrap();

    // Release Router Turn 1 -> user follow-up MUST preempt WorkEventBatch!
    gate.release("hold-router-turn1");
    gate.wait_for_key("user-ran:urgent-user-followup", Duration::from_secs(5));
    gate.wait_for_key("announcement-ran", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "announcement completed");

    let turns = router_turns.lock().unwrap().clone();
    assert_eq!(
        turns.len(),
        2,
        "expected user follow-up then announcement: {turns:?}"
    );
    assert_eq!(turns[0], "urgent-user-followup");
    assert!(turns[1].starts_with("[WorkEventBatch]"));

    // Assert zero `[WorkEventBatch]` user bubble in UI lines!
    let lines = handle.session_lines(&router_id);
    assert!(
        !lines.iter().any(|l| matches!(l, ChatLine::User { text, .. } if text.contains("[WorkEventBatch]"))),
        "WorkEventBatch must never project as ChatLine::User: {lines:?}"
    );
    assert!(lines.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("worker-finished-announcement"))
    }));

    // Assert persisted `history.json` uses `MessageSource::SystemEvent { event_kind: "work_event_batch" }`!
    let disk = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let rec = disk.get(&router_id).unwrap();
    let sys_msg = rec
        .messages
        .iter()
        .find(|m| m.text().starts_with("[WorkEventBatch]"))
        .expect("persisted WorkEventBatch message");
    assert_eq!(
        sys_msg.source,
        MessageSource::SystemEvent {
            event_kind: "work_event_batch".into()
        }
    );
    assert_eq!(sys_msg.display_text.as_deref(), Some(""));

    // Reopen fresh handle -> still zero `[WorkEventBatch]` user bubbles, next turn works!
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(
        !reopened.session_lines(&router_id).iter().any(|l| matches!(l, ChatLine::User { text, .. } if text.contains("[WorkEventBatch]")))
    );
    reopened
        .submit_router_message(&router_id, 9003, "after-restart-chat")
        .unwrap();
    gate.wait_for_key("user-ran:after-restart-chat", Duration::from_secs(5));

    assert!(
        server.recorded().iter().any(|r| {
            is_router_req(r)
                && !r.system_prompt.contains("[ChildWorksReadOnlySnapshot]")
                && r.dynamic_context_tail
                    .as_deref()
                    .is_some_and(|t| t.contains("[ChildWorksReadOnlySnapshot]"))
        }),
        "Router turns must inject bounded [ChildWorksReadOnlySnapshot] in dynamic_context_tail while keeping L0 system_prompt stable"
    );
}

// =========================================================================
// Test 10: P1-3 / Wave 2.9A WorkEventBatch announcement keeps the byte-identical
// Router tool schema for L0 KV prefix-cache stability while blocking
// dispatch/control/choice tools at PreToolHook (`ANNOUNCEMENT_TOOL_FORBIDDEN`)
// to prevent retry storms on Worker failure.
// =========================================================================
#[test]
fn work_event_announcement_keeps_stable_tools_and_blocks_retry_storm() {
    let root = temp_dir("strip-announce-tools");
    let gate = PromptGate::new();
    let normal_tools = Arc::new(Mutex::new(Vec::<String>::new()));
    let nt_c = Arc::clone(&normal_tools);
    let announcement_tools = Arc::new(Mutex::new(Vec::<String>::new()));
    let at_c = Arc::clone(&announcement_tools);
    let blocked_tool_result = Arc::new(Mutex::new(Option::<String>::None));
    let btr_c = Arc::clone(&blocked_tool_result);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "run-failing-work"
                    && req.last_tool_result.is_none()
                {
                    *nt_c.lock().unwrap() = req.tool_names.clone();
                    return MockReply::ToolCalls(vec![(
                        "c-fail".into(),
                        "dispatch_work".into(),
                        json!({"brief": "boom-work", "request_id": "req-boom"}),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    *at_c.lock().unwrap() = req.tool_names.clone();
                    if req.last_tool_result.is_none() {
                        // Adversarial model tries to re-dispatch inside announcement!
                        return MockReply::ToolCalls(vec![(
                            "c-storm".into(),
                            "dispatch_work".into(),
                            json!({"brief": "infinite retry"}),
                        )]);
                    }
                    *btr_c.lock().unwrap() = req.last_tool_result.clone();
                    g.record_arrival("announce-settled");
                    return MockReply::Text("reported failure honestly".into());
                }
                return MockReply::Text("dispatched".into());
            }
            // Worker fails deterministically!
            MockReply::Error("simulated provider outage".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 10001, "run-failing-work")
        .unwrap();
    gate.wait_for_key("announce-settled", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "announcement settled");

    assert_eq!(
        *announcement_tools.lock().unwrap(),
        *normal_tools.lock().unwrap(),
        "WorkEventBatch announcement must preserve byte-identical Router tool schema for L0 prefix-cache stability"
    );
    let blocked =
        blocked_tool_result.lock().unwrap().clone().expect(
            "blocked dispatch_work must return a hook error tool result",
        );
    assert!(
        blocked.contains("ANNOUNCEMENT_TOOL_FORBIDDEN"),
        "WorkEventBatch PreToolHook must reject dispatch_work with ANNOUNCEMENT_TOOL_FORBIDDEN, got: {blocked}"
    );
    assert_eq!(
        handle.child_works(&router_id).len(),
        1,
        "PreToolHook-blocked dispatch_work must prevent retry storm (still 1 worker)"
    );
}

// =========================================================================
// Test 11: P1-4 Contract-less Router `ask_user_choice` halts batch (0 trailing
// dispatch), survives restart, and resolves strictly once with CardResume.
// =========================================================================
#[test]
fn contractless_router_ask_user_choice_halts_turn_survives_restart_and_resumes_once()
 {
    let root = temp_dir("choice-card");
    let gate = PromptGate::new();
    let resume_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let rp_c = Arc::clone(&resume_prompts);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "edit that deck"
                    && req.last_tool_result.is_none()
                {
                    // Emit ask_user_choice AND a hallucinated dispatch_work in same turn!
                    return MockReply::ToolCalls(vec![
                        (
                            "c-ask".into(),
                            "ask_user_choice".into(),
                            json!({
                                "prompt": "请选择要修改的版本",
                                "impact_boundary": "仅修改所选版本",
                                "options": [
                                    {"object_id": "opt-formal", "label": "正式汇报版.pptx"},
                                    {"object_id": "opt-draft", "label": "内部草稿版.pptx"}
                                ],
                                "allow_multi": false
                            }),
                        ),
                        (
                            "c-bad-disp".into(),
                            "dispatch_work".into(),
                            json!({"brief": "should never execute"}),
                        ),
                    ]);
                }
                if req.last_user.contains("[CardChoiceConfirmed]") {
                    rp_c.lock().unwrap().push(req.last_user.clone());
                    g.record_arrival("choice-resumed");
                    return MockReply::Text("已按确认目标继续".into());
                }
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 11001, "edit that deck")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || handle.session_status(&router_id) == TurnStatus::WaitingForUser,
        "router suspended in WaitingForUser",
    );
    assert!(
        handle.child_works(&router_id).is_empty(),
        "ask_user_choice must terminate batch with 0 trailing dispatches"
    );
    // Independent follow-up chat while a Router request waits on a card succeeds
    // without disturbing the parked card or WaitingForUser attention state.
    assert_eq!(
        handle.submit_router_message(&router_id, 11002, "keep chatting"),
        Ok(router_id.clone())
    );
    wait_idle(&handle, &router_id, "independent chat while card waits");
    let cards = handle.root_pending_cards(&router_id);
    assert_eq!(cards.len(), 1);
    let card_id = cards[0].card.card_id().to_owned();

    // Restart host -> card and WaitingForUser persist on disk!
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_eq!(
        reopened.session_status(&router_id),
        TurnStatus::WaitingForUser
    );
    assert_eq!(reopened.root_pending_cards(&router_id).len(), 1);

    // Resolve contract-less Router Disambiguation card!
    let outcome = reopened
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec!["opt-formal".into()],
            },
        })
        .expect("resolve contract-less router choice card");
    assert_eq!(
        outcome,
        CardActionOutcome::CardResolved {
            card_id: card_id.clone(),
            resumed: true,
        }
    );
    gate.wait_for_key("choice-resumed", Duration::from_secs(5));
    wait_idle(&reopened, &router_id, "router resumed turn settled");
    assert_eq!(resume_prompts.lock().unwrap().len(), 1);
    assert!(resume_prompts.lock().unwrap()[0].contains("opt-formal"));

    // Second resolution attempt MUST fail cleanly (resumed strictly once!).
    assert_eq!(
        reopened.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id,
            selection: CardSelection::Disambiguate {
                object_ids: vec!["opt-formal".into()],
            },
        }),
        Err("notice.card_not_found")
    );

    // Verify `MessageSource::CardResume` persisted in history.json!
    let disk = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let rec = disk.get(&router_id).unwrap();
    assert!(rec.messages.iter().any(|m| {
        m.source == MessageSource::CardResume
            && m.text().contains("[CardChoiceConfirmed]")
    }));
}

// =========================================================================
// Test 13: Project worker preserves immutable workspace binding and pins
// follow-up turns onto the same homogeneous ReadWrite Worker.
// =========================================================================
#[test]
fn project_worker_preserves_workspace_binding_and_pins_followup_on_resume() {
    let root = temp_dir("pinned-workspace");
    let project = root.join("proj-immutable");
    std::fs::create_dir_all(&project).unwrap();
    let gate = PromptGate::new();
    let worker_id_slot = Arc::new(Mutex::new(String::new()));
    let wid_c = Arc::clone(&worker_id_slot);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "spawn-initial"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "inspect project", "mode": "read_only", "request_id": "init-1"}),
                    )]);
                }
                let wid = wid_c.lock().unwrap().clone();
                if req.last_user == "resume-pinned"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-2".into(),
                        "dispatch_work".into(),
                        json!({"brief": "inspect again", "target_work_id": wid, "request_id": "resume-1"}),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            if req.last_user == "inspect again" {
                g.record_arrival("resumed-ran");
            }
            MockReply::Text("worker-output".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-imm".into(),
            root: project.clone(),
        })
        .unwrap();

    handle
        .submit_router_message(&router_id, 13001, "spawn-initial")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&router_id)
                .first()
                .is_some_and(|w| w.state == ChildWorkState::Completed)
                && !handle.session_status(&router_id).is_busy()
        },
        "initial homogeneous worker completed",
    );
    let expected_project = flowy_agent::resolve_safe_local_dir(&project)
        .expect("resolve project dir");
    let w = handle.child_works(&router_id)[0].clone();
    assert_eq!(w.access_mode, WorkAccessMode::ReadWrite);
    assert_eq!(
        w.workspace_root.as_deref(),
        Some(expected_project.as_path())
    );
    *worker_id_slot.lock().unwrap() = w.work_id.clone();

    // Follow-up pinned to target_work_id reuses the same Worker & immutable workspace.
    handle
        .submit_router_message(&router_id, 13002, "resume-pinned")
        .unwrap();
    gate.wait_for_key("resumed-ran", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&router_id)
                .first()
                .is_some_and(|work| work.state == ChildWorkState::Completed)
        },
        "resumed worker completed",
    );
    let works = handle.child_works(&router_id);
    assert_eq!(
        works.len(),
        1,
        "follow-up must stay pinned to the owning Worker rather than spawning a duplicate"
    );
    assert_eq!(works[0].work_id, w.work_id);
    assert_eq!(works[0].access_mode, WorkAccessMode::ReadWrite);
    assert_eq!(
        works[0].workspace_root.as_deref(),
        Some(expected_project.as_path())
    );
    let resumed_req = server
        .recorded()
        .into_iter()
        .find(|r| r.last_user == "inspect again")
        .unwrap();
    for required in [
        "edit_file",
        "glob",
        "grep",
        "read_file",
        "web_fetch",
        "web_search",
        "write_file",
    ] {
        assert!(
            resumed_req.tool_names.iter().any(|name| name == required),
            "resumed worker missing `{required}`: {:?}",
            resumed_req.tool_names
        );
    }
}

// =========================================================================
// Test 14: P1-5 Home ReadWrite Worker gets full S1-S3 delivery gate while
// Project ReadWrite Worker gets project directory tools without Home publish_file.
// =========================================================================
#[test]
fn home_worker_full_delivery_gate_vs_project_worker_directory_tools() {
    let root = temp_dir("home-vs-project-tools");
    let project = root.join("proj-rw");
    std::fs::create_dir_all(&project).unwrap();
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, g| {
            if is_router_req(req) && req.last_tool_result.is_none() {
                if req.last_user == "do-home" {
                    return MockReply::ToolCalls(vec![(
                        "c-h".into(),
                        "dispatch_work".into(),
                        json!({"brief": "home-write-brief", "mode": "read_write", "request_id": "hw-1"}),
                    )]);
                }
                if req.last_user == "do-proj" {
                    return MockReply::ToolCalls(vec![(
                        "c-p".into(),
                        "dispatch_work".into(),
                        json!({"brief": "proj-write-brief", "mode": "read_write", "request_id": "pw-1"}),
                    )]);
                }
            }
            if req.last_user == "home-write-brief" {
                g.record_arrival("home-w-ran");
            }
            if req.last_user == "proj-write-brief" {
                g.record_arrival("proj-w-ran");
            }
            MockReply::Text("done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let home_router = handle.create_router_session().unwrap();
    let proj_router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "p-rw".into(),
            root: project,
        })
        .unwrap();

    handle
        .submit_router_message(&home_router, 14001, "do-home")
        .unwrap();
    handle
        .submit_router_message(&proj_router, 14002, "do-proj")
        .unwrap();
    gate.wait_for_key("home-w-ran", Duration::from_secs(5));
    gate.wait_for_key("proj-w-ran", Duration::from_secs(5));

    let recorded = server.recorded();
    let home_req = recorded
        .iter()
        .find(|r| r.last_user == "home-write-brief")
        .expect("home worker request");
    let proj_req = recorded
        .iter()
        .find(|r| r.last_user == "proj-write-brief")
        .expect("proj worker request");

    for required in [
        "publish_file",
        "verify_deck",
        "verify_artifact",
        "write_file",
    ] {
        assert!(
            home_req.tool_names.iter().any(|t| t == required),
            "Home ReadWrite worker must expose `{required}`; got {:?}",
            home_req.tool_names
        );
    }
    for expected in ["write_file", "edit_file", "read_file", "glob", "grep"] {
        assert!(
            proj_req.tool_names.iter().any(|t| t == expected),
            "Project ReadWrite worker must expose `{expected}`; got {:?}",
            proj_req.tool_names
        );
    }
    assert!(
        !proj_req.tool_names.iter().any(|t| t == "publish_file"),
        "Project ReadWrite worker must NOT expose Home-only publish_file; got {:?}",
        proj_req.tool_names
    );
}

// =========================================================================
// Test 18 (PR-2B Suite 2 / Q5): Identical follow-up texts with distinct
// submission_ids both survive restart projection rebuild and execute strictly
// once; queue accepts 1..=16 and rejects the 17th with `notice.router_queue_full`.
// =========================================================================
#[test]
fn pr2b_identical_followup_texts_survive_restart_and_queue_capacity_enforces_16()
 {
    let root = temp_dir("pr2b-identical-fifo-cap");
    let gate = PromptGate::new();
    let seen_after_restart = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_c = Arc::clone(&seen_after_restart);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if req.last_user == "hold-turn-1" {
                g.enter_and_wait("hold-turn-1");
                return MockReply::Text("turn-1-done".into());
            }
            if req.last_user == "hold-cap-turn" {
                g.enter_and_wait("hold-cap-turn");
                return MockReply::Text("cap-done".into());
            }
            if req.last_user == "identical-followup-cmd" {
                let count = {
                    let mut list = seen_c.lock().unwrap();
                    list.push(req.last_user.clone());
                    list.len()
                };
                if count == 2 {
                    g.record_arrival("both-identical-executed");
                }
                return MockReply::Text(format!("reply-#{count}"));
            }
            MockReply::Text(format!("ok:{}", req.last_user))
        }),
    );

    // Part A: Two identical follow-up texts with distinct submission_ids survive restart.
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 18001, "hold-turn-1")
        .unwrap();
    gate.wait_for_key("hold-turn-1", Duration::from_secs(5));

    handle
        .submit_router_message(&router_id, 18002, "identical-followup-cmd")
        .unwrap();
    handle
        .submit_router_message(&router_id, 18003, "identical-followup-cmd")
        .unwrap();
    assert_eq!(handle.pending_router_followups(&router_id).len(), 2);

    // Simulate crash while Turn 1 is still active and both identical follow-ups are persisted.
    drop(handle);

    // Reopen fresh handle: boot() must keep BOTH identical user bubbles and run BOTH.
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    gate.wait_for_key("both-identical-executed", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            reopened.pending_router_followups(&router_id).is_empty()
                && !reopened.session_status(&router_id).is_busy()
        },
        "both identical follow-ups completed after restart",
    );
    assert_eq!(
        *seen_after_restart.lock().unwrap(),
        vec![
            "identical-followup-cmd".to_owned(),
            "identical-followup-cmd".to_owned(),
        ],
        "two identical follow-up texts with distinct submission_ids must both execute"
    );
    let user_bubble_count = reopened
        .session_lines(&router_id)
        .iter()
        .filter(|line| {
            matches!(line, ChatLine::User { text, .. } if text == "identical-followup-cmd")
        })
        .count();
    assert_eq!(
        user_bubble_count, 2,
        "both identical user bubbles must remain projected after restart"
    );

    // Part B: Capacity limit 1..=16 succeed, 17th fails with `notice.router_queue_full`.
    let cap_router = reopened.create_router_session().unwrap();
    reopened
        .submit_router_message(&cap_router, 18100, "hold-cap-turn")
        .unwrap();
    gate.wait_for_key("hold-cap-turn", Duration::from_secs(5));
    for i in 1..=16_u128 {
        assert_eq!(
            reopened
                .submit_router_message(
                    &cap_router,
                    18100 + i,
                    &format!("queued-{i}"),
                )
                .as_deref(),
            Ok(cap_router.as_str()),
            "follow-up #{i} within 16-item capacity must succeed"
        );
    }
    assert_eq!(reopened.pending_router_followups(&cap_router).len(), 16);
    assert_eq!(
        reopened.submit_router_message(&cap_router, 18117, "overflow-17"),
        Err("notice.router_queue_full"),
        "17th follow-up must fail closed with notice.router_queue_full"
    );
    assert_eq!(reopened.pending_router_followups(&cap_router).len(), 16);

    gate.release_all();
    drop(reopened);
}

#[test]
fn router_cold_start_draft_restarts_into_single_primary_router_and_cancels_deleted_router_target()
 {
    let root = temp_dir("cold-start-restart-router");
    let proj_a_dir = root.join("proj-a");
    std::fs::create_dir_all(&proj_a_dir).unwrap();
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, _| {
            if is_router_req(req) {
                return MockReply::Text("router-cold-reply".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    // Pre-restart: enqueue Project A cold-start draft while offline/unconfigured,
    // plus a strict receipt targeting an existing Router that will be deleted.
    let keep_router_id: String;
    {
        let offline =
            AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
        while offline.is_initializing() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let to_delete = offline.create_router_session().unwrap();
        let strict_orphan = offline
            .accept_deferred_router(&to_delete, "never resurrect home")
            .unwrap();
        assert!(strict_orphan.strict_target);
        offline.delete_session(&to_delete).unwrap();
        assert_eq!(
            offline.receipt_state(&strict_orphan.id),
            Some(flowy_agent_core::ReceiptState::Cancelled),
            "deleting target Router cancels its strict deferred receipt"
        );

        let keep_router = offline.create_router_session().unwrap();
        keep_router_id = keep_router.clone();
        let existing_receipt = offline
            .accept_deferred_router(&keep_router, "resume existing router")
            .unwrap();
        assert!(existing_receipt.strict_target);

        let draft = offline
            .accept_deferred_draft(
                "deliver in proj A after restart",
                SessionOrigin::Project {
                    project_id: Some("proj-a".into()),
                },
                Some(AgentWorkspace {
                    project_id: "proj-a".into(),
                    root: proj_a_dir,
                }),
                SessionRole::Router,
            )
            .unwrap();
        assert_eq!(
            draft.draft_target.as_deref().map(|d| d.role),
            Some(SessionRole::Router)
        );
        assert_eq!(offline.pending_acceptances().len(), 2);
    }

    // Reopen with live runnable config and autonomous drain -> deleted Router
    // stayed cancelled, and both the existing-Router receipt and the Project A
    // cold-start draft converge on the single Home-scoped primary Router
    // (`keep_router`) under the FIX-03 contract, with the project preserved on
    // the turn instead of forking a second project-bound Router session.
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            reopened.pending_acceptances().is_empty()
                && reopened.visible_acceptances().is_empty()
                && reopened.list_sessions().len() == 1
        },
        "cold-start Project A draft and existing Router receipts complete on one primary Router",
    );
    let sessions = reopened.list_sessions();
    assert_eq!(
        sessions.len(),
        1,
        "cold-start Router drafts must converge on the single existing primary Router"
    );
    let primary = &sessions[0];
    assert_eq!(primary.id, keep_router_id);
    assert_eq!(primary.project_id, None);
    assert_eq!(
        primary.workspace_root, None,
        "single primary Router must stay Home-scoped; Project A belongs to the turn scope"
    );
    assert_eq!(reopened.session_role(&primary.id), SessionRole::Router);
    assert_eq!(reopened.session_bound_workspace(&primary.id), None);
    let lines = reopened.session_lines(&primary.id);
    assert!(
        lines.iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("router-cold-reply"))
        }),
        "primary Router must have answered the replayed turn"
    );
    assert!(
        lines.iter().any(|l| {
            matches!(l, ChatLine::User { text, .. } if text == "resume existing router")
        }),
        "primary Router must receive the persisted existing-Router cold-start message"
    );
    assert!(
        lines.iter().any(|l| {
            matches!(l, ChatLine::User { text, .. } if text == "deliver in proj A after restart")
        }),
        "the Project A cold-start draft must replay into the same primary Router without spawning a second Router"
    );
}

// =========================================================================
// Test 20 (PR-2B Suite 4): Live-cloud Router 2-message non-blocking E2E.
// Same Router conversation dispatches a real workspace Worker task, verifies
// Worker 1 is active & unfinished, submits a 2nd user message on the same
// conversation, verifies Router answers the 2nd message independently while
// Worker 1 continues, and logs full IDs/timestamps for release evidence.
// =========================================================================
#[test]
#[ignore = "hits live cloud gateway server.flowyaipc.com using local Flowy auth session"]
fn pr2b_live_cloud_router_two_messages_non_blocking_e2e() {
    let appdata =
        std::env::var("APPDATA").expect("APPDATA env var must be set");
    let session_path = std::path::PathBuf::from(appdata)
        .join("Flowy")
        .join("Flowy")
        .join("data")
        .join("auth")
        .join("session.json");
    let raw = std::fs::read_to_string(&session_path)
        .expect("read local Flowy auth session.json");
    let session: Value =
        serde_json::from_str(&raw).expect("parse auth session.json");
    let api_key = session
        .get("access_token")
        .and_then(Value::as_str)
        .expect("access_token in session.json")
        .to_owned();

    let root = temp_dir("pr2b-live-cloud-e2e");
    let llm = LlmConfig {
        provider: "flowy".to_owned(),
        model: "AIPC-qwen3.8-flash".to_owned(),
        base_url: "https://server.flowyaipc.com/claw/v1".to_owned(),
        api_key: Some(api_key),
        ..LlmConfig::default()
    };
    let handle = AgentHandle::with_config(root.to_path_buf(), llm);
    handle.set_autonomous_drain(true);

    let t0 = Instant::now();
    let sub1: u128 = 20_001;
    let sub2: u128 = 20_002;
    let router_id = handle.create_router_session().expect("create live router");
    handle.select_session(&router_id).unwrap();
    println!(
        "[LIVE-E2E +{:>5}ms] created router_id={router_id} role={:?}",
        t0.elapsed().as_millis(),
        handle.session_role(&router_id)
    );

    // Message 1: ask Router to dispatch a real multi-step workspace deliverable (PPTX).
    let msg1 = "请帮我在后台派工做一份 3 页的《青禾季度复盘》PPT，文件名叫 qinghe_q3_live.pptx，包含封面、核心指标和下一步计划三页，并完成校验与交付。";
    let res1 = handle
        .submit_router_message(&router_id, sub1, msg1)
        .expect("submit msg1");
    assert_eq!(res1, router_id);
    println!(
        "[LIVE-E2E +{:>5}ms] submitted msg1 submission_id={sub1} router_id={router_id}",
        t0.elapsed().as_millis()
    );

    // Wait until Worker 1 is created AND actively running/queued (not yet finished).
    let mut worker_id = String::new();
    let mut worker_state_when_seen = ChildWorkState::Idle;
    let spawn_deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < spawn_deadline {
        let works = handle.child_works(&router_id);
        if let Some(first) = works.first() {
            worker_id = first.work_id.clone();
            worker_state_when_seen = first.state;
            if matches!(
                first.state,
                ChildWorkState::Running
                    | ChildWorkState::Queued
                    | ChildWorkState::Verifying
                    | ChildWorkState::AwaitingApproval
            ) {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(
        !worker_id.is_empty(),
        "Router must spawn at least one child Worker for PPTX brief"
    );
    assert!(
        matches!(
            worker_state_when_seen,
            ChildWorkState::Running
                | ChildWorkState::Queued
                | ChildWorkState::Verifying
                | ChildWorkState::AwaitingApproval
        ),
        "expected Worker 1 to be active/unfinished when submitting msg2, got state={worker_state_when_seen:?}"
    );
    println!(
        "[LIVE-E2E +{:>5}ms] confirmed child worker_id={worker_id} root={} state={} (UNFINISHED)",
        t0.elapsed().as_millis(),
        handle.root_session_id(&worker_id),
        worker_state_when_seen.as_str()
    );

    // Message 2 in the SAME conversation while Worker 1 is still unfinished!
    let msg2 = "趁后台任务还在跑，顺便直接回答我一个问题：17 乘以 23 等于多少？只回答数字和一句话即可，不要取消刚才的任务。";
    let res2 = handle
        .submit_router_message(&router_id, sub2, msg2)
        .expect("submit msg2 while worker 1 runs");
    assert_eq!(res2, router_id);
    println!(
        "[LIVE-E2E +{:>5}ms] submitted msg2 submission_id={sub2} while worker_id={worker_id} active",
        t0.elapsed().as_millis()
    );

    // Wait for Router to answer Message 2 (`391`).
    let msg2_deadline = Instant::now() + Duration::from_secs(60);
    let mut msg2_reply = None;
    let mut worker_state_at_msg2_reply = String::new();
    while Instant::now() < msg2_deadline {
        let rows = handle.session_lines(&router_id);
        if let Some(reply) = rows.iter().rev().find_map(|line| match line {
            ChatLine::Assistant { text, .. } if text.contains("391") => {
                Some(text.clone())
            }
            _ => None,
        }) {
            msg2_reply = Some(reply);
            worker_state_at_msg2_reply = handle
                .child_works(&router_id)
                .into_iter()
                .find(|w| w.work_id == worker_id)
                .map_or_else(
                    || "missing".into(),
                    |w| w.state.as_str().to_owned(),
                );
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    let reply = msg2_reply.expect("Router must answer msg2 with 391");
    println!(
        "[LIVE-E2E +{:>5}ms] Router answered msg2 reply={:?} worker_state_at_reply={worker_state_at_msg2_reply}",
        t0.elapsed().as_millis(),
        reply
    );

    // Wait for Worker 1 to finish or reach terminal/approval state (bounded 120s).
    let settle_deadline = Instant::now() + Duration::from_secs(120);
    let mut final_worker = None;
    while Instant::now() < settle_deadline {
        if let Some(w) = handle
            .child_works(&router_id)
            .into_iter()
            .find(|w| w.work_id == worker_id)
        {
            let settled = !matches!(
                w.state,
                ChildWorkState::Running
                    | ChildWorkState::Queued
                    | ChildWorkState::Verifying
                    | ChildWorkState::Stopping
            );
            final_worker = Some(w);
            if settled {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let final_w = final_worker.expect("worker summary present");
    println!(
        "[LIVE-E2E +{:>5}ms] final worker_id={} state={} artifacts={:?} top_level_sessions={}",
        t0.elapsed().as_millis(),
        final_w.work_id,
        final_w.state.as_str(),
        final_w.delivered_artifact_ids,
        handle.list_sessions().len()
    );
    assert_eq!(handle.list_sessions().len(), 1);
    assert_eq!(handle.root_session_id(&worker_id), router_id);
    assert_ne!(
        final_w.state,
        ChildWorkState::Stopped,
        "Message 2 must NOT cancel Worker 1"
    );
}
