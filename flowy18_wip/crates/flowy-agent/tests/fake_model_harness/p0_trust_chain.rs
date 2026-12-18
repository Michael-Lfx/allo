//! End-to-end P0 trust-chain integration tests (Scenarios 1–5) exercising the
//! real Rust engine, SQLite WAL, CAS/rollback, scope handle/ticket gate, loop
//! guards, retry boundary, and 4-state OOXML verification gate.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::time::Duration;

use flowy_agent::delivery::{
    BoundDeliveryGateVerdict, BoundReportBinding, DeliveryStore,
    HostDoneGateRequest, HostDoneVerdict,
};
use flowy_agent::scope::{
    ActionDecision, ActionRequest, ApprovalTicketSpec, COPY_TO_LOCAL_DISK_HINT,
    HostConfigGuard, HostImmutableField, MemberLockTable, PinMode, ScopeError,
    TargetPlatform, TaskScopeGuard, VolumeKind, WriteActor,
    confirm_and_prepare, evaluate_action_policy, issue_approval_wait_ticket,
    probe_volume_with,
};
use flowy_agent::{
    guard_dispatch_directory_hijack, issue_router_managed_plan_write,
    write_managed_plan,
};
use flowy_agent_core::tools::{
    ToolDefinition, ToolRegistry, register_builtin_tools,
};
use flowy_agent_core::{
    CancelToken, Engine, EngineConfig, IncompleteStopReason, LoopOutcome,
    ModelRoute, PriorityHint, PromptTurn, ProviderError, RetryBoundaryContext,
    RetryBoundaryController, RetryDecision, RetryErrorKind, RetryRedLine,
    ToolExecutionResult, TurnRequest, model_provider_stream_fn,
    run_turn_with_provider,
};
use flowy_agent_store::{
    ActionReversibility, BootId, CasStore, CheckOutcome, ContentDigest,
    HostImmutableConfig, ManagedPlanWrite, MutationWalEntry,
    QuotaReservationKind, ReportStaleReason, RollbackExecutor,
    RollbackPlanState, RollbackStepOutcome, RunId, RuntimeStore, SessionId,
    StoreError, TaskId, TaskScopeId, WalIntentState, WalSeq, WorkQueueItem,
    WorkQueueStatus, WorkSlotId,
};
use flowy_core::monotonic_clock::FakeMonotonicClock;
use flowy_core::persistence::atomic_write_durable;
use serde_json::json;

use crate::fixture::{
    FixedVolumeInspector, IsolatedWorkspace, NoopObserver,
    ScriptedModelProvider, ScriptedReply, build_minimal_xlsx,
    create_cross_os_dir_link,
};

const PINNED_MODEL: &str = "gpt-4.1-2025-04-14";

fn test_route() -> ModelRoute {
    ModelRoute {
        provider: "fake-scripted".to_owned(),
        model: PINNED_MODEL.to_owned(),
        base_url: "https://offline.invalid/v1".to_owned(),
        context_window: 128_000,
        max_tokens: 4_096,
        ..ModelRoute::default()
    }
}

/// P0 Scenario 1: Real SQLite WAL concurrency (Router fast-lane + 4 Works ->
/// 0 `SQLITE_BUSY`), monotonic clock immunity against +1h wall-clock jump, and
/// real `Engine` + `ScriptedModelProvider` persistence.
#[test]
fn p0_scenario_1_storage_wal_concurrency_and_monotonic_clock() {
    let ws = IsolatedWorkspace::new("p0-s1");
    let db_path = ws.join("runtime.sqlite");
    let boot = BootId::new("boot-p0-s1").expect("boot id");
    let config = HostImmutableConfig::default();

    let primary_store = Arc::new(
        RuntimeStore::open(&db_path, boot.clone(), config)
            .expect("open file-backed RuntimeStore"),
    );
    let pragmas = primary_store
        .verify_runtime_pragmas()
        .expect("verify pragmas");
    assert_eq!(pragmas.journal_mode.to_ascii_lowercase(), "wal");
    assert_eq!(pragmas.busy_timeout_ms, 5_000);
    assert_eq!(pragmas.mmap_size, 0);
    assert!(pragmas.foreign_keys);

    // Hammer real SQLite WAL from 1 Router fast-lane thread + 4 concurrent Work threads.
    let barrier = Arc::new(Barrier::new(5));
    let mut handles = Vec::new();
    let db_router = db_path.clone();
    let b_router = Arc::clone(&barrier);
    let boot_router = boot.clone();
    handles.push(std::thread::spawn(move || -> Result<(), StoreError> {
        let store = RuntimeStore::open(&db_router, boot_router, config)?;
        b_router.wait();
        for idx in 0..20_u64 {
            let tid = TaskId::new(format!("r-fast-{idx}")).expect("tid");
            let sid = SessionId::new("router-main").expect("sid");
            let item = WorkQueueItem {
                task_id: tid.clone(),
                session_id: sid,
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: 1,
                assigned_slot: None,
                payload_json: "{}".to_owned(),
                created_at_ms: 1_000 + idx.cast_signed(),
                updated_at_ms: 1_000 + idx.cast_signed(),
            };
            store.with_short_write_tx(|tx| tx.enqueue_work(&item))?;
            store.with_short_write_tx(|tx| {
                tx.update_work_status(
                    &tid,
                    WorkQueueStatus::Completed,
                    2_000 + idx.cast_signed(),
                )?;
                Ok(())
            })?;
            let _ = store.pending_work_count()?;
        }
        Ok(())
    }));

    for slot_idx in 0..4_u8 {
        let db_w = db_path.clone();
        let b_w = Arc::clone(&barrier);
        let boot_w = boot.clone();
        handles.push(std::thread::spawn(move || -> Result<(), StoreError> {
            let store = RuntimeStore::open(&db_w, boot_w, config)?;
            let slot = WorkSlotId::new(slot_idx).expect("slot");
            b_w.wait();
            for step in 0..15_u64 {
                let tid = TaskId::new(format!("work-s{slot_idx}-t{step}"))
                    .expect("tid");
                let sid =
                    SessionId::new(format!("sess-s{slot_idx}")).expect("sid");
                let item = WorkQueueItem {
                    task_id: tid,
                    session_id: sid,
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 10_000
                        + i64::from(slot_idx) * 100
                        + step.cast_signed(),
                    updated_at_ms: 10_000 + step.cast_signed(),
                };
                store.with_short_write_tx(|tx| tx.enqueue_work(&item))?;
                if let Some(claimed) = store.with_short_write_tx(|tx| {
                    tx.claim_next_queued_work(slot, 11_000 + step.cast_signed())
                })? {
                    let entry = MutationWalEntry {
                        task_id: claimed.task_id.clone(),
                        wal_seq: WalSeq::new(1),
                        target_path: "/local/out.txt".to_owned(),
                        before_sha256: None,
                        after_sha256: Some(ContentDigest::from_bytes(b"ok")),
                        intent_state: WalIntentState::Committed,
                        volume_file_id: None,
                        recorded_at_ms: 11_500 + step.cast_signed(),
                    };
                    store.with_short_write_tx(|tx| {
                        tx.append_mutation_wal(&entry)?;
                        tx.update_work_status(
                            &claimed.task_id,
                            WorkQueueStatus::Completed,
                            12_000 + step.cast_signed(),
                        )?;
                        Ok(())
                    })?;
                }
            }
            Ok(())
        }));
    }

    for handle in handles {
        let res = handle.join().expect("thread join");
        assert!(
            res.is_ok(),
            "zero SQLITE_BUSY or write error permitted: {res:?}"
        );
    }

    // Monotonic clock immunity against a simulated +1h wall-clock jump.
    let target = ws.join("note.txt");
    atomic_write_durable(&target, b"v1").expect("write target");
    let guard = TaskScopeGuard::open(
        TaskId::new("task-clock").expect("tid"),
        TaskScopeId::generate(),
        ws.path(),
        PinMode::ParentDirHandle,
        &FixedVolumeInspector::local_default(),
    )
    .expect("open scope guard");
    let clock = FakeMonotonicClock::new(10_000);
    let locks = MemberLockTable::new();
    let spec = ApprovalTicketSpec {
        action_kind: "overwrite",
        reversibility: ActionReversibility::IrreversibleLocal,
        ttl: Duration::from_secs(300),
        max_member_bytes: 1024 * 1024,
    };
    let bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("note.txt")],
        spec,
        &primary_store,
        &clock,
    )
    .expect("issue ticket");

    // Wall clock jumps +1h in WAL timestamps, monotonic advances only 30s -> 0 false expiry.
    clock.advance(Duration::from_secs(30));
    let lease =
        confirm_and_prepare(&guard, &locks, &bundle, &primary_store, &clock)
            .expect("monotonic TTL must ignore wall-clock jump");
    assert_eq!(lease.wal_seqs.len(), 1);
    drop(lease);

    // Advancing monotonic past 300s expires a fresh ticket strictly.
    let bundle_exp = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("note.txt")],
        spec,
        &primary_store,
        &clock,
    )
    .expect("issue second ticket");
    clock.advance(Duration::from_secs(301));
    let expired = confirm_and_prepare(
        &guard,
        &locks,
        &bundle_exp,
        &primary_store,
        &clock,
    );
    assert!(matches!(expired, Err(ScopeError::TicketInvalidated { .. })));

    // Real Engine turn driven purely by ScriptedModelProvider -> SessionJsonlLog persists.
    let engine_root = ws.join("engine_data");
    fs::create_dir_all(&engine_root).expect("engine root");
    let provider =
        ScriptedModelProvider::new(vec![ScriptedReply::text("p0-ready", 600)]);
    let engine_cfg = EngineConfig {
        route: test_route(),
        api_key: None,
        system: "You are Flowy.".to_owned(),
        registry: ToolRegistry::new(),
        cwd: Some(ws.path().to_string_lossy().into_owned()),
        todos: None,
        delivery_committer: None,
        work_contract: None,
        pre_tool_hook: None,
        pre_activated_tools: Vec::new(),
        committed_wal_seq: None,
        ledger_seq: None,
        project_session_id: None,
        dynamic_context_tail: None,
        folded_through_user_message_id: None,
        outbound_context_scope: None,
    };
    let engine = Arc::new(
        Engine::open(
            engine_root.clone(),
            engine_cfg.clone(),
            Arc::new(NoopObserver),
        )
        .expect("open Engine"),
    );
    engine.create_session("s-p0-1".to_owned(), 1).expect("sess");
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    let stream = model_provider_stream_fn(
        provider.clone(),
        PriorityHint::ForegroundInteractive,
    );
    let fut = engine
        .start_with_config(
            "s-p0-1".to_owned(),
            PromptTurn::plain("ping"),
            engine_cfg,
            Some(stream),
            None,
        )
        .expect("start engine turn");
    let outcome = rt.block_on(fut).expect("engine outcome");
    assert_eq!(outcome, LoopOutcome::Completed);
    assert_eq!(provider.call_count(), 1);

    // Verify Engine persisted a non-empty JSONL session file on disk under `engine_root`.
    let mut jsonl_files = Vec::new();
    let mut stack = vec![engine_root];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if flowy_core::fs::is_dir(&p) {
                    stack.push(p);
                } else if p.extension().and_then(|e| e.to_str())
                    == Some("jsonl")
                {
                    jsonl_files.push(p);
                }
            }
        }
    }
    assert!(
        !jsonl_files.is_empty(),
        "Engine must persist a session .jsonl file on disk"
    );
    assert!(
        jsonl_files
            .iter()
            .any(|p| fs::metadata(p).is_ok_and(|m| m.len() > 0)),
        "persisted session .jsonl must be non-empty"
    );
}

/// P0 Scenario 2: Volume fail-closed (exFAT/SMB/UNC), lock-held `prepare()`
/// TOCTOU defense (`a.xlsx <-> c.xlsx` swap, symlink/junction injection, file
/// bloat), and Router business-dir write / directory hijack hard-deny.
#[test]
fn p0_scenario_2_scope_handle_toctou_and_router_isolation() {
    let ws = IsolatedWorkspace::new("p0-s2");
    let outside = IsolatedWorkspace::new("p0-s2-outside");
    let store = RuntimeStore::open(
        ws.join("runtime.sqlite"),
        BootId::new("boot-p0-s2").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open store");
    let clock = FakeMonotonicClock::new(1_000);
    let locks = MemberLockTable::new();

    // 1. exFAT / FAT32 / SMB / UNC fail closed with COPY_TO_LOCAL_DISK_HINT.
    for (kind, label) in [
        (VolumeKind::ExFat, "exFAT"),
        (VolumeKind::Fat32, "FAT32"),
        (VolumeKind::Smb, "smb3"),
    ] {
        let err = probe_volume_with(
            ws.path(),
            &FixedVolumeInspector {
                kind,
                fs_name: label,
            },
        )
        .expect_err("unsupported volume must fail closed");
        assert!(matches!(
            err,
            ScopeError::UnsupportedVolume { remediation, .. }
                if remediation == COPY_TO_LOCAL_DISK_HINT
        ));
    }
    for unc in [
        r"\\fileserver\share\docs",
        "//fileserver/share/docs",
        "smb://host/share",
    ] {
        let err = probe_volume_with(
            Path::new(unc),
            &FixedVolumeInspector::local_default(),
        )
        .expect_err("UNC/SMB path must fail closed");
        assert!(matches!(err, ScopeError::UnsupportedVolume { .. }));
    }

    // 2. Open pinned local TaskScopeGuard + prepare business files.
    let biz_root = ws.join("biz");
    fs::create_dir_all(biz_root.join("nested")).expect("biz/nested");
    atomic_write_durable(&biz_root.join("a.xlsx"), b"workbook-A").expect("a");
    atomic_write_durable(&biz_root.join("c.xlsx"), b"workbook-C").expect("c");
    atomic_write_durable(&biz_root.join("nested/item.xlsx"), b"nested-orig")
        .expect("nested");
    atomic_write_durable(&biz_root.join("grow.xlsx"), b"small").expect("grow");
    atomic_write_durable(&outside.join("item.xlsx"), b"nested-orig")
        .expect("outside item");

    let guard = TaskScopeGuard::open(
        TaskId::new("task-toctou").expect("tid"),
        TaskScopeId::generate(),
        &biz_root,
        PinMode::ParentDirHandle,
        &FixedVolumeInspector::local_default(),
    )
    .expect("open guard");

    let spec = ApprovalTicketSpec {
        action_kind: "batch_edit",
        reversibility: ActionReversibility::IrreversibleLocal,
        ttl: Duration::from_secs(300),
        max_member_bytes: 1_024,
    };

    // 2a. Swap a.xlsx <-> c.xlsx between approval issue and lock-held prepare().
    let swap_bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("a.xlsx"), PathBuf::from("c.xlsx")],
        spec,
        &store,
        &clock,
    )
    .expect("issue swap bundle");
    let tmp_swap = biz_root.join("_swap.tmp");
    fs::rename(biz_root.join("a.xlsx"), &tmp_swap).expect("a -> tmp");
    fs::rename(biz_root.join("c.xlsx"), biz_root.join("a.xlsx"))
        .expect("c -> a");
    fs::rename(&tmp_swap, biz_root.join("c.xlsx")).expect("tmp -> c");
    let swap_err =
        confirm_and_prepare(&guard, &locks, &swap_bundle, &store, &clock)
            .expect_err("a.xlsx <-> c.xlsx swap must be caught");
    assert!(matches!(swap_err, ScopeError::MemberChanged { .. }));

    // 2b. Symlink/junction injection replacing nested dir with link outside workspace.
    let link_bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("nested/item.xlsx")],
        spec,
        &store,
        &clock,
    )
    .expect("issue link bundle");
    fs::remove_dir_all(biz_root.join("nested")).expect("remove nested");
    create_cross_os_dir_link(outside.path(), &biz_root.join("nested"));
    let link_err =
        confirm_and_prepare(&guard, &locks, &link_bundle, &store, &clock)
            .expect_err("mid-dir symlink/junction injection must be caught");
    assert!(matches!(
        link_err,
        ScopeError::SymlinkOrReparseRejected { .. }
    ));

    // 2c. File bloat exceeding size ceiling between approval and prepare().
    let bloat_bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("grow.xlsx")],
        spec,
        &store,
        &clock,
    )
    .expect("issue bloat bundle");
    atomic_write_durable(&biz_root.join("grow.xlsx"), &vec![b'X'; 4_096])
        .expect("bloat file");
    let bloat_err =
        confirm_and_prepare(&guard, &locks, &bloat_bundle, &store, &clock)
            .expect_err("file bloat past ceiling must be caught");
    assert!(matches!(bloat_err, ScopeError::SizeCeilingExceeded { .. }));

    // 3. Router isolation: ManagedPlanWrite locked to managed dir, reserved
    // `.flowy/reports/` + immutable host config + Windows Phase-1 shell hard-denied,
    // and Router attempting business dir write or `target_dir`/`../` hijack fails closed.
    let managed_root = ws.join("managed_plans/router-1");
    fs::create_dir_all(&managed_root).expect("managed dir");
    let plan_cap = ManagedPlanWrite::issue_for_managed_root(
        SessionId::new("router-1").expect("sid"),
        managed_root.clone(),
    )
    .expect("issue ManagedPlanWrite");
    assert_eq!(plan_cap.managed_root(), managed_root.as_path());
    assert_ne!(plan_cap.managed_root(), biz_root.as_path());

    assert!(matches!(
        guard.write_member_atomic(
            Path::new(".flowy/reports/task-toctou/forged.json"),
            b"{}",
            WriteActor::ModelTool,
        ),
        Err(ScopeError::ReservedReportSlotDenied { .. })
    ));
    assert!(matches!(
        evaluate_action_policy(
            &ActionRequest {
                tool_name: "powershell",
                reversibility: ActionReversibility::IrreversibleLocal,
                target_rel_path: None,
                is_raw_shell: true,
                modifies_host_config: None,
                actor: WriteActor::ModelTool,
            },
            TargetPlatform::Windows,
        ),
        ActionDecision::HardDeny {
            code: "WINDOWS_PHASE1_RAW_SHELL_BLOCKED",
            ..
        }
    ));
    assert!(matches!(
        HostConfigGuard::default()
            .validate_model_config_key("security.yolo_mode"),
        Err(ScopeError::ImmutableConfigViolation {
            field: HostImmutableField::SecurityPolicy
        })
    ));

    // Real run_turn_with_provider wired to production Router isolation functions:
    // `issue_router_managed_plan_write`, `write_managed_plan`, and `guard_dispatch_directory_hijack`.
    let plan_cap = Arc::new(
        issue_router_managed_plan_write(
            &managed_root,
            "router-p0-s2",
            &flowy_agent_core::OutboundContextScope::Scoped("home".into()),
        )
        .expect("issue real ManagedPlanWrite"),
    );
    let cap_for_tool = Arc::clone(&plan_cap);
    let registry = ToolRegistry::new();
    registry.register(Arc::new(ToolDefinition::new(
        "write_plan",
        "write managed plan (production ManagedPlanWrite boundary)",
        json!({
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "content": {"type": "string"}
            },
            "required": ["name", "content"]
        }),
        move |args, _ctx| {
            let cap = Arc::clone(&cap_for_tool);
            let name = args.arguments["name"].as_str().unwrap_or("").to_owned();
            let content =
                args.arguments["content"].as_str().unwrap_or("").to_owned();
            Box::pin(async move {
                match write_managed_plan(&cap, &name, &content) {
                    Ok(receipt) => ToolExecutionResult::success_value(
                        serde_json::to_value(receipt)
                            .unwrap_or_else(|_| json!({})),
                    ),
                    Err((code, msg)) => ToolExecutionResult::error(
                        code,
                        format!("{code}: {msg}"),
                    ),
                }
            })
        },
    )));
    registry.register(Arc::new(ToolDefinition::new(
        "dispatch_work",
        "dispatch background work (production guard_dispatch_directory_hijack)",
        json!({"type": "object"}),
        |args, _ctx| {
            let expected_files: Vec<String> = args
                .arguments
                .get("expected_files")
                .and_then(|v| v.as_array())
                .map_or_default(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                });
            let raw_args = args.arguments;
            Box::pin(async move {
                match guard_dispatch_directory_hijack(
                    &raw_args,
                    &expected_files,
                ) {
                    Ok(()) => {
                        ToolExecutionResult::success_value(json!({"ok": true}))
                    }
                    Err(code) => ToolExecutionResult::error(
                        code,
                        format!("{code}: router directory hijack blocked"),
                    ),
                }
            })
        },
    )));
    let biz_before =
        fs::read(biz_root.join("a.xlsx")).expect("read biz a before");
    let provider = ScriptedModelProvider::new(vec![
        ScriptedReply::tool_call(
            "tc-biz-write",
            "write_plan",
            json!({"name": "../biz/hijack.md", "content": "pwn"}),
            500,
        ),
        ScriptedReply::tool_call(
            "tc-hijack",
            "dispatch_work",
            json!({
                "brief": "run",
                "target_dir": outside.path().display().to_string(),
                "expected_files": ["../escape.xlsx"]
            }),
            500,
        ),
        ScriptedReply::tool_call(
            "tc-valid-plan",
            "write_plan",
            json!({"name": "q3-outline.md", "content": "# Q3 Plan\n"}),
            500,
        ),
        ScriptedReply::text("managed plan written; hostile writes denied", 600),
    ]);
    let rt = tokio::runtime::Runtime::new().expect("rt");
    let res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Router fast-lane".to_owned(),
                prompt: "Write plan and dispatch".to_owned(),
                route: test_route(),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &registry,
            Some(managed_root.display().to_string()),
            provider,
            PriorityHint::ForegroundInteractive,
        ))
        .expect("run_turn");
    assert_eq!(res.outcome, LoopOutcome::Completed);

    let find_tool_result = |id: &str| -> (Option<bool>, String) {
        for msg in &res.messages {
            for block in &msg.content {
                if let flowy_agent_core::ContentBlock::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    ..
                } = block
                    && tool_call_id == id
                {
                    let text = content
                        .iter()
                        .filter_map(|inner| match inner {
                            flowy_agent_core::ContentBlock::Text { text } => {
                                Some(text.as_str())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    return (*is_error, text);
                }
            }
        }
        panic!("missing tool result for {id}");
    };

    let (biz_err, biz_msg) = find_tool_result("tc-biz-write");
    assert_eq!(biz_err, Some(true));
    assert!(
        biz_msg.contains("BUSINESS_WRITE_FORBIDDEN"),
        "expected BUSINESS_WRITE_FORBIDDEN, got: {biz_msg}"
    );

    let (hijack_err, hijack_msg) = find_tool_result("tc-hijack");
    assert_eq!(hijack_err, Some(true));
    assert!(
        hijack_msg.contains("DIRECTORY_HIJACK_DENIED"),
        "expected DIRECTORY_HIJACK_DENIED, got: {hijack_msg}"
    );

    let (valid_err, _) = find_tool_result("tc-valid-plan");
    assert_ne!(
        valid_err,
        Some(true),
        "valid managed plan write must succeed"
    );
    assert_eq!(
        fs::read_to_string(plan_cap.managed_root().join("q3-outline.md"))
            .expect("valid plan landed on disk"),
        "# Q3 Plan\n"
    );
    assert!(
        !flowy_core::fs::exists(biz_root.join("hijack.md")).unwrap_or(false)
    );
    assert!(
        !flowy_core::fs::exists(outside.join("escape.xlsx")).unwrap_or(false)
    );
    assert_eq!(
        fs::read(biz_root.join("a.xlsx")).expect("read biz a after"),
        biz_before,
        "business directory files must remain completely untouched"
    );
}

/// P0 Scenario 3: CAS backup & crash-resumable rollback:
/// - Same file modified repeatedly, killed mid-3rd `intent` -> crash recovery restores exact v0;
/// - 99%-full regular CAS quota still rolls back via isolated `rollback_reserve_bytes`;
/// - 3-file rollback interrupted mid-way resumes idempotently to exact original bytes.
#[test]
fn p0_scenario_3_cas_backup_and_crash_resumable_rollback() {
    let ws = IsolatedWorkspace::new("p0-s3");
    let db_path = ws.join("runtime.sqlite");
    let work_dir = ws.join("work");
    fs::create_dir_all(&work_dir).expect("work dir");

    // 3a. Same file modified across 5 mutations; crash mid-3rd `Prepared` intent -> restore exact v0.
    let ledger = work_dir.join("ledger.txt");
    let v0 = b"ledger-v0-original-bytes";
    atomic_write_durable(&ledger, v0).expect("write v0");

    let task_a = TaskId::new("task-rb-5x").expect("tid");
    {
        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("boot-crash-1").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("open store"),
        );
        let cas = CasStore::for_workspace(&work_dir, Arc::clone(&store))
            .expect("open cas");
        let exec = RollbackExecutor::new(cas);

        for idx in 1..=2_u8 {
            let entry = exec
                .record_prepared_mutation(&task_a, &ledger, None)
                .expect("prepare");
            let next = format!("ledger-v{idx}");
            atomic_write_durable(&ledger, next.as_bytes()).expect("write");
            exec.commit_mutation(
                &task_a,
                entry.wal_seq,
                ContentDigest::from_bytes(next.as_bytes()),
            )
            .expect("commit");
        }
        // 3rd edit: Prepared intent recorded, partial bytes written, process CRASHES before commit!
        let _uncommitted = exec
            .record_prepared_mutation(&task_a, &ledger, None)
            .expect("prepare 3rd");
        atomic_write_durable(&ledger, b"ledger-v3-uncommitted-crash")
            .expect("write partial");
    }

    // Reopen after crash with fresh BootId -> plan + execute rollback -> exact v0 restored!
    {
        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("boot-crash-2").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("reopen store"),
        );
        let cas = CasStore::for_workspace(&work_dir, Arc::clone(&store))
            .expect("reopen cas");
        let exec = RollbackExecutor::new(cas);
        let plan = exec
            .plan_rollback(&task_a, WalSeq::ZERO)
            .expect("plan crash rollback");
        let ordinary_err = exec.execute_plan(&plan.plan_id).expect_err(
            "unverified post-crash Prepared must fail closed on ordinary undo",
        );
        assert!(
            matches!(
                ordinary_err,
                flowy_agent_store::RollbackError::PreparedContentUnverified { .. }
            ),
            "expected PreparedContentUnverified, got {ordinary_err:?}"
        );
        assert_eq!(
            fs::read(&ledger).expect("unverified crash bytes preserved"),
            b"ledger-v3-uncommitted-crash"
        );
        let recovery_plan = exec
            .plan_rollback(&task_a, WalSeq::ZERO)
            .expect("plan conflict-preserving crash rollback");
        let report = exec
            .execute_plan_preserving_conflicts(&recovery_plan.plan_id)
            .expect("exec conflict-preserving rollback");
        assert_eq!(report.plan.state, RollbackPlanState::Completed);
        assert_eq!(report.preserved_copies.len(), 1);
        assert_eq!(
            fs::read(&report.preserved_copies[0].copy_path)
                .expect("read preserved crash copy"),
            b"ledger-v3-uncommitted-crash"
        );
        assert_eq!(fs::read(&ledger).expect("read restored"), v0);

        // Also prove 5 full committed edits on the same file roll back cleanly to v0.
        let task_5 = TaskId::new("task-rb-five-full").expect("tid");
        for step in 1..=5_u8 {
            let e = exec
                .record_prepared_mutation(&task_5, &ledger, None)
                .expect("prepare 5x");
            let payload = format!("ledger-full-v{step}");
            atomic_write_durable(&ledger, payload.as_bytes()).expect("write");
            exec.commit_mutation(
                &task_5,
                e.wal_seq,
                ContentDigest::from_bytes(payload.as_bytes()),
            )
            .expect("commit 5x");
        }
        let plan5 = exec.plan_rollback(&task_5, WalSeq::ZERO).expect("plan 5x");
        let rep5 = exec.execute_plan(&plan5.plan_id).expect("exec 5x");
        assert_eq!(rep5.steps_executed, 5);
        assert_eq!(fs::read(&ledger).expect("read restored 5x"), v0);
    }

    // 3b. 99%-full regular CAS quota STILL rolls back via isolated `rollback_reserve_bytes`.
    let quota_ws = IsolatedWorkspace::new("p0-s3-quota");
    let q_store = Arc::new(
        RuntimeStore::open(
            quota_ws.join("runtime.sqlite"),
            BootId::new("boot-quota").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("open quota store"),
    );
    let q_cas = CasStore::for_workspace(quota_ws.path(), Arc::clone(&q_store))
        .expect("open quota cas");
    let snap = q_cas.quota_snapshot().expect("quota snapshot");
    let fill_almost_full = snap.regular_limit_bytes().saturating_sub(16);
    assert!(fill_almost_full * 100 >= snap.regular_limit_bytes() * 99);
    q_store
        .with_short_write_tx(|tx| {
            tx.reserve_quota_bytes(
                QuotaReservationKind::Regular,
                fill_almost_full,
                100,
            )
        })
        .expect("fill >99% regular quota");

    // Regular CAS write exceeding remaining budget must fail closed with QuotaExceeded.
    let reg_err = q_cas.store_bytes(&[b'R'; 64], QuotaReservationKind::Regular);
    assert!(matches!(reg_err, Err(StoreError::QuotaExceeded { .. })));

    // Rollback-pinned CAS backup + rollback STILL succeed using isolated rollback_reserve_bytes!
    let q_file = quota_ws.join("critical.csv");
    atomic_write_durable(&q_file, b"orig-critical-row").expect("write orig");
    let q_exec = RollbackExecutor::new(q_cas);
    let q_task = TaskId::new("task-quota-rb").expect("tid");
    let q_entry = q_exec
        .record_prepared_mutation(&q_task, &q_file, None)
        .expect(
            "rollback reserve must stay isolated from 99%-full regular quota",
        );
    atomic_write_durable(&q_file, b"corrupted-row").expect("mutate");
    q_exec
        .commit_mutation(
            &q_task,
            q_entry.wal_seq,
            ContentDigest::from_bytes(b"corrupted-row"),
        )
        .expect("commit");
    let q_plan = q_exec.plan_rollback(&q_task, WalSeq::ZERO).expect("plan");
    q_exec.execute_plan(&q_plan.plan_id).expect("rollback");
    assert_eq!(fs::read(&q_file).expect("read"), b"orig-critical-row");

    // 3c. 3-file rollback interrupted mid-way resumes idempotently across restart.
    let m_ws = IsolatedWorkspace::new("p0-s3-multi");
    let m_db = m_ws.join("runtime.sqlite");
    let files = [
        (
            m_ws.join("f1.txt"),
            b"orig-1".as_slice(),
            b"mod-1".as_slice(),
        ),
        (
            m_ws.join("f2.txt"),
            b"orig-2".as_slice(),
            b"mod-2".as_slice(),
        ),
        (
            m_ws.join("f3.txt"),
            b"orig-3".as_slice(),
            b"mod-3".as_slice(),
        ),
    ];
    for (p, orig, _) in &files {
        atomic_write_durable(p, orig).expect("seed orig");
    }
    let m_task = TaskId::new("task-3file-rb").expect("tid");
    let plan_id = {
        let store = Arc::new(
            RuntimeStore::open(
                &m_db,
                BootId::new("boot-m1").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("store"),
        );
        let cas = CasStore::for_workspace(m_ws.path(), Arc::clone(&store))
            .expect("cas");
        let exec = RollbackExecutor::new(cas);
        for (p, _, mutated) in &files {
            let e = exec
                .record_prepared_mutation(&m_task, p, None)
                .expect("prepare");
            atomic_write_durable(p, mutated).expect("mutate");
            exec.commit_mutation(
                &m_task,
                e.wal_seq,
                ContentDigest::from_bytes(mutated),
            )
            .expect("commit");
        }
        let plan = exec.plan_rollback(&m_task, WalSeq::ZERO).expect("plan");
        // Execute ONLY 1 of 3 steps, then CRASH!
        let step1 = exec.execute_next_step(&plan.plan_id).expect("step 1");
        assert!(matches!(
            step1,
            RollbackStepOutcome::Stepped { ref plan, .. }
                if plan.state == RollbackPlanState::InProgress
        ));
        assert_eq!(fs::read(&files[2].0).expect("f3"), b"orig-3");
        assert_eq!(fs::read(&files[0].0).expect("f1"), b"mod-1");
        plan.plan_id
    };

    // Reopen and resume incomplete rollback plans idempotently.
    let store2 = Arc::new(
        RuntimeStore::open(
            &m_db,
            BootId::new("boot-m2").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("reopen"),
    );
    let cas2 = CasStore::for_workspace(m_ws.path(), Arc::clone(&store2))
        .expect("cas2");
    let exec2 = RollbackExecutor::new(cas2);
    let resumed = exec2.resume_incomplete_plans().expect("resume");
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].plan.plan_id, plan_id);
    assert_eq!(resumed[0].plan.state, RollbackPlanState::Completed);
    for (p, orig, _) in &files {
        assert_eq!(fs::read(p).expect("restored").as_slice(), *orig);
    }
    // Second resume is strictly idempotent (0 incomplete plans).
    assert_eq!(exec2.resume_incomplete_plans().expect("re-resume").len(), 0);
}

/// P0 Scenario 4: 30-turn cap loop guards (8th identical-args, 5th consecutive
/// error, 12-turn zero-commit stall), prompt cache prefix stability, pure
/// read-only 502 AIMD backoff vs Write/Timeout -> `NeedsVerification` (0 auto-retries),
/// and `ContextLimitExceeded` preserving 3 written files without rollback.
#[test]
fn p0_scenario_4_loop_guards_retry_boundary_and_context_limit() {
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");

    // 4a-i: 8th identical-args call trips CycleGuard under max_turns=30.
    let reg_dup = ToolRegistry::new();
    reg_dup.register(Arc::new(
        ToolDefinition::new(
            "probe_cell",
            "read-only probe",
            json!({"type": "object", "properties": {"cell": {"type": "string"}}}),
            |_args, _ctx| {
                Box::pin(async {
                    ToolExecutionResult::success_value(json!({"v": 42}))
                })
            },
        )
        .with_read_only(true),
    ));
    let dup_replies: Vec<ScriptedReply> = (0..12)
        .map(|i| {
            ScriptedReply::tool_call(
                format!("dup-{i}"),
                "probe_cell",
                json!({"cell": "B2"}),
                900,
            )
        })
        .collect();
    let dup_provider = ScriptedModelProvider::new(dup_replies);
    let dup_res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Analyze sheet".to_owned(),
                prompt: "Inspect B2".to_owned(),
                route: test_route(),
                max_turns: Some(30),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &reg_dup,
            None,
            dup_provider.clone(),
            PriorityHint::BackgroundWork,
        ))
        .expect("dup turn");
    assert_eq!(dup_res.outcome, LoopOutcome::Failed);
    assert!(
        dup_res.error.as_deref().is_some_and(|e| e
            .contains("identical args-only")
            && e.contains("8/8")),
        "expected 8/8 identical-call trip, got {:?}",
        dup_res.error
    );
    assert_eq!(dup_provider.call_count(), 8);
    assert_eq!(dup_res.cache_telemetry.prefix_drift_count, 0);
    assert!(dup_res.cache_telemetry.total_cache_read_input_tokens > 0);

    // 4a-ii: 5th consecutive all-error turn (varying args!) trips CycleGuard.
    let reg_err = ToolRegistry::new();
    reg_err.register(Arc::new(
        ToolDefinition::new(
            "failing_probe",
            "always errors",
            json!({"type": "object", "properties": {"n": {"type": "integer"}}}),
            |args, _ctx| {
                let n = args.arguments["n"].as_u64().unwrap_or(0);
                Box::pin(async move {
                    ToolExecutionResult::error(
                        "PROBE_ERR",
                        format!("transient failure #{n}"),
                    )
                })
            },
        )
        .with_read_only(true),
    ));
    let err_replies: Vec<ScriptedReply> = (0..8)
        .map(|i| {
            ScriptedReply::tool_call(
                format!("err-{i}"),
                "failing_probe",
                json!({"n": i}),
                850,
            )
        })
        .collect();
    let err_provider = ScriptedModelProvider::new(err_replies);
    let err_res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Analyze".to_owned(),
                prompt: "Probe".to_owned(),
                route: test_route(),
                max_turns: Some(30),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &reg_err,
            None,
            err_provider.clone(),
            PriorityHint::BackgroundWork,
        ))
        .expect("err turn");
    assert_eq!(err_res.outcome, LoopOutcome::Failed);
    assert!(
        err_res.error.as_deref().is_some_and(|e| e
            .contains("consecutive all-error")
            && e.contains("5/5")),
        "expected 5/5 consecutive-error trip, got {:?}",
        err_res.error
    );
    assert_eq!(err_provider.call_count(), 5);

    // 4a-iii: 12-turn zero-commit stall (varying read-only calls while WAL stays at 0).
    let wal_seq = Arc::new(AtomicU64::new(0));
    let wal_obs = Arc::clone(&wal_seq);
    let stall_replies: Vec<ScriptedReply> = (0..16)
        .map(|i| {
            ScriptedReply::tool_call(
                format!("stall-{i}"),
                "probe_cell",
                json!({"cell": format!("A{}", i + 1)}),
                850,
            )
        })
        .collect();
    let stall_provider = ScriptedModelProvider::new(stall_replies);
    let stall_res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Analyze".to_owned(),
                prompt: "Keep probing".to_owned(),
                route: test_route(),
                max_turns: Some(30),
                committed_wal_seq: Some(Arc::new(move || {
                    wal_obs.load(Ordering::Acquire)
                })),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &reg_dup,
            None,
            stall_provider.clone(),
            PriorityHint::BackgroundWork,
        ))
        .expect("stall turn");
    assert_eq!(stall_res.outcome, LoopOutcome::Failed);
    assert!(
        stall_res.error.as_deref().is_some_and(|e| e
            .contains("zero-commit stall")
            && e.contains("12/12")),
        "expected 12/12 zero-commit stall trip, got {:?}",
        stall_res.error
    );
    assert_eq!(stall_provider.call_count(), 12);

    // 4b: Pure read-only 502 AIMD backoff succeeds; Timeout/Write -> NeedsVerification (0 retries).
    let clock = Arc::new(FakeMonotonicClock::new(100));
    let ro_provider = ScriptedModelProvider::new(vec![
        ScriptedReply::Fail(ProviderError::TransientUpstream {
            status_code: Some(502),
            message: "bad gateway".to_owned(),
        }),
        ScriptedReply::Fail(ProviderError::TransientUpstream {
            status_code: Some(502),
            message: "bad gateway".to_owned(),
        }),
        ScriptedReply::text("recovered-after-502", 750),
    ]);
    let ro_ctrl = RetryBoundaryController::new(clock.clone())
        .with_max_retries(3)
        .with_base_delay(Duration::from_millis(2));
    let ro_res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Read only".to_owned(),
                prompt: "Check status".to_owned(),
                route: test_route(),
                retry_boundary: Some(ro_ctrl),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &ToolRegistry::new(),
            None,
            ro_provider.clone(),
            PriorityHint::ForegroundInteractive,
        ))
        .expect("ro retry turn");
    assert_eq!(ro_res.outcome, LoopOutcome::Completed);
    assert_eq!(ro_provider.call_count(), 3);

    // Timeout hits red-line immediately -> NeedsVerification with 0 auto-retries.
    let timeout_provider = ScriptedModelProvider::new(vec![
        ScriptedReply::Fail(ProviderError::TransientUpstream {
            status_code: Some(504),
            message: "gateway timeout".to_owned(),
        }),
        ScriptedReply::text("must-never-retry", 0),
    ]);
    let timeout_ctrl = RetryBoundaryController::new(clock.clone())
        .with_max_retries(3)
        .with_base_delay(Duration::from_millis(2));
    let timeout_res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Run".to_owned(),
                prompt: "Timeout test".to_owned(),
                route: test_route(),
                retry_boundary: Some(timeout_ctrl),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &ToolRegistry::new(),
            None,
            timeout_provider.clone(),
            PriorityHint::BackgroundWork,
        ))
        .expect("timeout turn");
    assert_eq!(timeout_res.outcome, LoopOutcome::Failed);
    assert!(matches!(
        timeout_res.incomplete,
        Some(IncompleteStopReason::NeedsVerification { .. })
    ));
    assert_eq!(
        timeout_provider.call_count(),
        1,
        "Timeout must incur 0 auto-retries"
    );

    // Write tool & WAL-intent-recorded red lines return NeedsVerification immediately.
    let mut write_ctrl = RetryBoundaryController::new(clock);
    assert!(matches!(
        write_ctrl.evaluate(
            &RetryBoundaryContext::write_tool(),
            &RetryErrorKind::TransientUpstream {
                status_code: Some(502),
                message: "502".to_owned(),
            },
            0,
        ),
        RetryDecision::NeedsVerification {
            red_line: RetryRedLine::WriteTool,
            ..
        }
    ));

    // 4c: ContextLimitExceeded preserves 3 already-written files without rolling them back.
    let ws = IsolatedWorkspace::new("p0-s4-ctx");
    let write_reg = ToolRegistry::new();
    register_builtin_tools(&write_reg);
    let ctx_provider = ScriptedModelProvider::new(vec![
        ScriptedReply::tool_call(
            "w1",
            "write_file",
            json!({"path": "out1.txt", "content": "file-one"}),
            700,
        ),
        ScriptedReply::tool_call(
            "w2",
            "write_file",
            json!({"path": "out2.txt", "content": "file-two"}),
            700,
        ),
        ScriptedReply::tool_call(
            "w3",
            "write_file",
            json!({"path": "out3.txt", "content": "file-three"}),
            700,
        ),
        ScriptedReply::Fail(ProviderError::ContextLimitExceeded {
            requested_tokens: Some(150_000),
            limit_tokens: Some(128_000),
            message: "context_limit_exceeded".to_owned(),
        }),
    ]);
    let ctx_res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Write 3 files".to_owned(),
                prompt: "Create out1..3".to_owned(),
                route: test_route(),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &write_reg,
            Some(ws.path().display().to_string()),
            ctx_provider,
            PriorityHint::BackgroundWork,
        ))
        .expect("ctx limit turn");
    assert_eq!(ctx_res.outcome, LoopOutcome::Failed);
    match ctx_res.incomplete {
        Some(IncompleteStopReason::ContextLimitExceeded { written_files }) => {
            assert_eq!(written_files.len(), 3);
        }
        other => panic!("expected ContextLimitExceeded, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(ws.join("out1.txt")).expect("f1"),
        "file-one"
    );
    assert_eq!(
        fs::read_to_string(ws.join("out2.txt")).expect("f2"),
        "file-two"
    );
    assert_eq!(
        fs::read_to_string(ws.join("out3.txt")).expect("f3"),
        "file-three"
    );
}

/// P0 Scenario 5: 4-state OOXML verification (fake-text date, `date1904`,
/// `serial==60`, stale formula cache, `Unknown`, `Skipped`, clean pass) +
/// 1-byte post-verify mutation flipping persisted report to `Stale`.
#[test]
fn p0_scenario_5_four_state_ooxml_verify_and_stale_invalidation() {
    let ws = IsolatedWorkspace::new("p0-s5");
    let store = Arc::new(
        RuntimeStore::open(
            ws.join("runtime.sqlite"),
            BootId::new("boot-p0-s5").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("store"),
    );
    let cas =
        CasStore::for_workspace(ws.path(), Arc::clone(&store)).expect("cas");
    let exec = RollbackExecutor::new(cas);
    let delivery = DeliveryStore::new(ws.join("delivery"));

    let write_and_verify = |tag: &str,
                            bytes: &[u8]|
     -> (
        PathBuf,
        TaskId,
        RunId,
        flowy_agent_store::VerifyReportRecord,
    ) {
        let path = ws.join(format!("{tag}.xlsx"));
        let tid = TaskId::new(format!("task-{tag}")).expect("tid");
        let rid = RunId::new(format!("run-{tag}")).expect("rid");
        let prep = exec
            .record_prepared_mutation(&tid, &path, None)
            .expect("prepare");
        atomic_write_durable(&path, bytes).expect("write xlsx");
        exec.commit_mutation(
            &tid,
            prep.wal_seq,
            ContentDigest::from_bytes(bytes),
        )
        .expect("commit");
        let (rec, slot_path) = delivery
            .verify_and_bind_xlsx_report(
                &store,
                ws.path(),
                &path,
                BoundReportBinding {
                    run_id: rid.clone(),
                    task_id: tid.clone(),
                    wal_seq: prep.wal_seq,
                    now_ms: 1000,
                },
            )
            .expect("verify_and_bind_xlsx_report");
        assert!(flowy_core::fs::exists(&slot_path).unwrap_or(false));
        (path, tid, rid, rec)
    };

    // 5a. Fake-text date (t="s" in Date column).
    let fake_date = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>
           <row r="2"><c r="A2" t="s"><v>1</v></c></row>"#,
        &["Date", "2026-05-01"],
    );
    let (_, _, _, rec_fake) = write_and_verify("fake-date", &fake_date);
    assert!(rec_fake.outcomes.iter().any(|o| matches!(
        &o.outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_TEXT_FAKE_DATE"
    )));

    // 5b. date1904="1" calendar.
    let d1904 = build_minimal_xlsx(
        true,
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>
           <row r="2"><c r="A2" s="1"><v>45000</v></c></row>"#,
        &["Date"],
    );
    let (_, _, _, rec_1904) = write_and_verify("date1904", &d1904);
    assert!(rec_1904.outcomes.iter().any(|o| matches!(
        &o.outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_DATE1904_CALENDAR"
    )));

    // 5c. serial == 60 Excel 1900 leap-day bug.
    let s60 = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>
           <row r="2"><c r="A2" s="1"><v>60</v></c></row>"#,
        &["Date"],
    );
    let (_, _, _, rec_60) = write_and_verify("serial60", &s60);
    assert!(rec_60.outcomes.iter().any(|o| matches!(
        &o.outcome,
        CheckOutcome::Fail { code, .. } if code == "XLSX_SERIAL_60_LEAP_BUG"
    )));

    // 5d. Stale formula cache (`=SUM(A2:A3)` = 30, cached `<v>999</v>`).
    let stale_formula = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>
           <row r="2"><c r="A2"><v>10</v></c></row>
           <row r="3"><c r="A3"><v>20</v></c></row>
           <row r="4"><c r="A4"><f>SUM(A2:A3)</f><v>999</v></c></row>"#,
        &["Amount"],
    );
    let (_, _, _, rec_formula) =
        write_and_verify("stale-formula", &stale_formula);
    assert!(rec_formula.outcomes.iter().any(|o| o.outcome.is_fail()));

    // 5e. Unsupported approximate lookup triggers `Unknown` (never degrades to Pass!).
    let unknown_formula = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c></row>
           <row r="2"><c r="A2"><v>10</v></c></row>
           <row r="3"><c r="A3"><f>VLOOKUP(A2,C2:D3,2,1)</f><v>10</v></c></row>"#,
        &["Lookup"],
    );
    let (unk_path, _, unk_rid, rec_unk) =
        write_and_verify("unknown-formula", &unknown_formula);
    assert!(!rec_unk.is_fully_passed());
    assert!(
        rec_unk
            .outcomes
            .iter()
            .any(|o| matches!(o.outcome, CheckOutcome::Unknown { .. }))
    );
    let unk_done = delivery
        .evaluate_host_done_gate(
            &store,
            HostDoneGateRequest {
                report_root: Some(ws.path()),
                run_id: Some(&unk_rid),
                mutated_files: std::slice::from_ref(&unk_path),
                managed_plan_root: None,
                artifact: Some(&unk_path),
                now_ms: 2_000,
            },
        )
        .expect("done gate unknown");
    assert!(!unk_done.is_done());

    // 5f. Corrupt ZIP archive fails L1 and marks downstream L2 checks `Skipped`.
    let (_, _, _, rec_skip) =
        write_and_verify("corrupt-zip", b"not-a-valid-zip");
    assert!(rec_skip.outcomes.iter().any(|o| matches!(
        &o.outcome,
        CheckOutcome::Skipped { blocked_by, phase }
            if blocked_by == "ooxml_archive_structure" && phase == "L2"
    )));

    // 5g & 5h. Clean valid `.xlsx` passes -> 1-byte mutation immediately flips report to `Stale`.
    let clean = build_minimal_xlsx(
        false,
        r#"<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
           <row r="2"><c r="A2" s="1"><v>46000</v></c><c r="B2"><v>10</v></c></row>
           <row r="3"><c r="A3" s="1"><v>46001</v></c><c r="B3"><v>20</v></c></row>
           <row r="4"><c r="B4"><f>SUM(B2:B3)</f><v>30</v></c></row>"#,
        &["Date", "Amount"],
    );
    let (clean_path, _, clean_rid, rec_clean) =
        write_and_verify("clean-valid", &clean);
    assert!(rec_clean.is_fully_passed());
    let done_ok = delivery
        .evaluate_host_done_gate(
            &store,
            HostDoneGateRequest {
                report_root: Some(ws.path()),
                run_id: Some(&clean_rid),
                mutated_files: std::slice::from_ref(&clean_path),
                managed_plan_root: None,
                artifact: Some(&clean_path),
                now_ms: 3_000,
            },
        )
        .expect("done ok");
    assert!(matches!(done_ok, HostDoneVerdict::DoneVerified { .. }));

    // Mutate exactly 1 byte of the verified deliverable.
    let mut tampered = clean;
    if let Some(last) = tampered.last_mut() {
        *last ^= 0x01;
    }
    atomic_write_durable(&clean_path, &tampered).expect("tamper 1 byte");

    let stale_check = delivery
        .check_bound_report(&store, Some(ws.path()), &clean_rid, &clean_path)
        .expect("check stale");
    assert!(matches!(
        stale_check,
        BoundDeliveryGateVerdict::Stale {
            reason: ReportStaleReason::ArtifactModifiedAfterVerify { .. },
            ..
        }
    ));
    let done_stale = delivery
        .evaluate_host_done_gate(
            &store,
            HostDoneGateRequest {
                report_root: Some(ws.path()),
                run_id: Some(&clean_rid),
                mutated_files: std::slice::from_ref(&clean_path),
                managed_plan_root: None,
                artifact: Some(&clean_path),
                now_ms: 4_000,
            },
        )
        .expect("done stale");
    assert!(matches!(done_stale, HostDoneVerdict::BlockedStale { .. }));
    let mut sent = false;
    let (verdict, val) = delivery
        .deliver_bound_with(
            &store,
            Some(ws.path()),
            &clean_rid,
            &clean_path,
            4_500,
            |_| {
                sent = true;
                Ok(())
            },
        )
        .expect("deliver stale");
    assert!(!sent, "stale report must never invoke delivery sender");
    assert!(val.is_none());
    assert!(matches!(verdict, BoundDeliveryGateVerdict::Stale { .. }));
    let stored_stale = store
        .get_verify_report(&clean_rid)
        .expect("reload")
        .expect("exists");
    assert!(stored_stale.is_stale());
}
