//! Black-box contract and concurrency integration tests for `flowy-agent-store`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};

use flowy_agent_store::{
    ActionReversibility, ApprovalTicketStatus, BootId, CheckOutcome,
    ContentDigest, DEFAULT_MAX_QUEUED_WORK, DEFAULT_ROLLBACK_RESERVE_BYTES,
    DEFAULT_TOTAL_QUOTA_BYTES, HostImmutableConfig, MAX_WAL_ENTRIES_PER_TASK,
    MutationWalEntry, NamedCheckOutcome, QuotaReservationKind,
    ReportStaleReason, RunId, RuntimeStore, SQLITE_BUSY_TIMEOUT_MS, SessionId,
    SessionJsonlLog, StoreError, TaskId, TaskResourceKind, TaskScopeId,
    TaskScopeRecord, TicketId, VerifyReportRecord, VolumeFileId,
    WalIntentState, WalSeq, WorkQueueItem, WorkQueueStatus, WorkSlotId,
};
use flowy_core::monotonic_clock::FakeMonotonicClock;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

struct ScratchDir(PathBuf);

#[expect(clippy::expect_used, reason = "integration test helper")]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-agent-store-it-{tag}-{}-{}",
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
fn queued_item(
    task_id: &str,
    session_id: &str,
    priority: i32,
    ts: i64,
) -> WorkQueueItem {
    WorkQueueItem {
        task_id: TaskId::new(task_id).expect("valid task id"),
        session_id: SessionId::new(session_id).expect("valid session id"),
        task_scope_id: None,
        status: WorkQueueStatus::Queued,
        priority,
        assigned_slot: None,
        payload_json: r#"{"kind":"test"}"#.to_owned(),
        created_at_ms: ts,
        updated_at_ms: ts,
    }
}

#[test]
fn file_backed_pragmas_and_passive_checkpoint_hold() {
    let dir = ScratchDir::new("pragmas");
    let db_path = dir.path("runtime.sqlite3");
    let store = RuntimeStore::open(
        &db_path,
        BootId::new("boot-pragmas").expect("valid boot"),
        HostImmutableConfig::default(),
    )
    .expect("open file-backed runtime store");

    let pragmas = store.verify_runtime_pragmas().expect("read pragmas");
    assert_eq!(pragmas.journal_mode, "wal");
    assert_eq!(pragmas.mmap_size, 0);
    assert_eq!(pragmas.busy_timeout_ms, i64::from(SQLITE_BUSY_TIMEOUT_MS));
    assert!(pragmas.foreign_keys);
    assert_eq!(pragmas.synchronous, 1);

    let skipped = store
        .checkpoint_passive_if_needed(1_000)
        .expect("check passive threshold");
    assert!(!skipped.executed);

    let forced = store
        .checkpoint_passive_if_needed(0)
        .expect("run immediate passive checkpoint");
    assert!(forced.executed);
    assert!(!forced.busy);

    // In-memory store skips WAL checkpoint cleanly.
    let mem = RuntimeStore::open_in_memory(
        BootId::new("boot-mem").expect("valid"),
        HostImmutableConfig::default(),
    )
    .expect("open in-memory");
    assert!(
        !mem.checkpoint_passive_if_needed(0)
            .expect("in-memory checkpoint")
            .executed
    );
}

#[test]
fn concurrent_router_and_four_work_connections_have_zero_sqlite_busy() {
    let dir = ScratchDir::new("concurrency");
    let db_path = Arc::new(dir.path("shared.sqlite3"));
    let boot = BootId::new("boot-conc").expect("valid boot");

    // Initialize schema once before spawning competing file-backed connections.
    let init_store = RuntimeStore::open(
        db_path.as_ref(),
        boot.clone(),
        HostImmutableConfig::default(),
    )
    .expect("init shared store");
    drop(init_store);

    let total_tasks = 48_usize;
    let busy_errors = Arc::new(AtomicUsize::new(0));
    let completed_tasks = Arc::new(AtomicUsize::new(0));

    let router_db = Arc::clone(&db_path);
    let router_boot = boot.clone();
    let router_busy = Arc::clone(&busy_errors);
    let router = thread::spawn(move || {
        let store = RuntimeStore::open(
            router_db.as_ref(),
            router_boot,
            HostImmutableConfig::default(),
        )
        .expect("router open");
        let mut submitted = 0_usize;
        while submitted < total_tasks {
            let item = queued_item(
                &format!("task-{submitted:03}"),
                "sess-router",
                i32::try_from(submitted % 3).unwrap_or(0),
                1_000 + i64::try_from(submitted).unwrap_or(0),
            );
            match store.with_short_write_tx(|tx| tx.enqueue_work(&item)) {
                Ok(()) => submitted += 1,
                Err(StoreError::QueueFull { .. }) => thread::yield_now(),
                Err(StoreError::BusyTimeout) => {
                    router_busy.fetch_add(1, Ordering::SeqCst);
                }
                Err(other) => {
                    panic!("unexpected router enqueue error: {other}")
                }
            }
        }
    });

    let mut workers = Vec::new();
    for slot_idx in 0_u8..4 {
        let work_db = Arc::clone(&db_path);
        let work_boot = boot.clone();
        let work_busy = Arc::clone(&busy_errors);
        let done_counter = Arc::clone(&completed_tasks);
        workers.push(thread::spawn(move || {
            let store = RuntimeStore::open(
                work_db.as_ref(),
                work_boot,
                HostImmutableConfig::default(),
            )
            .expect("worker open");
            let slot = WorkSlotId::new(slot_idx).expect("valid slot");
            while done_counter.load(Ordering::SeqCst) < total_tasks {
                let claimed = store.with_short_write_tx(|tx| {
                    tx.claim_next_queued_work(slot, 2_000)
                });
                match claimed {
                    Ok(Some(item)) => {
                        let wal = MutationWalEntry {
                            task_id: item.task_id.clone(),
                            wal_seq: WalSeq::new(1),
                            target_path: format!("doc-{}.md", item.task_id),
                            before_sha256: Some(ContentDigest::from_bytes(
                                b"before",
                            )),
                            after_sha256: Some(ContentDigest::from_bytes(
                                b"after",
                            )),
                            intent_state: WalIntentState::Committed,
                            volume_file_id: Some(VolumeFileId::new(
                                1,
                                u128::from(slot_idx) + 10,
                            )),
                            recorded_at_ms: 2_100,
                        };
                        match store.with_short_write_tx(|tx| {
                            tx.append_mutation_wal(&wal)?;
                            tx.update_work_status(
                                &item.task_id,
                                WorkQueueStatus::Completed,
                                2_200,
                            )?;
                            Ok(())
                        }) {
                            Ok(()) => {
                                done_counter.fetch_add(1, Ordering::SeqCst);
                            }
                            Err(StoreError::BusyTimeout) => {
                                work_busy.fetch_add(1, Ordering::SeqCst);
                            }
                            Err(other) => panic!(
                                "unexpected worker commit error: {other}"
                            ),
                        }
                    }
                    Ok(None) => thread::yield_now(),
                    Err(StoreError::BusyTimeout) => {
                        work_busy.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(other) => {
                        panic!("unexpected worker claim error: {other}")
                    }
                }
            }
        }));
    }

    router.join().expect("router thread");
    for handle in workers {
        handle.join().expect("worker thread");
    }

    assert_eq!(busy_errors.load(Ordering::SeqCst), 0);
    assert_eq!(completed_tasks.load(Ordering::SeqCst), total_tasks);

    let verify_store = RuntimeStore::open(
        db_path.as_ref(),
        boot,
        HostImmutableConfig::default(),
    )
    .expect("reopen verify");
    assert_eq!(verify_store.pending_work_count().expect("count"), 0);
    let first_wal = verify_store
        .list_mutation_wal(&TaskId::new("task-000").expect("valid"))
        .expect("list wal");
    assert_eq!(first_wal.len(), 1);
    assert_eq!(first_wal[0].wal_seq, WalSeq::new(1));
}

#[test]
fn bounded_work_queue_enforces_16_item_cap_and_scope_roundtrip() {
    let store = RuntimeStore::open_in_memory(
        BootId::new("boot-queue").expect("valid"),
        HostImmutableConfig::default(),
    )
    .expect("open in-memory");

    for idx in 0..DEFAULT_MAX_QUEUED_WORK {
        let item = queued_item(
            &format!("q-{idx:02}"),
            "sess-1",
            1,
            i64::try_from(idx).unwrap_or(0),
        );
        store
            .with_short_write_tx(|tx| tx.enqueue_work(&item))
            .expect("enqueue within cap");
    }
    assert_eq!(
        store.pending_work_count().expect("count"),
        DEFAULT_MAX_QUEUED_WORK
    );

    let overflow = queued_item("q-overflow", "sess-1", 1, 999);
    let err = store
        .with_short_write_tx(|tx| tx.enqueue_work(&overflow))
        .expect_err("17th queued item must fail closed");
    assert!(matches!(
        err,
        StoreError::QueueFull {
            limit: DEFAULT_MAX_QUEUED_WORK
        }
    ));

    let slot0 = WorkSlotId::new(0).expect("slot 0");
    let claimed = store
        .with_short_write_tx(|tx| tx.claim_next_queued_work(slot0, 5_000))
        .expect("claim")
        .expect("one item available");
    assert_eq!(claimed.status, WorkQueueStatus::Running);
    assert_eq!(claimed.assigned_slot, Some(slot0));

    // Double-booking an already running slot must return None rather than assign a second task.
    let double_book = store
        .with_short_write_tx(|tx| tx.claim_next_queued_work(slot0, 5_001))
        .expect("busy slot check");
    assert!(double_book.is_none());

    // Freeing one queued slot admits the 17th item immediately.
    store
        .with_short_write_tx(|tx| tx.enqueue_work(&overflow))
        .expect("enqueue succeeds after slot claimed");

    // Queue is full again (16 queued); requeueing the running task must fail closed with QueueFull.
    let requeue_err = store
        .with_short_write_tx(|tx| {
            tx.update_work_status(
                &claimed.task_id,
                WorkQueueStatus::Queued,
                5_002,
            )
        })
        .expect_err("requeue past 16 cap must fail closed");
    assert!(matches!(
        requeue_err,
        StoreError::QueueFull {
            limit: DEFAULT_MAX_QUEUED_WORK
        }
    ));

    // Direct status transition to Running without claim_next_queued_work is rejected.
    let direct_running_err = store
        .with_short_write_tx(|tx| {
            tx.update_work_status(
                &overflow.task_id,
                WorkQueueStatus::Running,
                5_003,
            )
        })
        .expect_err("direct transition to running must fail closed");
    assert!(matches!(
        direct_running_err,
        StoreError::InvalidIdentifier { .. }
    ));

    // Enqueueing with pre-assigned slot is rejected.
    let mut bad_item = queued_item("q-bad-slot", "sess-1", 1, 5_004);
    bad_item.assigned_slot = Some(slot0);
    assert!(matches!(
        store.with_short_write_tx(|tx| tx.enqueue_work(&bad_item)),
        Err(StoreError::InvalidIdentifier { .. })
    ));

    let scope = TaskScopeRecord {
        scope_id: TaskScopeId::new("scope-1").expect("valid"),
        task_id: overflow.task_id,
        resource_kind: TaskResourceKind::Fs,
        root_locator: "/workspace/project".to_owned(),
        members_json: r#"["report.docx"]"#.to_owned(),
        created_at_ms: 5_001,
    };
    store
        .with_short_write_tx(|tx| tx.register_task_scope(&scope))
        .expect("register scope");
    assert_eq!(
        store.get_task_scope(&scope.scope_id).expect("read scope"),
        Some(scope)
    );
}

#[test]
fn monotonic_ticket_ttl_and_restart_invalidation_fail_closed() {
    let dir = ScratchDir::new("tickets");
    let db_path = dir.path("tickets.sqlite3");
    let clock = FakeMonotonicClock::new(10_000);

    let boot1 = BootId::new("boot-1").expect("valid");
    let store1 =
        RuntimeStore::open(&db_path, boot1, HostImmutableConfig::default())
            .expect("open boot-1");

    let tkt_consume = TicketId::new("tkt-consume").expect("valid");
    let tkt_expire = TicketId::new("tkt-expire").expect("valid");
    let tkt_restart = TicketId::new("tkt-restart").expect("valid");
    let task = TaskId::new("task-approval").expect("valid");

    store1
        .with_short_write_tx(|tx| {
            tx.issue_approval_ticket(
                tkt_consume.clone(),
                task.clone(),
                "delete_file",
                ActionReversibility::IrreversibleLocal,
                &clock,
                Duration::from_secs(30),
            )?;
            tx.issue_approval_ticket(
                tkt_expire.clone(),
                task.clone(),
                "send_webhook",
                ActionReversibility::ExternalSideEffect,
                &clock,
                Duration::from_secs(30),
            )?;
            tx.issue_approval_ticket(
                tkt_restart.clone(),
                task.clone(),
                "bulk_delete",
                ActionReversibility::IrreversibleLocal,
                &clock,
                Duration::from_secs(300),
            )?;
            Ok(())
        })
        .expect("issue tickets");

    // Excessive or zero approval TTL must be rejected by host policy.
    let too_long_err = store1
        .with_short_write_tx(|tx| {
            tx.issue_approval_ticket(
                TicketId::new("tkt-too-long").expect("valid"),
                task.clone(),
                "delete_file",
                ActionReversibility::IrreversibleLocal,
                &clock,
                Duration::from_secs(301),
            )
        })
        .expect_err("ttl beyond policy cap must fail");
    assert!(matches!(too_long_err, StoreError::InvalidIdentifier { .. }));

    // Simulate a 1-hour wall-clock jump while monotonic time advances only 10 seconds:
    // ticket MUST remain valid (zero false expiration).
    let _simulated_wall_jump = SystemTime::now() + Duration::from_hours(1);
    clock.advance(Duration::from_secs(10));

    let consumed = store1
        .consume_approval_ticket(&tkt_consume, &clock)
        .expect("valid ticket consumes once");
    assert_eq!(consumed.status, ApprovalTicketStatus::Consumed);

    // Replaying an already consumed ticket fails closed.
    let replay_err = store1
        .consume_approval_ticket(&tkt_consume, &clock)
        .expect_err("replay must fail");
    assert!(matches!(replay_err, StoreError::TicketConsumed { .. }));

    // A backward/reset monotonic clock (`now < issued`) must fail closed and persist Expired.
    let tkt_backward = TicketId::new("tkt-backward").expect("valid");
    store1
        .with_short_write_tx(|tx| {
            tx.issue_approval_ticket(
                tkt_backward.clone(),
                task,
                "delete_file",
                ActionReversibility::IrreversibleLocal,
                &clock,
                Duration::from_secs(60),
            )
        })
        .expect("issue backward-clock ticket");
    let reset_clock = FakeMonotonicClock::new(0);
    let backward_err = store1
        .consume_approval_ticket(&tkt_backward, &reset_clock)
        .expect_err("reset monotonic clock must never consume ticket");
    assert!(matches!(backward_err, StoreError::TicketExpired { .. }));
    assert_eq!(
        store1
            .get_approval_ticket(&tkt_backward)
            .expect("query backward")
            .expect("exists")
            .status,
        ApprovalTicketStatus::Expired
    );

    // Advancing monotonic clock past 30s expires `tkt_expire` AND commits Expired to SQLite.
    clock.advance(Duration::from_secs(25));
    let expired_err = store1
        .consume_approval_ticket(&tkt_expire, &clock)
        .expect_err("expired ticket must fail");
    assert!(matches!(expired_err, StoreError::TicketExpired { .. }));
    assert_eq!(
        store1
            .get_approval_ticket(&tkt_expire)
            .expect("query expired")
            .expect("exists")
            .status,
        ApprovalTicketStatus::Expired
    );

    drop(store1);

    // Reopening under a new boot epoch automatically invalidates lingering pending tickets.
    let boot2 = BootId::new("boot-2").expect("valid");
    let store2 =
        RuntimeStore::open(&db_path, boot2, HostImmutableConfig::default())
            .expect("open boot-2");
    let reloaded = store2
        .get_approval_ticket(&tkt_restart)
        .expect("query ticket")
        .expect("ticket exists");
    assert_eq!(reloaded.status, ApprovalTicketStatus::InvalidatedRestart);

    let restart_err = store2
        .consume_approval_ticket(&tkt_restart, &clock)
        .expect_err("pre-restart ticket must fail closed");
    assert!(matches!(
        restart_err,
        StoreError::TicketInvalidatedByRestart { .. }
    ));
}

#[test]
fn wal_cap_verify_invalidation_quota_isolation_and_schema_guard() {
    let dir = ScratchDir::new("wal-quota-schema");
    let db_path = dir.path("guard.sqlite3");
    let store = RuntimeStore::open(
        &db_path,
        BootId::new("boot-guard").expect("valid"),
        HostImmutableConfig::default(),
    )
    .expect("open store");

    let task = TaskId::new("task-wal").expect("valid");
    let run = RunId::new("run-verify-1").expect("valid");
    let digest_v1 = ContentDigest::from_bytes(b"artifact-v1");

    let entry1 = MutationWalEntry {
        task_id: task.clone(),
        wal_seq: WalSeq::new(1),
        target_path: "deck.pptx".to_owned(),
        before_sha256: None,
        after_sha256: Some(digest_v1),
        intent_state: WalIntentState::Committed,
        volume_file_id: None,
        recorded_at_ms: 100,
    };
    let report = VerifyReportRecord {
        run_id: run.clone(),
        task_id: task,
        artifact_sha256: digest_v1,
        wal_seq: WalSeq::new(1),
        outcomes: vec![NamedCheckOutcome {
            check_name: "pptx_xml".to_owned(),
            outcome: CheckOutcome::Pass,
        }],
        stale_reason: None,
    };
    store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&entry1)?;
            tx.save_verify_report(&report, 101)?;
            Ok(())
        })
        .expect("save wal 1 and verify report");

    let fresh = store
        .get_verify_report(&run)
        .expect("query")
        .expect("exists");
    assert!(fresh.is_fully_passed());

    // Appending WAL seq 2 automatically invalidates earlier report at seq 1.
    let entry2 = MutationWalEntry {
        wal_seq: WalSeq::new(2),
        after_sha256: Some(ContentDigest::from_bytes(b"artifact-v2")),
        ..entry1.clone()
    };
    store
        .with_short_write_tx(|tx| tx.append_mutation_wal(&entry2))
        .expect("append wal 2");

    let stale = store
        .get_verify_report(&run)
        .expect("query")
        .expect("exists");
    assert!(!stale.is_fully_passed());
    assert_eq!(
        stale.stale_reason,
        Some(ReportStaleReason::SubsequentWalWrite {
            verified_wal_seq: WalSeq::new(1),
            current_wal_seq: WalSeq::new(2),
        })
    );

    // Write-during-verify race: saving a report for seq 1 after seq 2 already landed
    // MUST automatically persist stale rather than green.
    let lagged_run = RunId::new("run-verify-lagged").expect("valid");
    let lagged_report = VerifyReportRecord {
        run_id: lagged_run.clone(),
        ..report.clone()
    };
    let persisted_lagged = store
        .with_short_write_tx(|tx| tx.save_verify_report(&lagged_report, 102))
        .expect("save lagged report");
    assert!(!persisted_lagged.is_fully_passed());
    assert_eq!(
        persisted_lagged.stale_reason,
        Some(ReportStaleReason::SubsequentWalWrite {
            verified_wal_seq: WalSeq::new(1),
            current_wal_seq: WalSeq::new(2),
        })
    );
    assert_eq!(
        store
            .get_verify_report(&lagged_run)
            .expect("query lagged")
            .expect("exists")
            .stale_reason,
        persisted_lagged.stale_reason
    );

    // Forged future wal_seq above mutation_wal MUST fail closed.
    let future_report = VerifyReportRecord {
        run_id: RunId::new("run-verify-future").expect("valid"),
        wal_seq: WalSeq::new(999),
        ..report
    };
    let future_err = store
        .with_short_write_tx(|tx| tx.save_verify_report(&future_report, 103))
        .expect_err("forged future wal_seq must fail closed");
    assert!(matches!(future_err, StoreError::WalSequenceConflict { .. }));

    // Fill WAL up to hard ceiling 256, then assert 257 fails closed.
    store
        .with_short_write_tx(|tx| {
            for seq in 3..=MAX_WAL_ENTRIES_PER_TASK {
                let next = MutationWalEntry {
                    wal_seq: WalSeq::new(seq),
                    ..entry1.clone()
                };
                tx.append_mutation_wal(&next)?;
            }
            Ok(())
        })
        .expect("fill up to 256");

    let cap_err = store
        .with_short_write_tx(|tx| {
            let overflow = MutationWalEntry {
                wal_seq: WalSeq::new(MAX_WAL_ENTRIES_PER_TASK + 1),
                ..entry1
            };
            tx.append_mutation_wal(&overflow)
        })
        .expect_err("257th WAL entry must fail closed");
    assert!(matches!(cap_err, StoreError::WalCapReached { .. }));

    // Quota ledger: filling entire regular budget never eats into rollback_reserve_bytes.
    let regular_cap =
        DEFAULT_TOTAL_QUOTA_BYTES - DEFAULT_ROLLBACK_RESERVE_BYTES;
    store
        .with_short_write_tx(|tx| {
            tx.reserve_quota_bytes(
                QuotaReservationKind::Regular,
                regular_cap,
                200,
            )
        })
        .expect("fill regular quota");
    let regular_err = store
        .with_short_write_tx(|tx| {
            tx.reserve_quota_bytes(QuotaReservationKind::Regular, 1, 201)
        })
        .expect_err("regular quota must not touch rollback reserve");
    assert!(matches!(regular_err, StoreError::QuotaExceeded { .. }));
    store
        .with_short_write_tx(|tx| {
            tx.reserve_quota_bytes(
                QuotaReservationKind::RollbackPinned,
                1024 * 1024,
                202,
            )
        })
        .expect("rollback reserve remains isolated and available");

    drop(store);

    // Forward-compatible newer current_version with min_reader_version == 1 opens cleanly.
    let raw = open_raw_sqlite(&db_path);
    raw.execute(
        "UPDATE schema_meta SET current_version = 2, min_reader_version = 1 WHERE id = 1",
        [],
    )
    .expect("bump current_version only");
    drop(raw);

    let forward_ok = RuntimeStore::open(
        &db_path,
        BootId::new("boot-forward").expect("valid"),
        HostImmutableConfig::default(),
    )
    .expect("forward-compatible DB opens cleanly");
    assert_eq!(forward_ok.schema_metadata().current_version, 2);
    drop(forward_ok);

    // Bumping `min_reader_version` beyond binary support fails closed on open.
    let raw = open_raw_sqlite(&db_path);
    raw.execute(
        "UPDATE schema_meta SET min_reader_version = 99 WHERE id = 1",
        [],
    )
    .expect("bump min_reader_version");
    drop(raw);

    let mismatch = RuntimeStore::open(
        &db_path,
        BootId::new("boot-mismatch").expect("valid"),
        HostImmutableConfig::default(),
    )
    .expect_err("newer min_reader_version must fail closed");
    assert!(matches!(
        mismatch,
        StoreError::SchemaMismatch {
            db_min_reader_version: 99,
            reader_version: 1,
        }
    ));

    // Overflowing `min_reader_version` (`(1 << 32) + 1`) must NOT truncate to 1.
    let raw = open_raw_sqlite(&db_path);
    raw.execute(
        "UPDATE schema_meta SET min_reader_version = ?1 WHERE id = 1",
        [(1_i64 << 32) + 1],
    )
    .expect("set overflowing min_reader_version");
    drop(raw);

    let overflow_mismatch = RuntimeStore::open(
        &db_path,
        BootId::new("boot-overflow").expect("valid"),
        HostImmutableConfig::default(),
    )
    .expect_err("overflowing min_reader_version must fail closed");
    assert!(matches!(
        overflow_mismatch,
        StoreError::SchemaMismatch {
            db_min_reader_version: u32::MAX,
            reader_version: 1,
        }
    ));
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SampleEvent {
    seq: u64,
    body: String,
}

#[test]
fn session_jsonl_recovers_truncated_tail_rejects_mid_corruption_and_prunes_archives()
 {
    let dir = ScratchDir::new("jsonl");
    let log = SessionJsonlLog::new(dir.path("sess-1.jsonl"));

    for seq in 1..=3 {
        log.append_record(&SampleEvent {
            seq,
            body: format!("msg-{seq}"),
        })
        .expect("append valid record");
    }

    // Simulate crash leaving a partial trailing JSON line.
    let mut raw = OpenOptions::new()
        .append(true)
        .open(log.path())
        .expect("open raw log");
    raw.write_all(br#"{"seq":4,"body":"half-written"#)
        .expect("write partial tail");
    drop(raw);

    let recovered = log
        .read_all_recovering_tail::<SampleEvent>()
        .expect("recover partial tail");
    assert_eq!(recovered.records.len(), 3);
    assert_eq!(recovered.records[2].seq, 3);
    assert!(recovered.truncated_tail_bytes > 0);

    // Re-reading after recovery yields 0 truncated bytes and intact prefix.
    let clean = log
        .read_all_recovering_tail::<SampleEvent>()
        .expect("clean read");
    assert_eq!(clean.records, recovered.records);
    assert_eq!(clean.truncated_tail_bytes, 0);

    // Mid-file corruption MUST fail closed rather than silently dropping records.
    let corrupt_log = SessionJsonlLog::new(dir.path("corrupt-mid.jsonl"));
    fs::write(
        corrupt_log.path(),
        "{\"seq\":1,\"body\":\"ok\"}\n{broken-middle-line}\n{\"seq\":3,\"body\":\"after\"}\n",
    )
    .expect("write mid-corrupt fixture");
    let err = corrupt_log
        .read_all_recovering_tail::<SampleEvent>()
        .expect_err("mid-file corruption must fail closed");
    assert!(matches!(
        err,
        StoreError::CorruptedSessionLog { line: 2, .. }
    ));

    // Archive GC removes old `.jsonl` files while sparing non-`.jsonl` files.
    let archive = dir.path("archive");
    fs::create_dir_all(&archive).expect("create archive dir");
    fs::write(archive.join("old.jsonl"), "{}\n").expect("write old jsonl");
    fs::write(archive.join("keep.txt"), "notes").expect("write non-jsonl");

    let future_now = SystemTime::now() + Duration::from_hours(240);
    let pruned = SessionJsonlLog::prune_archived_older_than(
        &archive,
        Duration::from_hours(168),
        future_now,
    )
    .expect("prune archive");
    assert_eq!(pruned, 1);
    assert!(
        !flowy_core::fs::exists(archive.join("old.jsonl")).unwrap_or(false)
    );
    assert!(flowy_core::fs::exists(archive.join("keep.txt")).unwrap_or(false));
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn open_raw_sqlite(path: &std::path::Path) -> Connection {
    let open_path = flowy_core::persistence::windows_extended_path(path);
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture normalizes SQLite path via windows_extended_path"
    )]
    Connection::open(open_path).expect("open raw sqlite")
}

#[test]
fn symlink_destinations_and_dangling_links_fail_closed_across_store_and_jsonl()
{
    let dir = ScratchDir::new("symlinks");
    let missing_target = dir.path("does-not-exist.jsonl");
    let dangling_jsonl = dir.path("dangling.jsonl");

    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&missing_target, &dangling_jsonl);
    #[cfg(windows)]
    let link_res =
        std::os::windows::fs::symlink_file(&missing_target, &dangling_jsonl);

    match link_res {
        Ok(()) => {
            let log = SessionJsonlLog::new(&dangling_jsonl);
            let read_err = log
                .read_all_recovering_tail::<SampleEvent>()
                .expect_err("dangling jsonl symlink must fail closed on read");
            assert!(matches!(read_err, StoreError::Io(_)));

            let append_err = log
                .append_record(&SampleEvent {
                    seq: 1,
                    body: "x".to_owned(),
                })
                .expect_err(
                    "dangling jsonl symlink must fail closed on append",
                );
            assert!(matches!(append_err, StoreError::Io(_)));

            let db_path = dir.path("linked.sqlite3");
            let wal_link = dir.path("linked.sqlite3-wal");
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&missing_target, &wal_link);
            #[cfg(windows)]
            let _ =
                std::os::windows::fs::symlink_file(&missing_target, &wal_link);
            let open_err = RuntimeStore::open(
                &db_path,
                BootId::new("boot-sym").expect("valid"),
                HostImmutableConfig::default(),
            )
            .expect_err("symlink -wal sidecar must fail closed on open");
            assert!(matches!(open_err, StoreError::Io(_)));
        }
        Err(err)
            if err.kind() == std::io::ErrorKind::PermissionDenied
                || err.raw_os_error() == Some(1314) => {}
        Err(err) => panic!("unexpected symlink error: {err}"),
    }
}

#[test]
fn subsequent_wal_write_is_scoped_per_path_and_preserves_unrelated_verify_reports()
 {
    let store = RuntimeStore::open_in_memory(
        BootId::new("boot-per-path-wal").expect("valid boot"),
        HostImmutableConfig::default(),
    )
    .expect("open in-memory store");

    let task = TaskId::new("task-per-path-wal").expect("valid task");
    let deck_digest = ContentDigest::from_bytes(b"pptx-v1");
    let md_digest = ContentDigest::from_bytes(b"# Summary\n");

    let deck_wal_1 = MutationWalEntry {
        task_id: task.clone(),
        wal_seq: WalSeq::new(1),
        target_path: r"D:\workspace\demo_pitch.pptx".to_owned(),
        before_sha256: None,
        after_sha256: Some(deck_digest),
        intent_state: WalIntentState::Committed,
        volume_file_id: None,
        recorded_at_ms: 100,
    };
    let deck_run = RunId::new("run-deck-fresh").expect("valid run");
    let deck_report = VerifyReportRecord {
        run_id: deck_run.clone(),
        task_id: task.clone(),
        artifact_sha256: deck_digest,
        wal_seq: WalSeq::new(1),
        outcomes: vec![NamedCheckOutcome {
            check_name: "pptx_xml".to_owned(),
            outcome: CheckOutcome::Pass,
        }],
        stale_reason: None,
    };
    store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&deck_wal_1)?;
            tx.save_verify_report(&deck_report, 101)?;
            Ok(())
        })
        .expect("append deck wal 1 and save report");

    // Writing an unrelated sibling file MUST NOT invalidate the verified deck.
    let sibling_wal_2 = MutationWalEntry {
        task_id: task,
        wal_seq: WalSeq::new(2),
        target_path: r"D:\workspace\summary.md".to_owned(),
        before_sha256: None,
        after_sha256: Some(md_digest),
        intent_state: WalIntentState::Committed,
        volume_file_id: None,
        recorded_at_ms: 102,
    };
    store
        .with_short_write_tx(|tx| tx.append_mutation_wal(&sibling_wal_2))
        .expect("append sibling summary.md wal 2");

    let still_fresh = store
        .get_verify_report(&deck_run)
        .expect("query deck report")
        .expect("deck report exists");
    assert!(
        still_fresh.is_fully_passed() && still_fresh.stale_reason.is_none(),
        "sibling write must not invalidate verified deck: {still_fresh:?}"
    );

    // Persisting a deck report bound to seq 1 after sibling seq 2 stays fresh.
    let late_deck_run = RunId::new("run-deck-late-ok").expect("valid run");
    let late_deck_report = VerifyReportRecord {
        run_id: late_deck_run.clone(),
        ..deck_report
    };
    let persisted_late = store
        .with_short_write_tx(|tx| tx.save_verify_report(&late_deck_report, 103))
        .expect("save late deck report");
    assert!(
        persisted_late.is_fully_passed()
            && persisted_late.stale_reason.is_none(),
        "saving deck report after unrelated sibling write must stay fresh: {persisted_late:?}"
    );

    // Mutating the deck itself (seq 3) MUST immediately mark both deck reports stale.
    let deck_wal_3 = MutationWalEntry {
        wal_seq: WalSeq::new(3),
        before_sha256: Some(deck_digest),
        after_sha256: Some(ContentDigest::from_bytes(b"pptx-v2")),
        recorded_at_ms: 104,
        ..deck_wal_1
    };
    store
        .with_short_write_tx(|tx| tx.append_mutation_wal(&deck_wal_3))
        .expect("append same-path deck wal 3");

    for run_id in [&deck_run, &late_deck_run] {
        let stale = store
            .get_verify_report(run_id)
            .expect("query stale deck")
            .expect("exists");
        assert_eq!(
            stale.stale_reason,
            Some(ReportStaleReason::SubsequentWalWrite {
                verified_wal_seq: WalSeq::new(1),
                current_wal_seq: WalSeq::new(3),
            })
        );
    }
}

#[test]
fn short_write_tx_auto_triggers_passive_checkpoint_at_default_threshold() {
    let dir = ScratchDir::new("auto-checkpoint");
    let db_path = dir.path("runtime.sqlite3");
    let store = RuntimeStore::open(
        &db_path,
        BootId::new("boot-auto-ckpt").expect("valid boot"),
        HostImmutableConfig::default(),
    )
    .expect("open file-backed runtime store");

    // `RuntimeStore::open` performs 1 short write tx (`invalidate_pre_restart_tickets`).
    // Run the remaining `DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES - 1` short write
    // commits so commit #1000 triggers `checkpoint_passive_if_needed` automatically.
    let threshold = flowy_agent_store::DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES;
    for i in 1..threshold {
        let tid = TaskId::new(format!("task-ckpt-{i}")).expect("valid task");
        let item =
            queued_item(tid.as_str(), "sess-ckpt", 0, 1_000 + i64::from(i));
        store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&item)?;
                tx.update_work_status(
                    &tid,
                    WorkQueueStatus::Completed,
                    2_000 + i64::from(i),
                )?;
                Ok(())
            })
            .expect("commit short tx");
    }

    // Because commit #1000 already ran passive checkpoint and reset `tx_since_checkpoint`
    // to 0, an immediate follow-up threshold check sees 0 pending commits and skips.
    let follow_up = store
        .checkpoint_passive_if_needed(threshold)
        .expect("follow-up passive checkpoint check");
    assert!(
        !follow_up.executed,
        "expected threshold auto-checkpoint to have reset tx_since_checkpoint: {follow_up:?}"
    );
}

#[test]
fn non_wal_verify_report_stays_fresh_across_sibling_writes_and_stales_on_self_write()
 {
    let dir = ScratchDir::new("non-wal-path-scoped");
    let store = RuntimeStore::open(
        dir.path("runtime.sqlite3"),
        BootId::new("boot-non-wal").expect("valid boot"),
        HostImmutableConfig::default(),
    )
    .expect("open store");

    let task = TaskId::new("task-non-wal-1").expect("valid task");
    let summary_path = r"D:\workspace\summary.md";
    let report_path = r"D:\workspace\report.xlsx";

    // 1. Sibling `summary.md` written at seq 1.
    store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task.clone(),
                wal_seq: WalSeq::new(1),
                target_path: summary_path.to_owned(),
                before_sha256: None,
                after_sha256: Some(ContentDigest::from_bytes(b"summary-v1")),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 100,
            })
        })
        .expect("append summary seq 1");

    // 2. Verify non-WAL `report.xlsx` at wal_seq == 0 scoped to `report.xlsx` -> stays Fresh!
    let report_run = RunId::new("run-report-xlsx").expect("valid run");
    let report_rec = VerifyReportRecord {
        run_id: report_run.clone(),
        task_id: task.clone(),
        artifact_sha256: ContentDigest::from_bytes(b"xlsx-v1"),
        wal_seq: WalSeq::ZERO,
        outcomes: vec![NamedCheckOutcome {
            check_name: "ooxml_zip".to_owned(),
            outcome: CheckOutcome::Pass,
        }],
        stale_reason: None,
    };
    let saved = store
        .with_short_write_tx(|tx| {
            tx.save_verify_report_for_path(&report_rec, Some(report_path), 101)
        })
        .expect("save non-WAL report");
    assert!(
        saved.is_fully_passed() && saved.stale_reason.is_none(),
        "non-WAL report.xlsx must stay fresh despite earlier sibling summary.md: {saved:?}"
    );

    // 3. Unbound legacy `save_verify_report` (wal_seq == 0, target_path == None)
    //    must STILL fail closed against earlier task-wide WAL writes.
    let unbound_run = RunId::new("run-unbound-fail-closed").expect("valid run");
    let unbound_rec = VerifyReportRecord {
        run_id: unbound_run,
        ..report_rec
    };
    let saved_unbound = store
        .with_short_write_tx(|tx| tx.save_verify_report(&unbound_rec, 102))
        .expect("save unbound report");
    assert_eq!(
        saved_unbound.stale_reason,
        Some(ReportStaleReason::SubsequentWalWrite {
            verified_wal_seq: WalSeq::ZERO,
            current_wal_seq: WalSeq::new(1),
        }),
        "unbound wal_seq=0 report without target_path must fail closed"
    );

    // 4. Writing `summary.md` again at seq 2 keeps `report.xlsx` Fresh!
    store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task.clone(),
                wal_seq: WalSeq::new(2),
                target_path: summary_path.to_owned(),
                before_sha256: Some(ContentDigest::from_bytes(b"summary-v1")),
                after_sha256: Some(ContentDigest::from_bytes(b"summary-v2")),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 103,
            })
        })
        .expect("append summary seq 2");
    let after_sibling = store
        .get_verify_report(&report_run)
        .expect("query")
        .expect("exists");
    assert!(
        after_sibling.is_fully_passed() && after_sibling.stale_reason.is_none(),
        "second sibling summary.md write must keep report.xlsx Fresh: {after_sibling:?}"
    );

    // 5. Writing `report.xlsx` itself at seq 3 immediately marks it Stale!
    store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task,
                wal_seq: WalSeq::new(3),
                target_path: report_path.to_owned(),
                before_sha256: Some(ContentDigest::from_bytes(b"xlsx-v1")),
                after_sha256: Some(ContentDigest::from_bytes(b"xlsx-v2")),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 104,
            })
        })
        .expect("append report.xlsx seq 3");
    let after_self = store
        .get_verify_report(&report_run)
        .expect("query")
        .expect("exists");
    assert_eq!(
        after_self.stale_reason,
        Some(ReportStaleReason::SubsequentWalWrite {
            verified_wal_seq: WalSeq::ZERO,
            current_wal_seq: WalSeq::new(3),
        })
    );
}

#[test]
fn wal_paths_match_normalizes_cross_variants_unicode_and_fails_closed_on_unsafe()
 {
    use flowy_agent_store::{lexical_path_is_under_root, wal_paths_match};

    // Verbatim disk prefix cross-variants + redundant slashes & `.` segments.
    assert!(wal_paths_match(
        r"\\?\D:\ws\sub\deck.pptx",
        "//?/D:/ws//./sub/deck.pptx",
    ));
    assert!(wal_paths_match(
        r"D:\ws\.\sub\\deck.pptx",
        "D:/ws/sub/deck.pptx",
    ));
    assert!(!wal_paths_match(r"D:\ws\deck.pptx", r"D:\ws\summary.md",));

    // Verbatim UNC case-insensitive variants.
    assert!(wal_paths_match(
        r"\\?\unc\Server\Share\dir\.\deck.pptx",
        "//?/UNC/Server/Share//dir/deck.pptx",
    ));
    assert!(wal_paths_match(
        r"\\Server\Share\dir\deck.pptx",
        r"\\?\UNC\Server\Share\dir\deck.pptx",
    ));

    // Unicode case folding on Windows (`Übung.pptx` vs `übung.pptx`).
    assert_eq!(
        wal_paths_match(r"D:\ws\Übung.pptx", r"d:\ws\übung.pptx"),
        cfg!(windows),
        "Windows must fold Unicode case cleanly in wal_paths_match"
    );

    #[cfg(target_os = "macos")]
    assert!(wal_paths_match(
        "/private/var/folders/x/./deck.pptx",
        "/var/folders/x//deck.pptx",
    ));

    // Fail closed (`true`) on empty, relative, drive-relative, `..`, and device paths.
    for unsafe_path in [
        "",
        "   ",
        "deck.pptx",
        "relative/deck.pptx",
        r"D:deck.pptx",
        r"D:\ws\sub\..\deck.pptx",
        "/tmp/ws/../deck.pptx",
        r"\\.\PhysicalDrive0",
    ] {
        assert!(
            wal_paths_match(unsafe_path, r"D:\ws\summary.md"),
            "unsafe path '{unsafe_path}' must fail closed in wal_paths_match"
        );
        assert!(
            !lexical_path_is_under_root(unsafe_path, r"D:\ws"),
            "unsafe path '{unsafe_path}' must fail closed in lexical_path_is_under_root"
        );
    }
    assert!(
        !lexical_path_is_under_root(
            r"\\?\UNC\Server\Share\deck.pptx",
            r"\\Server\Share",
        ),
        "UNC paths must never pass local workspace containment"
    );
}

#[test]
fn cas_collect_garbage_across_roots_reclaims_two_workspaces_and_keeps_live() {
    use flowy_agent_store::CasStore;

    let dir = ScratchDir::new("cas-multi-ws-gc");
    let ws_a = dir.path("ws_a");
    let ws_b = dir.path("ws_b");
    fs::create_dir_all(&ws_a).expect("create ws_a");
    fs::create_dir_all(&ws_b).expect("create ws_b");

    let store = Arc::new(
        RuntimeStore::open(
            dir.path("shared_runtime.sqlite3"),
            BootId::new("boot-multi-gc").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("open shared store"),
    );
    let cas_a =
        CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("cas_a");
    let cas_b =
        CasStore::for_workspace(&ws_b, Arc::clone(&store)).expect("cas_b");

    let unref_a = cas_a
        .store_bytes(
            b"ws-a-unreferenced-payload",
            QuotaReservationKind::Regular,
        )
        .expect("store unref_a");
    let unref_b = cas_b
        .store_bytes(
            b"ws-b-unreferenced-payload",
            QuotaReservationKind::Regular,
        )
        .expect("store unref_b");
    let live_a = cas_a
        .store_bytes(b"ws-a-still-live-payload", QuotaReservationKind::Regular)
        .expect("store live_a");
    let live_b = cas_b
        .store_bytes(b"ws-b-still-live-payload", QuotaReservationKind::Regular)
        .expect("store live_b");

    assert_eq!(cas_a.release_ref(&unref_a.digest).expect("rel a"), 0);
    assert_eq!(cas_b.release_ref(&unref_b.digest).expect("rel b"), 0);
    assert!(
        flowy_core::fs::exists(cas_a.object_path(&unref_a.digest))
            .unwrap_or(false)
    );
    assert!(
        flowy_core::fs::exists(cas_b.object_path(&unref_b.digest))
            .unwrap_or(false)
    );

    let roots = vec![
        ws_a.join(".flowy").join("cas"),
        ws_b.join(".flowy").join("cas"),
    ];
    let report =
        CasStore::collect_garbage_across_roots(&store, &roots, u64::MAX)
            .expect("multi-root gc");
    assert_eq!(report.unreferenced_reclaimed, 2);
    assert_eq!(report.retained_protected_objects, 2);

    assert!(
        cas_a.get_object(&unref_a.digest).expect("q").is_none()
            && !flowy_core::fs::exists(cas_a.object_path(&unref_a.digest))
                .unwrap_or(false),
        "ws_a unreferenced blob must be reclaimed from SQLite and disk"
    );
    assert!(
        cas_b.get_object(&unref_b.digest).expect("q").is_none()
            && !flowy_core::fs::exists(cas_b.object_path(&unref_b.digest))
                .unwrap_or(false),
        "ws_b unreferenced blob must be reclaimed from SQLite and disk (no leak!)"
    );
    assert!(
        cas_a.get_object(&live_a.digest).expect("q").is_some()
            && flowy_core::fs::exists(cas_a.object_path(&live_a.digest))
                .unwrap_or(false),
        "ws_a live blob must survive GC"
    );
    assert!(
        cas_b.get_object(&live_b.digest).expect("q").is_some()
            && flowy_core::fs::exists(cas_b.object_path(&live_b.digest))
                .unwrap_or(false),
        "ws_b live blob must survive GC"
    );
}
