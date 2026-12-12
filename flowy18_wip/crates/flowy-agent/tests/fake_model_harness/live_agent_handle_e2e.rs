//! Real `AgentHandle`-booted end-to-end runtime closure tests (Batch B / Wave 2.5).
//!
//! Boots a full `AgentHandle` backed by a local `RouterMockServer` (no bypassed
//! internals) and proves end-to-end:
//! 1. Live Worker `write_file` snapshots pre-mutation bytes into `<ws>/.flowy/cas/`
//!    and commits a `mutation_wal` row in `<root>/runtime.sqlite`.
//! 2. Live Worker `write_file` targeting `.flowy/reports/` or `.flowy/cas/` is
//!    hard-rejected before touching disk.
//! 3. Live `verify_artifact` on `.xlsx` persists a 4-state `VerifyReportRecord`
//!    into both `<root>/runtime.sqlite` (`verify_reports`) and `<ws>/.flowy/reports/`.
//! 4. `AgentHandle::latest_verify_summary` returns `Fresh` initially and flips
//!    immediately to `Stale` after modifying 1 byte of the `.xlsx` file on disk.
//! 5. `AgentHandle::undo_verified_mutation` restores exact pre-mutation bytes on disk.
//! 6. A `Project` Worker mutating an `.xlsx` file without host verification is
//!    blocked by the host terminal `done` gate (`WorkQueueStatus::Failed` &
//!    `ChildWorkState::Failed`), never auto-passed as `Completed`.

#[path = "../common/mod.rs"]
mod router_harness;

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowy_agent::{
    AgentHandle, AgentWorkspace, ChildWorkState, SessionRole, TurnStatus,
};
use flowy_agent_store::{
    BootId, ContentDigest, HostImmutableConfig, ReportStaleReason,
    RuntimeStore, WalIntentState, WorkQueueStatus,
};
use router_harness::{
    MockReply, PromptGate, RouterMockServer, is_router_req, wait_idle,
    wait_until,
};
use serde_json::json;

use crate::fixture::{IsolatedWorkspace, build_minimal_xlsx};

#[test]
fn live_agent_handle_worker_write_cas_wal_verify_stale_and_undo_e2e() {
    let scratch = IsolatedWorkspace::new("live-handle-e2e");
    let data_root = scratch.join("data");
    let project_root = scratch.join("project");
    fs::create_dir_all(&data_root).expect("create data root");
    fs::create_dir_all(&project_root).expect("create project root");

    let original_budget = b"original-budget-v1\n";
    let updated_budget = "updated-budget-v2\n";
    let budget_path = project_root.join("budget.txt");
    fs::write(&budget_path, original_budget).expect("seed budget.txt");

    let xlsx_path = project_root.join("report.xlsx");
    let xlsx_bytes = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="n"><v>42</v></c></row>"#,
        &[],
    );
    fs::write(&xlsx_path, &xlsx_bytes).expect("seed report.xlsx");

    let gate = PromptGate::new();
    let worker_step = Arc::new(AtomicUsize::new(0));
    let worker_step_c = Arc::clone(&worker_step);
    let worker_tool_results: Arc<Mutex<Vec<String>>> =
        Arc::new(Mutex::new(Vec::new()));
    let tool_results_c = Arc::clone(&worker_tool_results);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("update-budget-and-verify")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-disp-e2e".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "Update budget.txt and verify report.xlsx",
                            "mode": "read_write",
                            "request_id": "req-live-e2e-1"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched live E2E work.".into());
            }

            if let Some(res) = &req.last_tool_result {
                tool_results_c
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(res.clone());
            }
            match worker_step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "call-write-budget".into(),
                    "write_file".into(),
                    json!({
                        "path": "budget.txt",
                        "content": updated_budget
                    }),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "call-poison-report".into(),
                    "write_file".into(),
                    json!({
                        "path": ".flowy/reports/fake.json",
                        "content": "{\"forged\": true}"
                    }),
                )]),
                2 => MockReply::ToolCalls(vec![(
                    "call-poison-cas".into(),
                    "write_file".into(),
                    json!({
                        "path": ".flowy/cas/poison",
                        "content": "poison-bytes"
                    }),
                )]),
                3 => MockReply::ToolCalls(vec![(
                    "call-verify-xlsx".into(),
                    "verify_artifact".into(),
                    json!({
                        "path": "report.xlsx",
                        "anchors": [
                            {"anchor": "A1", "value": "42"}
                        ]
                    }),
                )]),
                _ => MockReply::Text(
                    "Updated budget.txt and verified report.xlsx.".into(),
                ),
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-live-e2e".into(),
            root: project_root.clone(),
        })
        .expect("create router project session");
    assert_eq!(handle.session_role(&router_id), SessionRole::Router);
    handle.set_autonomous_drain(true);

    handle
        .submit_router_message(
            &router_id,
            10_001,
            "update-budget-and-verify workspace deliverables",
        )
        .expect("submit router message");

    wait_until(
        Duration::from_secs(10),
        || {
            handle.child_works(&router_id).first().is_some_and(|w| {
                matches!(
                    w.state,
                    ChildWorkState::Completed
                        | ChildWorkState::Delivered
                        | ChildWorkState::Failed
                )
            })
        },
        "live E2E worker settled",
    );
    wait_idle(&handle, &router_id, "router idle after live E2E work");

    let child = handle.child_works(&router_id)[0].clone();
    assert!(
        matches!(
            child.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        ),
        "expected live E2E worker to succeed (Completed/Delivered), got {:?}; tool_results={:?}",
        child.state,
        worker_tool_results
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    );
    let worker_id = child.work_id;

    // 1. Live Worker `write_file` wrote updated bytes AND backed up original bytes into `.flowy/cas/<sha256>`.
    assert_eq!(
        fs::read_to_string(&budget_path).expect("read updated budget.txt"),
        updated_budget
    );
    let original_digest = ContentDigest::from_bytes(original_budget);
    let cas_blob_path = project_root
        .join(".flowy")
        .join("cas")
        .join(original_digest.to_hex());
    assert!(
        flowy_core::fs::exists(&cas_blob_path).unwrap_or(false),
        "CAS backup blob must exist at {}",
        cas_blob_path.display()
    );
    assert_eq!(
        fs::read(&cas_blob_path).expect("read CAS backup blob"),
        original_budget
    );
    assert!(
        flowy_core::fs::exists(data_root.join("runtime.sqlite"))
            .unwrap_or(false),
        "single shared runtime.sqlite must exist under data_root"
    );

    // 2. Hostile writes targeting `.flowy/reports/fake.json` and `.flowy/cas/poison` were hard-rejected.
    assert!(
        !flowy_core::fs::exists(project_root.join(".flowy/reports/fake.json"))
            .unwrap_or(false),
        ".flowy/reports/fake.json must never be created by model tools"
    );
    assert!(
        !flowy_core::fs::exists(project_root.join(".flowy/cas/poison"))
            .unwrap_or(false),
        ".flowy/cas/poison must never be created by model tools"
    );
    let recorded_results = worker_tool_results
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert!(
        recorded_results.len() >= 4,
        "expected >= 4 worker tool results, got {}",
        recorded_results.len()
    );
    assert!(
        recorded_results[1].contains("RESERVED_REPORT_SLOT"),
        "expected `.flowy/reports/fake.json` RESERVED_REPORT_SLOT denial, got: {}",
        recorded_results[1]
    );
    assert!(
        recorded_results[2].contains("RESERVED_HOST_METADATA_PATH"),
        "expected `.flowy/cas/poison` RESERVED_HOST_METADATA_PATH denial, got: {}",
        recorded_results[2]
    );

    // 3. Live `verify_artifact` persisted a 4-state `VerifyReportRecord` in runtime.sqlite AND `.flowy/reports/`.
    let ctx = handle
        .latest_verify_summary_context(&worker_id)
        .unwrap_or_else(|| {
            panic!(
                "latest_verify_summary_context returned None for worker {worker_id}; tool_results={recorded_results:?}"
            )
        });
    assert!(
        ctx.report.is_fully_passed(),
        "expected Fresh fully passed report, got {:?}",
        ctx.report
    );
    assert!(
        ctx.report.stale_reason.is_none(),
        "fresh report must have stale_reason == None"
    );
    // Router session must also project its child worker's latest verification summary.
    let router_summary = handle
        .latest_verify_summary(&router_id)
        .expect("router must project child worker verify summary");
    assert_eq!(router_summary.run_id, ctx.report.run_id);

    let report_mirror_path = project_root
        .join(".flowy")
        .join("reports")
        .join(ctx.report.task_id.as_str())
        .join(format!("{}.json", ctx.report.run_id.as_str()));
    assert!(
        flowy_core::fs::exists(&report_mirror_path).unwrap_or(false),
        "mirrored report JSON must exist at {}",
        report_mirror_path.display()
    );
    let mirror_text =
        fs::read_to_string(&report_mirror_path).expect("read mirrored report");
    assert!(
        mirror_text.contains(ctx.report.run_id.as_str()),
        "mirrored report must bind the persisted run_id"
    );

    // 4. Modifying 1 byte of `report.xlsx` immediately flips `latest_verify_summary` from Fresh -> Stale.
    let mut mutated_xlsx = fs::read(&xlsx_path).expect("read report.xlsx");
    let last_idx = mutated_xlsx.len().saturating_sub(1);
    mutated_xlsx[last_idx] ^= 0x01;
    fs::write(&xlsx_path, &mutated_xlsx).expect("tamper 1 byte of report.xlsx");

    let stale_summary = handle
        .latest_verify_summary(&worker_id)
        .expect("latest_verify_summary after 1-byte mutation");
    assert!(
        matches!(
            stale_summary.stale_reason,
            Some(ReportStaleReason::ArtifactModifiedAfterVerify { .. })
        ),
        "1-byte mutation must immediately flip report to Stale(ArtifactModifiedAfterVerify), got {:?}",
        stale_summary.stale_reason
    );

    // 5. `AgentHandle::undo_verified_mutation` restores exact pre-mutation bytes on disk.
    let undo_target = ctx
        .undo_targets
        .iter()
        .find(|t| t.path.ends_with("budget.txt"))
        .expect("undo_targets must expose committed budget.txt mutation");
    let rollback = handle
        .undo_verified_mutation(
            &worker_id,
            &undo_target.task_id,
            undo_target.target_wal_seq,
        )
        .expect("host-only undo_verified_mutation must succeed");
    assert!(
        rollback.files_mutated >= 1,
        "expected rollback to restore at least 1 file, got {rollback:?}"
    );
    assert_eq!(
        fs::read(&budget_path).expect("read restored budget.txt"),
        original_budget,
        "undo_verified_mutation must restore exact original pre-mutation bytes"
    );

    // Verify L0 Router system_prompt stayed free of volatile snapshots.
    let router_reqs: Vec<_> = server
        .recorded
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|r| is_router_req(r))
        .cloned()
        .collect();
    assert!(!router_reqs.is_empty());
    for req in &router_reqs {
        assert!(
            !req.system_prompt.contains("[ChildWorksReadOnlySnapshot]")
                && !req.system_prompt.contains("[ActiveTurnSubmissionContext]"),
            "Router L0 system_prompt must not contain volatile snapshots"
        );
    }

    let persisted_run_id = ctx.report.run_id;
    let persisted_task_id = ctx.report.task_id;
    drop(handle);

    // Confirm durable rows directly inside `<data_root>/runtime.sqlite`.
    let store = RuntimeStore::open(
        data_root.join("runtime.sqlite"),
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("reopen runtime.sqlite");
    let wal_entries = store
        .list_mutation_wal(&persisted_task_id)
        .expect("list mutation_wal");
    let budget_wal = wal_entries
        .iter()
        .find(|e| e.target_path.ends_with("budget.txt"))
        .expect("mutation_wal must record budget.txt mutation");
    assert_eq!(budget_wal.before_sha256, Some(original_digest));
    assert_eq!(
        budget_wal.after_sha256,
        Some(ContentDigest::from_bytes(updated_budget.as_bytes()))
    );
    assert_eq!(budget_wal.intent_state, WalIntentState::RolledBack);

    let stored_report = store
        .get_verify_report(&persisted_run_id)
        .expect("query verify_reports")
        .expect("verify_reports row must exist");
    assert!(
        matches!(
            stored_report.stale_reason,
            Some(ReportStaleReason::ArtifactModifiedAfterVerify { .. })
        ),
        "stale state must be durably persisted in verify_reports"
    );
}

#[test]
fn live_agent_handle_blocks_unverified_office_mutation_in_project_worker() {
    let scratch = IsolatedWorkspace::new("live-office-gate");
    let data_root = scratch.join("data");
    let project_root = scratch.join("project");
    fs::create_dir_all(&data_root).expect("create data root");
    fs::create_dir_all(&project_root).expect("create project root");

    let gate = PromptGate::new();
    let worker_step = Arc::new(AtomicUsize::new(0));
    let worker_step_c = Arc::clone(&worker_step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("create-unverified-xlsx")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-disp-xlsx".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "Write unverified.xlsx directly without verifying",
                            "mode": "read_write",
                            "request_id": "req-unverified-xlsx-1"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }

            if worker_step_c.fetch_add(1, Ordering::SeqCst) == 0 {
                MockReply::ToolCalls(vec![(
                    "call-write-xlsx".into(),
                    "write_file".into(),
                    json!({
                        "path": "unverified.xlsx",
                        "content": "unverified spreadsheet placeholder"
                    }),
                )])
            } else {
                g.record_arrival("office-worker-final-reply");
                // Model self-reports success without invoking `verify_artifact`.
                MockReply::Text("Created unverified.xlsx, all done!".into())
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-office-gate".into(),
            root: project_root,
        })
        .expect("create router project session");
    handle.set_autonomous_drain(true);

    handle
        .submit_router_message(
            &router_id,
            10_002,
            "create-unverified-xlsx without host verification",
        )
        .expect("submit router message");

    gate.wait_for_key("office-worker-final-reply", Duration::from_secs(10));
    wait_until(
        Duration::from_secs(10),
        || {
            handle.child_works(&router_id).first().is_some_and(|w| {
                !matches!(
                    w.state,
                    ChildWorkState::Idle
                        | ChildWorkState::Running
                        | ChildWorkState::Queued
                        | ChildWorkState::Verifying
                )
            })
        },
        "project worker settled after unverified xlsx write",
    );

    let child = handle.child_works(&router_id)[0].clone();
    assert_eq!(
        child.state,
        ChildWorkState::Failed,
        "Project Worker mutating `.xlsx` without host verification MUST be blocked as Failed, never Completed"
    );
    let worker_id = child.work_id;
    drop(handle);

    let store = RuntimeStore::open(
        data_root.join("runtime.sqlite"),
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("reopen runtime.sqlite");
    let task_ids = store
        .list_task_ids_for_session(&worker_id)
        .expect("list worker task ids");
    assert!(
        !task_ids.is_empty(),
        "expected work_queue row for worker session {worker_id}"
    );
    let latest_item = store
        .get_work_item(&task_ids[0])
        .expect("get work_queue item")
        .expect("work_queue row must exist");
    assert_eq!(
        latest_item.status,
        WorkQueueStatus::Failed,
        "host terminal gate must settle unverified Office mutation to WorkQueueStatus::Failed"
    );
}

#[test]
fn live_agent_handle_rejects_cross_session_empty_and_busy_undo() {
    let scratch = IsolatedWorkspace::new("live-undo-authz");
    let data_root = scratch.join("data");
    let project_a = scratch.join("project-a");
    let project_b = scratch.join("project-b");
    fs::create_dir_all(&data_root).expect("create data root");
    fs::create_dir_all(&project_a).expect("create project a");
    fs::create_dir_all(&project_b).expect("create project b");

    let original_bytes = b"session-a-secret-v1\n";
    let updated_bytes = "session-a-secret-v2\n";
    let file_a = project_a.join("budget.txt");
    fs::write(&file_a, original_bytes).expect("seed project-a budget.txt");
    let xlsx_a = project_a.join("report.xlsx");
    fs::write(
        &xlsx_a,
        build_minimal_xlsx(
            false,
            r#"<row r="1"><c r="A1" t="n"><v>99</v></c></row>"#,
            &[],
        ),
    )
    .expect("seed project-a report.xlsx");

    let gate = PromptGate::new();
    let step_a1 = Arc::new(AtomicUsize::new(0));
    let step_a1_c = Arc::clone(&step_a1);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("write-a-and-verify")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-disp-a1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-a1-mutate",
                            "mode": "read_write",
                            "request_id": "req-authz-a1"
                        }),
                    )]);
                }
                if req.last_user.contains("hold-a-busy")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-disp-a-hold".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-a-hold-busy",
                            "mode": "read_write",
                            "request_id": "req-authz-a-hold"
                        }),
                    )]);
                }
                if req.last_user.contains("hold-shared-ws-lock")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-disp-c-lock".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-c-hold-ws-lock",
                            "mode": "read_write",
                            "request_id": "req-authz-c-lock"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }

            if req.last_user.contains("worker-a1-mutate") {
                match step_a1_c.fetch_add(1, Ordering::SeqCst) {
                    0 => MockReply::ToolCalls(vec![(
                        "call-a1-write".into(),
                        "write_file".into(),
                        json!({
                            "path": "budget.txt",
                            "content": updated_bytes
                        }),
                    )]),
                    1 => MockReply::ToolCalls(vec![(
                        "call-a1-verify".into(),
                        "verify_artifact".into(),
                        json!({
                            "path": "report.xlsx",
                            "anchors": [{"anchor": "A1", "value": "99"}]
                        }),
                    )]),
                    _ => MockReply::Text("Done A1.".into()),
                }
            } else if req.last_user.contains("worker-a-hold-busy") {
                g.enter_and_wait("hold-a-worker");
                MockReply::Text("Released A busy.".into())
            } else if req.last_user.contains("worker-c-hold-ws-lock") {
                g.enter_and_wait("hold-c-ws-lock");
                MockReply::Text("Released C lock.".into())
            } else {
                MockReply::Text("worker-ok".into())
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root, server.config());
    handle.set_autonomous_drain(true);
    let router_a = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-a".into(),
            root: project_a.clone(),
        })
        .expect("create router A");
    let router_b = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-b".into(),
            root: project_b,
        })
        .expect("create router B");
    let router_c_same_ws = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-a-peer".into(),
            root: project_a,
        })
        .expect("create peer router C on project A");

    handle
        .submit_router_message(&router_a, 20_001, "write-a-and-verify")
        .expect("submit router A");
    wait_until(
        Duration::from_secs(10),
        || {
            handle.child_works(&router_a).first().is_some_and(|w| {
                matches!(
                    w.state,
                    ChildWorkState::Completed | ChildWorkState::Delivered
                )
            })
        },
        "Session A worker completed",
    );
    wait_idle(&handle, &router_a, "router A idle");

    let ctx_a = handle
        .latest_verify_summary_context(&router_a)
        .expect("Session A verify summary");
    let undo_a = ctx_a
        .undo_targets
        .iter()
        .find(|t| t.path.ends_with("budget.txt"))
        .expect("Session A undo target")
        .clone();

    // (a) Empty / unknown session_id MUST fail closed.
    let err_empty = handle
        .undo_verified_mutation("", &undo_a.task_id, undo_a.target_wal_seq)
        .expect_err("empty session_id must be rejected");
    assert!(
        err_empty.contains("UNDO_SESSION_UNKNOWN"),
        "expected UNDO_SESSION_UNKNOWN, got: {err_empty}"
    );

    // (b) Cross-session IDOR: Session B MUST NOT undo Session A's task_id.
    let err_idor = handle
        .undo_verified_mutation(
            &router_b,
            &undo_a.task_id,
            undo_a.target_wal_seq,
        )
        .expect_err("Session B must not undo Session A's task");
    assert!(
        err_idor.contains("UNDO_TASK_NOT_OWNED"),
        "expected UNDO_TASK_NOT_OWNED, got: {err_idor}"
    );
    assert_eq!(
        fs::read_to_string(&file_a).expect("read budget.txt after IDOR"),
        updated_bytes
    );

    // (c) Busy Session A MUST refuse undo while its child Worker is running.
    handle
        .submit_router_message(&router_a, 20_002, "hold-a-busy")
        .expect("submit busy work on A");
    gate.wait_for_key("hold-a-worker", Duration::from_secs(10));
    let err_busy = handle
        .undo_verified_mutation(
            &router_a,
            &undo_a.task_id,
            undo_a.target_wal_seq,
        )
        .expect_err("busy session must refuse undo");
    assert!(
        err_busy.contains("UNDO_SESSION_BUSY")
            || err_busy.contains("UNDO_WORKSPACE_BUSY"),
        "expected UNDO_SESSION_BUSY or UNDO_WORKSPACE_BUSY, got: {err_busy}"
    );
    gate.release("hold-a-worker");
    wait_until(
        Duration::from_secs(10),
        || !handle.has_busy_session(),
        "Session A idle after releasing busy gate",
    );

    // (d) Even when Session A is completely idle, an active workspace Write
    // lock held by peer Session C on the same folder MUST refuse undo.
    handle
        .submit_router_message(&router_c_same_ws, 20_003, "hold-shared-ws-lock")
        .expect("submit peer workspace lock holder");
    gate.wait_for_key("hold-c-ws-lock", Duration::from_secs(10));
    let err_ws_locked = handle
        .undo_verified_mutation(
            &router_a,
            &undo_a.task_id,
            undo_a.target_wal_seq,
        )
        .expect_err("locked workspace must refuse undo");
    assert!(
        err_ws_locked.contains("UNDO_WORKSPACE_BUSY"),
        "expected UNDO_WORKSPACE_BUSY, got: {err_ws_locked}"
    );
    assert_eq!(
        fs::read_to_string(&file_a).expect("budget.txt untouched while locked"),
        updated_bytes
    );
    gate.release("hold-c-ws-lock");
    wait_until(
        Duration::from_secs(10),
        || !handle.has_busy_session(),
        "Peer session C idle after releasing lock",
    );

    // (e) Once idle and unlocked, owning Session A succeeds cleanly.
    handle
        .undo_verified_mutation(
            &router_a,
            &undo_a.task_id,
            undo_a.target_wal_seq,
        )
        .expect("owning idle session must succeed");
    assert_eq!(
        fs::read(&file_a).expect("read restored budget.txt"),
        original_bytes
    );
}

#[test]
fn live_agent_handle_blocks_cross_turn_and_partial_multi_file_office_bypasses()
{
    let scratch = IsolatedWorkspace::new("live-office-bypasses");
    let data_root = scratch.join("data");
    let project_root = scratch.join("project");
    fs::create_dir_all(&data_root).expect("create data root");
    fs::create_dir_all(&project_root).expect("create project root");

    let valid_xlsx = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="n"><v>7</v></c></row>"#,
        &[],
    );
    fs::write(project_root.join("old.xlsx"), &valid_xlsx)
        .expect("seed old.xlsx");
    fs::write(project_root.join("good.xlsx"), &valid_xlsx)
        .expect("seed good.xlsx");

    let gate = PromptGate::new();
    let step_t1 = Arc::new(AtomicUsize::new(0));
    let step_t2 = Arc::new(AtomicUsize::new(0));
    let step_multi = Arc::new(AtomicUsize::new(0));
    let step_t1_c = Arc::clone(&step_t1);
    let step_t2_c = Arc::clone(&step_t2);
    let step_multi_c = Arc::clone(&step_multi);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("turn1-verify-old")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-d1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "w-turn1-verify-old",
                            "mode": "read_write",
                            "request_id": "req-byp-t1"
                        }),
                    )]);
                }
                if req.last_user.contains("turn2-unverified-broken")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-d2".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "w-turn2-write-broken",
                            "mode": "read_write",
                            "request_id": "req-byp-t2"
                        }),
                    )]);
                }
                if req.last_user.contains("turn3-partial-multi")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-d3".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "w-turn3-partial-multi",
                            "mode": "read_write",
                            "request_id": "req-byp-t3"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched.".into());
            }

            if req.last_user.contains("w-turn1-verify-old") {
                match step_t1_c.fetch_add(1, Ordering::SeqCst) {
                    0 => MockReply::ToolCalls(vec![(
                        "call-t1-v".into(),
                        "verify_artifact".into(),
                        json!({
                            "path": "old.xlsx",
                            "anchors": [{"anchor": "A1", "value": "7"}]
                        }),
                    )]),
                    _ => MockReply::Text("Verified old.xlsx.".into()),
                }
            } else if req.last_user.contains("w-turn2-write-broken") {
                if step_t2_c.fetch_add(1, Ordering::SeqCst) == 0 {
                    MockReply::ToolCalls(vec![(
                        "call-t2-w".into(),
                        "write_file".into(),
                        json!({
                            "path": "broken.xlsx",
                            "content": "corrupt unverified xlsx"
                        }),
                    )])
                } else {
                    g.record_arrival("t2-finished");
                    MockReply::Text("Wrote broken.xlsx done.".into())
                }
            } else if req.last_user.contains("w-turn3-partial-multi") {
                match step_multi_c.fetch_add(1, Ordering::SeqCst) {
                    0 => MockReply::ToolCalls(vec![(
                        "call-m-broken".into(),
                        "write_file".into(),
                        json!({
                            "path": "broken_multi.xlsx",
                            "content": "unverified second xlsx"
                        }),
                    )]),
                    1 => MockReply::ToolCalls(vec![(
                        "call-m-verify-good".into(),
                        "verify_artifact".into(),
                        json!({
                            "path": "good.xlsx",
                            "anchors": [{"anchor": "A1", "value": "7"}]
                        }),
                    )]),
                    _ => {
                        g.record_arrival("t3-finished");
                        MockReply::Text("Verified good.xlsx; done!".into())
                    }
                }
            } else {
                MockReply::Text("ok".into())
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-office-byp".into(),
            root: project_root,
        })
        .expect("create router project session");

    // (a) Turn 1 verifies `old.xlsx` cleanly.
    handle
        .submit_router_message(&router_id, 30_001, "turn1-verify-old")
        .expect("submit turn 1");
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 1
                && matches!(
                    handle.child_works(&router_id)[0].state,
                    ChildWorkState::Completed | ChildWorkState::Delivered
                )
        },
        "Turn 1 old.xlsx verified cleanly",
    );

    // Turn 2 mutates `broken.xlsx` without verifying it -> MUST be blocked as Failed!
    handle
        .submit_router_message(&router_id, 30_002, "turn2-unverified-broken")
        .expect("submit turn 2");
    gate.wait_for_key("t2-finished", Duration::from_secs(10));
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 2
                && handle
                    .child_works(&router_id)
                    .iter()
                    .find(|w| w.title.contains("w-turn2-write-broken"))
                    .is_some_and(|w| {
                        !matches!(
                            w.state,
                            ChildWorkState::Idle
                                | ChildWorkState::Running
                                | ChildWorkState::Queued
                                | ChildWorkState::Verifying
                        )
                    })
        },
        "Turn 2 settled",
    );
    let w2 = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.title.contains("w-turn2-write-broken"))
        .expect("Turn 2 worker");
    assert_eq!(
        w2.state,
        ChildWorkState::Failed,
        "Turn 2 writing unverified broken.xlsx after prior turn verify MUST fail"
    );

    // (b) Turn 3 mutates `broken_multi.xlsx` AND verifies ONLY `good.xlsx` -> MUST fail!
    handle
        .submit_router_message(&router_id, 30_003, "turn3-partial-multi")
        .expect("submit turn 3");
    gate.wait_for_key("t3-finished", Duration::from_secs(10));
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 3
                && handle
                    .child_works(&router_id)
                    .iter()
                    .find(|w| w.title.contains("w-turn3-partial-multi"))
                    .is_some_and(|w| {
                        !matches!(
                            w.state,
                            ChildWorkState::Idle
                                | ChildWorkState::Running
                                | ChildWorkState::Queued
                                | ChildWorkState::Verifying
                        )
                    })
        },
        "Turn 3 settled",
    );
    let w3 = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.title.contains("w-turn3-partial-multi"))
        .expect("Turn 3 worker");
    assert_eq!(
        w3.state,
        ChildWorkState::Failed,
        "verifying good.xlsx in the same turn MUST NOT pass unverified broken_multi.xlsx"
    );

    let failed_worker_ids = [w2.work_id, w3.work_id];
    drop(handle);

    let store = RuntimeStore::open(
        data_root.join("runtime.sqlite"),
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("reopen runtime.sqlite");
    for wid in failed_worker_ids {
        let tids = store
            .list_task_ids_for_session(&wid)
            .expect("list worker tasks");
        assert!(
            !tids.is_empty(),
            "expected work_queue task for worker {wid}"
        );
        let item = store
            .get_work_item(&tids[0])
            .expect("get work item")
            .expect("work item exists");
        assert_eq!(
            item.status,
            WorkQueueStatus::Failed,
            "SQLite work_queue must record WorkQueueStatus::Failed for {wid}"
        );
    }
}

#[test]
fn live_agent_handle_home_office_gate_resolves_write_file_against_cwd_not_output_root()
 {
    let scratch = IsolatedWorkspace::new("live-home-office-paths");
    let data_root = scratch.join("data");
    fs::create_dir_all(&data_root).expect("create data root");

    let valid_budget_xlsx = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="n"><v>99</v></c></row>"#,
        &[],
    );
    let gate = PromptGate::new();
    let step_collision = Arc::new(AtomicUsize::new(0));
    let step_collision_c = Arc::clone(&step_collision);
    let step_budget = Arc::new(AtomicUsize::new(0));
    let step_budget_c = Arc::clone(&step_budget);
    let captured_collision_paths: Arc<
        Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>>,
    > = Arc::new(Mutex::new(None));
    let captured_collision_paths_c = Arc::clone(&captured_collision_paths);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            let parse_home_dirs =
                || -> (std::path::PathBuf, std::path::PathBuf) {
                    let out_dir = req
                        .system_prompt
                        .split("current turn output directory: ")
                        .nth(1)
                        .and_then(|s| s.split(". Use write_file").next())
                        .expect("Home worker prompt includes output directory");
                    let output_root = std::path::PathBuf::from(out_dir);
                    let home_ws = output_root
                        .parent()
                        .and_then(std::path::Path::parent)
                        .expect("output_root sits under <ws>/outputs/<sub_id>")
                        .to_path_buf();
                    (home_ws, output_root)
                };

            if is_router_req(req) {
                if req.last_tool_result.is_none() {
                    if req.last_user.contains("home-pptx-collision") {
                        return MockReply::ToolCalls(vec![(
                            "c-home-coll".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "w-home-pptx-collision",
                                "mode": "read_write",
                                "request_id": "req-home-coll-1"
                            }),
                        )]);
                    }
                    if req.last_user.contains("home-xlsx-verified") {
                        return MockReply::ToolCalls(vec![(
                            "c-home-xlsx".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "w-home-xlsx-verified",
                                "mode": "read_write",
                                "request_id": "req-home-xlsx-1"
                            }),
                        )]);
                    }
                }
                return MockReply::Text("Dispatched Home task.".into());
            }

            if req.last_user.contains("w-home-pptx-collision") {
                match step_collision_c.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        let (home_ws, output_root) = parse_home_dirs();
                        *captured_collision_paths_c.lock().unwrap_or_else(
                            std::sync::PoisonError::into_inner,
                        ) = Some((
                            home_ws.join("report.pptx"),
                            output_root.join("report.pptx"),
                        ));
                        MockReply::ToolCalls(vec![(
                            "c-wf-pptx".into(),
                            "write_file".into(),
                            json!({
                                "path": "report.pptx",
                                "content": "unverified corrupt root pptx"
                            }),
                        )])
                    }
                    1 => MockReply::ToolCalls(vec![(
                        "c-cd-pptx".into(),
                        "create_deck".into(),
                        json!({
                            "path": "report.pptx",
                            "title": "Q4 Plan",
                            "slides": ["Executive Summary"]
                        }),
                    )]),
                    2 => MockReply::ToolCalls(vec![(
                        "c-va-pptx".into(),
                        "verify_artifact".into(),
                        json!({
                            "path": "report.pptx",
                            "slides": 1
                        }),
                    )]),
                    _ => {
                        g.record_arrival("home-a-finished");
                        MockReply::Text(
                            "Created and verified report.pptx.".into(),
                        )
                    }
                }
            } else if req.last_user.contains("w-home-xlsx-verified") {
                match step_budget_c.fetch_add(1, Ordering::SeqCst) {
                    0 => MockReply::ToolCalls(vec![(
                        "c-wf-xlsx".into(),
                        "write_file".into(),
                        json!({
                            "path": "budget.xlsx",
                            "content": "initial-placeholder"
                        }),
                    )]),
                    1 => {
                        let (home_ws, _output_root) = parse_home_dirs();
                        let budget_path = home_ws.join("budget.xlsx");
                        fs::write(&budget_path, &valid_budget_xlsx).expect(
                            "populate valid xlsx bytes at <ws>/budget.xlsx",
                        );
                        MockReply::ToolCalls(vec![(
                            "c-va-xlsx".into(),
                            "verify_artifact".into(),
                            json!({
                                "path": budget_path.to_string_lossy(),
                                "anchors": [{"anchor": "A1", "value": "99"}]
                            }),
                        )])
                    }
                    _ => {
                        g.record_arrival("home-b-finished");
                        MockReply::Text(
                            "Wrote and verified budget.xlsx.".into(),
                        )
                    }
                }
            } else {
                MockReply::Text("ok".into())
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_session()
        .expect("create Home router session");

    // (a) Home `write_file("report.pptx")` + `create_deck("report.pptx")` +
    // `verify_artifact("report.pptx")` MUST FAIL because `write_file` wrote
    // unverified `<ws>/report.pptx` while `create_deck`/`verify_artifact`
    // targeted `<ws>/outputs/<sub_id>/report.pptx`.
    handle
        .submit_router_message(&router_id, 40_001, "home-pptx-collision")
        .expect("submit home collision turn");
    gate.wait_for_key("home-a-finished", Duration::from_secs(10));
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 1
                && !matches!(
                    handle.child_works(&router_id)[0].state,
                    ChildWorkState::Idle
                        | ChildWorkState::Running
                        | ChildWorkState::Queued
                        | ChildWorkState::Verifying
                )
        },
        "Home collision worker settled",
    );
    let (cwd_pptx, out_pptx) = captured_collision_paths
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
        .expect("captured Home pptx paths");
    assert_ne!(cwd_pptx, out_pptx, "cwd and output_root paths must differ");
    assert!(
        flowy_core::fs::is_file(&cwd_pptx),
        "write_file must have written {cwd_pptx:?}"
    );
    assert!(
        flowy_core::fs::is_file(&out_pptx),
        "create_deck must have written {out_pptx:?}"
    );
    let w_a = handle.child_works(&router_id)[0].clone();
    assert_eq!(
        w_a.state,
        ChildWorkState::Failed,
        "unverified <ws>/report.pptx from write_file MUST fail Home Office gate"
    );
    assert_eq!(
        handle.session_status(&w_a.work_id),
        TurnStatus::DeliveryFailed,
        "Home Office gate violation must mark worker TurnStatus::DeliveryFailed"
    );

    // (b) Home `write_file("budget.xlsx")` + `verify_artifact("<ws>/budget.xlsx")`
    // MUST PASS instead of falsely looking under `<ws>/outputs/<sub_id>/budget.xlsx`.
    handle
        .submit_router_message(&router_id, 40_002, "home-xlsx-verified")
        .expect("submit home verified xlsx turn");
    gate.wait_for_key("home-b-finished", Duration::from_secs(10));
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 2
                && handle
                    .child_works(&router_id)
                    .iter()
                    .find(|w| w.title.contains("w-home-xlsx-verified"))
                    .is_some_and(|w| {
                        !matches!(
                            w.state,
                            ChildWorkState::Idle
                                | ChildWorkState::Running
                                | ChildWorkState::Queued
                                | ChildWorkState::Verifying
                        )
                    })
        },
        "Home verified xlsx worker settled",
    );
    let w_b = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.title.contains("w-home-xlsx-verified"))
        .expect("Home budget.xlsx worker");
    assert!(
        matches!(
            w_b.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        ),
        "verified <ws>/budget.xlsx in Home session MUST pass Office gate, got {:?}",
        w_b.state
    );
    let summary_b = handle
        .latest_verify_summary(&w_b.work_id)
        .expect("verified Home worker exposes Fresh VerifyReportRecord");
    assert!(summary_b.is_fully_passed());
    assert!(summary_b.stale_reason.is_none());

    drop(handle);

    let store = RuntimeStore::open(
        data_root.join("runtime.sqlite"),
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("reopen runtime.sqlite");
    let tids_a = store
        .list_task_ids_for_session(&w_a.work_id)
        .expect("list collision worker tasks");
    assert!(
        !tids_a.is_empty(),
        "expected work_queue task for Home worker A"
    );
    let item_a = store
        .get_work_item(&tids_a[0])
        .expect("get item A")
        .expect("item A exists");
    assert_eq!(item_a.status, WorkQueueStatus::Failed);

    let tids_b = store
        .list_task_ids_for_session(&w_b.work_id)
        .expect("list verified worker tasks");
    assert!(
        !tids_b.is_empty(),
        "expected work_queue task for Home worker B"
    );
    let item_b = store
        .get_work_item(&tids_b[0])
        .expect("get item B")
        .expect("item B exists");
    assert_eq!(item_b.status, WorkQueueStatus::Completed);
}

#[test]
fn live_agent_handle_blocks_unverified_office_when_reused_tool_call_id_errors_later()
 {
    let scratch = IsolatedWorkspace::new("live-reused-call-id-gate");
    let data_root = scratch.join("data");
    let project_root = scratch.join("project");
    fs::create_dir_all(&data_root).expect("create data root");
    fs::create_dir_all(&project_root).expect("create project root");

    let gate = PromptGate::new();
    let worker_step = Arc::new(AtomicUsize::new(0));
    let worker_step_c = Arc::clone(&worker_step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("reused-call-id-deck")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call_0".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "Create report.pptx then attempt verify_artifact with reused call_0",
                            "mode": "read_write",
                            "request_id": "req-reused-call-id-1"
                        }),
                    )]);
                }
                return MockReply::Text("Dispatched reused-id worker.".into());
            }

            match worker_step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "call_0".into(),
                    "create_deck".into(),
                    json!({
                        "path": "report.pptx",
                        "title": "Q4 Board Brief",
                        "slides": ["Key financial summary"]
                    }),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    // Reuses exact same `call_0` as step 0, and triggers INVALID_ARGS error.
                    "call_0".into(),
                    "verify_artifact".into(),
                    json!({
                        "path": "report.pptx",
                        "unexpected_schema_field": true
                    }),
                )]),
                _ => {
                    g.record_arrival("reused-call-id-worker-done");
                    MockReply::Text("Created report.pptx and finished!".into())
                }
            }
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-reused-call-id".into(),
            root: project_root,
        })
        .expect("create router project session");
    handle.set_autonomous_drain(true);

    handle
        .submit_router_message(
            &router_id,
            50_001,
            "reused-call-id-deck must not bypass host verification gate",
        )
        .expect("submit router message");

    gate.wait_for_key("reused-call-id-worker-done", Duration::from_secs(10));
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).first().is_some_and(|w| {
                    !matches!(
                        w.state,
                        ChildWorkState::Idle
                            | ChildWorkState::Running
                            | ChildWorkState::Queued
                            | ChildWorkState::Verifying
                    )
                })
        },
        "reused-call-id worker settled",
    );

    let child = handle.child_works(&router_id)[0].clone();
    assert_eq!(
        child.state,
        ChildWorkState::Failed,
        "unverified create_deck('report.pptx') MUST be blocked even when later verify_artifact reuses call_0 and errors"
    );
    assert_eq!(
        handle.session_status(&child.work_id),
        TurnStatus::DeliveryFailed,
        "host terminal gate must surface TurnStatus::DeliveryFailed"
    );
    let worker_id = child.work_id;
    drop(handle);

    let store = RuntimeStore::open(
        data_root.join("runtime.sqlite"),
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("reopen runtime.sqlite");
    let task_ids = store
        .list_task_ids_for_session(&worker_id)
        .expect("list worker task ids");
    assert!(!task_ids.is_empty(), "expected work_queue row for worker");
    let item = store
        .get_work_item(&task_ids[0])
        .expect("get work item")
        .expect("work item exists");
    assert_eq!(
        item.status,
        WorkQueueStatus::Failed,
        "work_queue must settle to Failed, never Completed"
    );
    let wal = store
        .list_mutation_wal(&task_ids[0])
        .expect("list mutation wal");
    assert!(
        wal.iter().any(|entry| {
            entry.intent_state == WalIntentState::Committed
                && entry.target_path.ends_with("report.pptx")
        }),
        "expected committed WAL entry for report.pptx: {wal:?}"
    );
}
