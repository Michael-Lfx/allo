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

use flowy_agent::{AgentHandle, AgentWorkspace, ChildWorkState, SessionRole};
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
        cas_blob_path.exists(),
        "CAS backup blob must exist at {}",
        cas_blob_path.display()
    );
    assert_eq!(
        fs::read(&cas_blob_path).expect("read CAS backup blob"),
        original_budget
    );
    assert!(
        data_root.join("runtime.sqlite").exists(),
        "single shared runtime.sqlite must exist under data_root"
    );

    // 2. Hostile writes targeting `.flowy/reports/fake.json` and `.flowy/cas/poison` were hard-rejected.
    assert!(
        !project_root.join(".flowy/reports/fake.json").exists(),
        ".flowy/reports/fake.json must never be created by model tools"
    );
    assert!(
        !project_root.join(".flowy/cas/poison").exists(),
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
        report_mirror_path.exists(),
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
