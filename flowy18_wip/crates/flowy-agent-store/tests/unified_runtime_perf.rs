//! 搂5.2 EXPLAIN QUERY PLAN audit (10,000 rows) and normal-disk durable accept
//! + store-layer benchmark harness (aligned with P0 `bench_b.rs` methodology).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use flowy_agent_store::{
    AcceptOutcome, BootId, ContentDigest, ExternalOpIntentDraft,
    ExternalOpSettleRequest, ExternalOpState, HostImmutableConfig,
    IntakeClaimOutcome, IntakeClaimRequest, IntakeDraft, IntakeKind,
    IntakeSettleRequest, IntakeStatus, OperationKey, ReceiptId, RuntimeStore,
    SessionId, WorkSlotId,
};
use flowy_core::persistence::windows_extended_path;
use rusqlite::Connection;

struct ScratchDir(PathBuf);

#[expect(
    clippy::expect_used,
    reason = "integration test temp directory helper"
)]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-r10-pr1-perf-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn open_raw_sqlite(db_path: &Path) -> Connection {
    let os_path = windows_extended_path(db_path);
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture normalizes path via windows_extended_path"
    )]
    Connection::open(os_path).expect("open raw sqlite")
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn explain_plan(conn: &Connection, sql: &str) -> String {
    let mut stmt = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("prepare explain");
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(3))
        .expect("query explain")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("collect explain");
    rows.join(" | ")
}

#[test]
fn hot_queries_use_indexes_with_zero_full_table_scan_at_10k_rows() {
    let dir = ScratchDir::new("explain-10k");
    let db = dir.path("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::new("boot-explain").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open");
    drop(store);

    let conn = open_raw_sqlite(&db);
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION)),
    )
    .expect("register current writer");

    let digest = ContentDigest::from_bytes(b"row").to_hex();
    conn.execute_batch("BEGIN IMMEDIATE;").expect("begin");
    {
        let mut stmt = conn
            .prepare(
                "INSERT INTO unified_intake (
                    receipt_id, kind, root_session_id, scope_key, request_key,
                    payload_digest, board_task_id, assignment_id, operation_key,
                    goal_rev, auth_epoch, stop_epoch, priority, status,
                    assigned_slot, session_id, attempt_id, submission_id,
                    lease_until_ms, available_at_ms, attempts, delivery_path,
                    delivery_sha256, error_summary, created_at_ms, updated_at_ms
                 ) VALUES (
                    ?1, 'work', 'root-1', 'scope-1', ?2,
                    ?3, NULL, NULL, NULL,
                    1, 1, 0, ?4, ?5,
                    ?6, 'sess-1', ?7, NULL,
                    ?8, ?9, 1, NULL,
                    NULL, NULL, ?9, ?9
                 )",
            )
            .expect("prepare seed");
        for i in 0_i64..10_000 {
            let (status, slot, att, lease) = if i < 9_980 {
                ("completed", None, Some("att-done"), None)
            } else if i < 9_996 {
                ("queued", None, None, None)
            } else {
                let s = i - 9_996;
                ("running", Some(s), Some("att-run"), Some(50_000 + i))
            };
            stmt.execute(rusqlite::params![
                format!("receipt-10k-{i:05}"),
                format!("req-10k-{i:05}"),
                &digest,
                (i % 5) as i32,
                status,
                slot,
                att,
                lease,
                1_000 + i,
            ])
            .expect("seed 10k");
        }
    }
    conn.execute_batch("COMMIT; ANALYZE;")
        .expect("commit + analyze");

    let checks = [
        (
            "list_ready_intake",
            "SELECT receipt_id FROM unified_intake
             WHERE status = 'queued'
               AND kind = 'work'
               AND available_at_ms <= 99999
               AND NOT EXISTS (
                   SELECT 1 FROM session_control_state c
                   WHERE c.root_session_id = unified_intake.root_session_id
                     AND c.scope_key = unified_intake.scope_key
                     AND (unified_intake.stop_epoch < c.stop_epoch
                          OR unified_intake.auth_epoch < c.auth_epoch)
               )
             ORDER BY priority DESC, created_at_ms ASC, receipt_id ASC
             LIMIT 16",
            "idx_unified_intake_ready",
            true,
        ),
        (
            "restart_non_terminal",
            "SELECT receipt_id, status, root_session_id, scope_key, attempt_id, lease_until_ms
             FROM unified_intake
             WHERE status IN ('prepared', 'queued', 'claimed', 'running', 'needs_verification')
               AND status = 'running'
             ORDER BY created_at_ms ASC, receipt_id ASC",
            "idx_unified_intake_non_terminal",
            true,
        ),
        (
            "expired_leases",
            "SELECT receipt_id FROM unified_intake
             WHERE status IN ('claimed', 'running') AND lease_until_ms <= 60000
             ORDER BY lease_until_ms ASC",
            "idx_unified_intake_active_lease",
            true,
        ),
        (
            "stop_scope_scan",
            "SELECT receipt_id FROM unified_intake
             WHERE root_session_id = 'root-1'
               AND scope_key = 'scope-1'
               AND stop_epoch < 2
               AND status IN ('prepared', 'queued', 'claimed', 'running')",
            "idx_unified_intake_scope_status",
            false,
        ),
        (
            "revision_invalidation",
            "SELECT receipt_id FROM unified_intake
             WHERE board_task_id = 'board-1'
               AND goal_rev < 2
               AND status IN ('prepared', 'queued', 'claimed', 'running')",
            "idx_unified_intake_board_task",
            false,
        ),
        (
            "unresolved_external_ops",
            "SELECT op_key FROM external_op_intents
             WHERE state IN ('intent', 'unknown')
             ORDER BY updated_at_ms ASC",
            "idx_external_op_intents_unresolved",
            false,
        ),
    ];

    for (name, sql, expected_index, forbid_temp_btree) in checks {
        let plan = explain_plan(&conn, sql);
        eprintln!("EXPLAIN[{name}]: {plan}");
        assert!(
            plan.contains(expected_index),
            "{name} expected index {expected_index}, got: {plan}"
        );
        assert!(
            !plan.contains("SCAN unified_intake")
                && !plan.contains("SCAN session_control_state")
                && !plan.contains("SCAN c"),
            "{name} must not full-scan unified_intake or session_control_state: {plan}"
        );
        if forbid_temp_btree {
            assert!(
                !plan.contains("TEMP B-TREE"),
                "{name} must avoid TEMP B-TREE sort: {plan}"
            );
        }
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((p / 100.0) * ((sorted.len() - 1) as f64)).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
fn normal_disk_durable_accept_and_store_bench_meets_p95_budget() {
    let dir = ScratchDir::new("bench-full");
    let db = dir.path("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::new("boot-bench").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open")
    .with_intake_clock(|| 0);
    assert_eq!(
        store.verify_runtime_pragmas().expect("pragmas").synchronous,
        2,
        "benchmark must measure WAL + synchronous=FULL (2)"
    );
    let (lease, _) = store.acquire_execution_authority().expect("lease");

    // Warmup (excluded from measured rounds).
    for w in 0..10_i64 {
        store
            .accept_intake(
                &lease,
                &IntakeDraft {
                    receipt_id: ReceiptId::new(format!("warmup-{w}"))
                        .expect("id"),
                    kind: IntakeKind::UserInput,
                    root_session_id: "root-bench".to_owned(),
                    scope_key: "scope-warmup".to_owned(),
                    request_key: format!("warmup-{w}"),
                    payload_body: "w".repeat(512),
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    session_id: None,
                    initial_status: IntakeStatus::Queued,
                    available_at_ms: 1_000 + w,
                    now_ms: 1_000 + w,
                },
            )
            .expect("warmup");
    }

    // 3 measured rounds of durable accept (512B + 8KiB), 60 samples per round = 180 samples each.
    let mut accept_512_ms = Vec::new();
    let mut accept_8k_ms = Vec::new();
    let payload_512 = "a".repeat(512);
    let payload_8k = "b".repeat(8 * 1024);

    for round in 0..3_usize {
        for i in 0..60_usize {
            let t0 = Instant::now();
            store
                .accept_intake(
                    &lease,
                    &IntakeDraft {
                        receipt_id: ReceiptId::new(format!("r{round}-512-{i}"))
                            .expect("id"),
                        kind: IntakeKind::UserInput,
                        root_session_id: "root-bench".to_owned(),
                        scope_key: format!("scope-512-{round}"),
                        request_key: format!("req-512-{round}-{i}"),
                        payload_body: payload_512.clone(),
                        board_task_id: None,
                        assignment_id: None,
                        operation_key: None,
                        goal_rev: 1,
                        priority: 0,
                        session_id: None,
                        initial_status: IntakeStatus::Queued,
                        available_at_ms: 2_000,
                        now_ms: 2_000,
                    },
                )
                .expect("accept 512B");
            accept_512_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        for i in 0..60_usize {
            let t0 = Instant::now();
            let accepted = store
                .accept_intake(
                    &lease,
                    &IntakeDraft {
                        receipt_id: ReceiptId::new(format!("r{round}-8k-{i}"))
                            .expect("id"),
                        kind: IntakeKind::Work,
                        root_session_id: "root-bench".to_owned(),
                        scope_key: format!("scope-8k-{round}"),
                        request_key: format!("req-8k-{round}-{i}"),
                        payload_body: payload_8k.clone(),
                        board_task_id: None,
                        assignment_id: None,
                        operation_key: None,
                        goal_rev: 1,
                        priority: 0,
                        session_id: None,
                        initial_status: IntakeStatus::Queued,
                        available_at_ms: 3_000,
                        now_ms: 3_000,
                    },
                )
                .expect("accept 8KiB");
            accept_8k_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            // Outside the measured window, legally claim and settle each 8KiB
            // Work receipt so queued Work stays within the bounded capacity.
            let AcceptOutcome::Accepted(record) = accepted else {
                panic!("expected fresh accepted 8KiB work receipt");
            };
            let IntakeClaimOutcome::Claimed(issued) = store
                .claim_intake(
                    &lease,
                    &IntakeClaimRequest {
                        receipt_id: record.receipt_id.clone(),
                        submission_id: Some(format!("sub-8k-r{round}-{i}")),
                        slot: Some(WorkSlotId::new(0).expect("slot")),
                        session_id: Some(
                            SessionId::new("sess-bench-8k").expect("sid"),
                        ),
                        lease_until_ms: 30_000,
                        now_ms: 3_010,
                    },
                )
                .expect("claim 8KiB work")
            else {
                panic!("claim 8KiB work failed");
            };
            let att = issued.attempt_id.expect("issued attempt");
            let settled = store
                .settle_intake(
                    &lease,
                    &IntakeSettleRequest {
                        receipt_id: record.receipt_id,
                        attempt_id: att,
                        goal_rev: 1,
                        auth_epoch: 1,
                        stop_epoch: 0,
                        terminal_status: IntakeStatus::Completed,
                        delivery_path: None,
                        delivery_sha256: None,
                        error_summary: None,
                        followup_key: None,
                        now_ms: 3_020,
                    },
                )
                .expect("settle 8KiB work");
            assert_eq!(settled.status, IntakeStatus::Completed);
        }
    }

    // Store lifecycle including simulated confirmation for the 201-item batch (3 rounds x 17 works x 8KiB + 3 rounds x 201 accepts x 8KiB).
    let mut batch_17_8k_totals = Vec::new();
    let mut batch_201_8k_totals = Vec::new();
    for round in 0..3_usize {
        let t17 = Instant::now();
        for i in 0..17_usize {
            let rid = ReceiptId::new(format!("b17-r{round}-{i}")).expect("id");
            store
                .accept_intake(
                    &lease,
                    &IntakeDraft {
                        receipt_id: rid.clone(),
                        kind: IntakeKind::Work,
                        root_session_id: "root-b17".to_owned(),
                        scope_key: format!("b17-{round}"),
                        request_key: format!("b17-{round}-{i}"),
                        payload_body: payload_8k.clone(),
                        board_task_id: None,
                        assignment_id: None,
                        operation_key: None,
                        goal_rev: 1,
                        priority: 0,
                        session_id: None,
                        initial_status: IntakeStatus::Queued,
                        available_at_ms: 10_000,
                        now_ms: 10_000,
                    },
                )
                .expect("b17 accept");
            let IntakeClaimOutcome::Claimed(issued) = store
                .claim_intake(
                    &lease,
                    &IntakeClaimRequest {
                        receipt_id: rid.clone(),
                        submission_id: Some(format!("sub-{i}")),
                        slot: Some(WorkSlotId::new(0).expect("slot")),
                        session_id: Some(
                            SessionId::new("sess-b17").expect("sid"),
                        ),
                        lease_until_ms: 30_000,
                        now_ms: 10_010,
                    },
                )
                .expect("b17 claim")
            else {
                panic!("claim failed");
            };
            let att = issued.attempt_id.expect("issued attempt");
            store
                .settle_intake(
                    &lease,
                    &IntakeSettleRequest {
                        receipt_id: rid,
                        attempt_id: att,
                        goal_rev: 1,
                        auth_epoch: 1,
                        stop_epoch: 0,
                        terminal_status: IntakeStatus::Completed,
                        delivery_path: None,
                        delivery_sha256: None,
                        error_summary: None,
                        followup_key: Some(format!("fk-b17-{round}-{i}")),
                        now_ms: 10_020,
                    },
                )
                .expect("b17 settle");
        }
        batch_17_8k_totals.push(t17.elapsed().as_secs_f64() * 1000.0);

        let t201 = Instant::now();
        for i in 0..201_usize {
            let rid = ReceiptId::new(format!("b201-r{round}-{i}")).expect("id");
            store
                .accept_intake(
                    &lease,
                    &IntakeDraft {
                        receipt_id: rid.clone(),
                        kind: IntakeKind::Work,
                        root_session_id: "root-b201".to_owned(),
                        scope_key: format!("b201-{round}"),
                        request_key: format!("b201-{round}-{i}"),
                        payload_body: payload_8k.clone(),
                        board_task_id: None,
                        assignment_id: None,
                        operation_key: None,
                        goal_rev: 1,
                        priority: 0,
                        session_id: None,
                        initial_status: IntakeStatus::Queued,
                        available_at_ms: 20_000,
                        now_ms: 20_000,
                    },
                )
                .expect("b201 accept");
            let IntakeClaimOutcome::Claimed(issued) = store
                .claim_intake(
                    &lease,
                    &IntakeClaimRequest {
                        receipt_id: rid.clone(),
                        submission_id: Some(format!("sub-{i}")),
                        slot: Some(WorkSlotId::new(0).expect("slot")),
                        session_id: Some(
                            SessionId::new("sess-b201").expect("sid"),
                        ),
                        lease_until_ms: 40_000,
                        now_ms: 20_010,
                    },
                )
                .expect("b201 claim")
            else {
                panic!("expected claim");
            };
            let att = issued.attempt_id.expect("issued attempt");
            let op =
                OperationKey::new(format!("op-b201-{round}-{i}")).expect("op");
            store
                .record_external_op_intent(
                    &lease,
                    &ExternalOpIntentDraft {
                        op_key: op.clone(),
                        receipt_id: rid.clone(),
                        assignment_id: None,
                        attempt_id: att.clone(),
                        action_kind: "write".to_owned(),
                        target_summary: "doc".to_owned(),
                        args_digest: ContentDigest::from_bytes(b"args"),
                        now_ms: 20_015,
                    },
                )
                .expect("b201 op");
            store
                .settle_external_op(
                    &lease,
                    &ExternalOpSettleRequest {
                        op_key: op,
                        receipt_id: rid.clone(),
                        attempt_id: att.clone(),
                        state: ExternalOpState::Succeeded,
                        remote_id: Some(format!("ack-{round}-{i}")),
                        reconciliation_evidence: None,
                        reconciliation_proof: None,
                        now_ms: 20_018,
                    },
                )
                .expect("b201 simulated acknowledgement");
            store
                .settle_intake(
                    &lease,
                    &IntakeSettleRequest {
                        receipt_id: rid,
                        attempt_id: att,
                        goal_rev: 1,
                        auth_epoch: 1,
                        stop_epoch: 0,
                        terminal_status: IntakeStatus::Completed,
                        delivery_path: None,
                        delivery_sha256: None,
                        error_summary: None,
                        followup_key: Some(format!("fk-b201-{round}-{i}")),
                        now_ms: 20_020,
                    },
                )
                .expect("b201 settle");
        }
        batch_201_8k_totals.push(t201.elapsed().as_secs_f64() * 1000.0);
    }

    let mut s512 = accept_512_ms.clone();
    s512.sort_by(f64::total_cmp);
    let mut s8k = accept_8k_ms.clone();
    s8k.sort_by(f64::total_cmp);

    let p50_512 = percentile(&s512, 50.0);
    let p95_512 = percentile(&s512, 95.0);
    let max_512 = s512.last().copied().unwrap_or(0.0);

    let p50_8k = percentile(&s8k, 50.0);
    let p95_8k = percentile(&s8k, 95.0);
    let max_8k = s8k.last().copied().unwrap_or(0.0);

    let summary = serde_json::json!({
        "pragmas": { "journal_mode": "wal", "synchronous": "FULL(2)" },
        "rounds": 3,
        "accept_512b": {
            "samples": s512.len(),
            "success_rate": 1.0,
            "p50_ms": p50_512,
            "p95_ms": p95_512,
            "max_ms": max_512,
            "p99_note": "omitted (samples < 1000)",
            "raw_ms": accept_512_ms,
        },
        "accept_8kib": {
            "samples": s8k.len(),
            "success_rate": 1.0,
            "p50_ms": p50_8k,
            "p95_ms": p95_8k,
            "max_ms": max_8k,
            "p99_note": "omitted (samples < 1000)",
            "raw_ms": accept_8k_ms,
        },
        "store_lifecycle_17x8kib_3tx_per_item_ms": batch_17_8k_totals,
        "store_lifecycle_201x8kib_5tx_per_item_ms": batch_201_8k_totals,
    });
    eprintln!(
        "PR1_PERF_SUMMARY: 512B(n={}) P50={:.2}ms P95={:.2}ms Max={:.2}ms | 8KiB(n={}) P50={:.2}ms P95={:.2}ms Max={:.2}ms | 17x8KiB={:?} | 201x8KiB={:?}",
        s512.len(),
        p50_512,
        p95_512,
        max_512,
        s8k.len(),
        p50_8k,
        p95_8k,
        max_8k,
        batch_17_8k_totals,
        batch_201_8k_totals,
    );

    if let Ok(out_path) = std::env::var("FLOWY_PR1_PERF_OUT") {
        let p = PathBuf::from(out_path);
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&p, serde_json::to_string_pretty(&summary).expect("json"))
            .expect("write perf json");
    }

    assert!(
        p95_512 <= 100.0,
        "512B durable accept P95 {p95_512:.2}ms exceeded 100ms budget"
    );
    assert!(
        p95_8k <= 100.0,
        "8KiB durable accept P95 {p95_8k:.2}ms exceeded 100ms budget"
    );
    lease.mark_clean_exit(&store).expect("clean exit");
}
