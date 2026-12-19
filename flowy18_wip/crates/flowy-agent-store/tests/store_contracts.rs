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
    let newer_version = flowy_agent_store::CURRENT_SCHEMA_VERSION + 1;
    let raw = open_raw_sqlite(&db_path);
    raw.execute(
        "UPDATE schema_meta SET current_version = ?1, min_reader_version = 1 WHERE id = 1",
        [i64::from(newer_version)],
    )
    .expect("bump current_version only");
    drop(raw);

    let forward_ok = RuntimeStore::open(
        &db_path,
        BootId::new("boot-forward").expect("valid"),
        HostImmutableConfig::default(),
    )
    .expect("forward-compatible DB opens cleanly");
    assert_eq!(forward_ok.schema_metadata().current_version, newer_version);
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
            reader_version: flowy_agent_store::READER_SCHEMA_VERSION,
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
            reader_version: flowy_agent_store::READER_SCHEMA_VERSION,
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

#[expect(
    clippy::expect_used,
    reason = "raw SQL fixtures exercising writer-version triggers"
)]
fn register_fixture_writer_version(conn: &Connection, version: i64) {
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        move |_| Ok(version),
    )
    .expect("register fixture writer version");
}

fn enable_v4_fixture_writes(conn: &Connection) {
    register_fixture_writer_version(
        conn,
        i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION),
    );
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

#[expect(clippy::expect_used, reason = "integration test helper")]
fn sqlite_index_columns(conn: &Connection, index_name: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA index_info('{index_name}')"))
        .expect("prepare index_info");
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(2))
        .expect("query index_info");
    rows.map(|row| row.expect("index column")).collect()
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn sqlite_table_indexes(
    conn: &Connection,
    table_name: &str,
) -> Vec<(String, Vec<String>)> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA index_list('{table_name}')"))
        .expect("prepare index_list");
    let names: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query index_list")
        .map(|row| row.expect("index name"))
        .collect();
    names
        .into_iter()
        .map(|name| {
            let cols = sqlite_index_columns(conn, &name);
            (name, cols)
        })
        .collect()
}

#[test]
fn v3_migration_creates_three_performance_indexes_and_cas_object_roots_table() {
    let dir = ScratchDir::new("v3-indexes-and-roots");
    let db_path = dir.path("runtime.sqlite3");
    let store = RuntimeStore::open(
        &db_path,
        BootId::new("boot-v3-schema").expect("valid boot"),
        HostImmutableConfig::default(),
    )
    .expect("open runtime store");

    assert!(
        store.schema_metadata().current_version >= 3,
        "expected schema v3+, got {:?}",
        store.schema_metadata()
    );
    assert_eq!(
        store.schema_metadata().min_reader_version,
        flowy_agent_store::CURRENT_SCHEMA_VERSION
    );
    drop(store);

    let conn = open_raw_sqlite(&db_path);
    enable_v4_fixture_writes(&conn);
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");

    let wq_indexes = sqlite_table_indexes(&conn, "work_queue");
    assert!(
        wq_indexes.iter().any(|(_, cols)| {
            cols.iter()
                .map(String::as_str)
                .eq(["session_id", "updated_at_ms"])
        }),
        "missing work_queue(session_id, updated_at_ms) index: {wq_indexes:?}"
    );

    let rb_indexes = sqlite_table_indexes(&conn, "rollback_plans");
    assert!(
        rb_indexes.iter().any(|(_, cols)| {
            cols.iter().map(String::as_str).eq(["task_id", "state"])
        }),
        "missing rollback_plans(task_id, state) index: {rb_indexes:?}"
    );

    let cas_indexes = sqlite_table_indexes(&conn, "cas_objects");
    assert!(
        cas_indexes.iter().any(|(_, cols)| {
            cols.iter()
                .map(String::as_str)
                .eq(["ref_count", "created_at_ms"])
        }),
        "missing cas_objects(ref_count, created_at_ms) index: {cas_indexes:?}"
    );

    let root_indexes = sqlite_table_indexes(&conn, "cas_object_roots");
    assert!(
        root_indexes.iter().any(|(_, cols)| {
            cols.iter().map(String::as_str).eq([
                "cas_root",
                "ref_count",
                "updated_at_ms",
            ])
        }),
        "missing cas_object_roots(cas_root, ref_count, updated_at_ms) index: {root_indexes:?}"
    );

    // Verify `cas_object_roots` exists and enforces FK + CHECK constraints.
    let valid_sha = ContentDigest::from_bytes(b"schema-v3-check").to_hex();
    // Missing parent `cas_objects` row must fail FK constraint.
    assert!(
        conn.execute(
            "INSERT INTO cas_object_roots (
                sha256, cas_root, ref_count, rollback_pin_count,
                created_at_ms, updated_at_ms
             ) VALUES (?1, ?2, 1, 0, 100, 100)",
            rusqlite::params![&valid_sha, "/tmp/ws-a/.flowy/cas"],
        )
        .is_err(),
        "orphan cas_object_roots insert without parent cas_objects row must fail FK"
    );

    conn.execute(
        "INSERT INTO cas_objects (
            sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
         ) VALUES (?1, 15, 1, 0, 100)",
        rusqlite::params![&valid_sha],
    )
    .expect("seed parent cas_objects row");

    // Hostile constraint checks: blank cas_root, negative ref_count, rollback_pin_count > ref_count.
    assert!(
        conn.execute(
            "INSERT INTO cas_object_roots (
                sha256, cas_root, ref_count, rollback_pin_count,
                created_at_ms, updated_at_ms
             ) VALUES (?1, '   ', 1, 0, 100, 100)",
            rusqlite::params![&valid_sha],
        )
        .is_err(),
        "blank cas_root must violate CHECK constraint"
    );
    assert!(
        conn.execute(
            "INSERT INTO cas_object_roots (
                sha256, cas_root, ref_count, rollback_pin_count,
                created_at_ms, updated_at_ms
             ) VALUES (?1, '/tmp/ws-neg/.flowy/cas', -1, 0, 100, 100)",
            rusqlite::params![&valid_sha],
        )
        .is_err(),
        "negative ref_count must violate CHECK constraint"
    );
    assert!(
        conn.execute(
            "INSERT INTO cas_object_roots (
                sha256, cas_root, ref_count, rollback_pin_count,
                created_at_ms, updated_at_ms
             ) VALUES (?1, '/tmp/ws-pin/.flowy/cas', 1, 2, 100, 100)",
            rusqlite::params![&valid_sha],
        )
        .is_err(),
        "rollback_pin_count > ref_count must violate CHECK constraint"
    );

    // Valid row inserts and cascades on parent deletion.
    conn.execute(
        "INSERT INTO cas_object_roots (
            sha256, cas_root, ref_count, rollback_pin_count,
            created_at_ms, updated_at_ms
         ) VALUES (?1, '/tmp/ws-ok/.flowy/cas', 1, 1, 100, 100)",
        rusqlite::params![&valid_sha],
    )
    .expect("insert valid cas_object_roots row");
    conn.execute(
        "DELETE FROM cas_objects WHERE sha256 = ?1",
        rusqlite::params![&valid_sha],
    )
    .expect("delete parent cas_objects row");
    let remaining_roots: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cas_object_roots WHERE sha256 = ?1",
            rusqlite::params![&valid_sha],
            |row| row.get(0),
        )
        .expect("count remaining roots");
    assert_eq!(remaining_roots, 0);
}

#[test]
fn legacy_v1_and_v2_databases_upgrade_to_v3_preserving_rows_and_legacy_blobs() {
    use flowy_agent_store::CasStore;

    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");

    for legacy_version in [1_i64, 2_i64] {
        let dir = ScratchDir::new(&format!("legacy-v{legacy_version}-upgrade"));
        let db_path = dir.path("runtime.sqlite3");
        let ws = dir.path("workspace");
        let cas_dir = ws.join(".flowy").join("cas");
        fs::create_dir_all(&cas_dir).expect("create legacy cas dir");

        let live_bytes = b"legacy-pinned-rollback-snapshot";
        let dead_bytes = b"legacy-unreferenced-regular-blob";
        let reg_live_bytes = b"legacy-live-regular-blob";
        let live_digest = ContentDigest::from_bytes(live_bytes);
        let dead_digest = ContentDigest::from_bytes(dead_bytes);
        let reg_live_digest = ContentDigest::from_bytes(reg_live_bytes);
        let live_hex = live_digest.to_hex();
        let dead_hex = dead_digest.to_hex();
        let reg_live_hex = reg_live_digest.to_hex();

        fs::write(cas_dir.join(&live_hex), live_bytes)
            .expect("seed legacy live blob");
        fs::write(cas_dir.join(&dead_hex), dead_bytes)
            .expect("seed legacy dead blob");
        fs::write(cas_dir.join(&reg_live_hex), reg_live_bytes)
            .expect("seed legacy live regular blob");

        // Build an authentic legacy v1 or v2 SQLite database directly.
        {
            let raw = open_raw_sqlite(&db_path);
            raw.execute_batch(V1_SQL).expect("apply v1_initial.sql");
            raw.execute(
                "INSERT INTO schema_migrations (version, name, applied_at_ms)
                 VALUES (1, 'v1_initial', 100)",
                [],
            )
            .expect("record v1 migration");
            if legacy_version == 2 {
                raw.execute_batch(
                    "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
                )
                .expect("apply v2 migration");
                raw.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at_ms)
                     VALUES (2, 'v2_verify_report_target_path', 101)",
                    [],
                )
                .expect("record v2 migration");
            }
            raw.execute(
                "INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
                 VALUES (1, ?1, 1, 102)",
                [legacy_version],
            )
            .expect("seed legacy schema_meta");
            raw.execute(
                "INSERT INTO quota_ledger (
                    ledger_id, total_limit_bytes, rollback_reserve_bytes,
                    used_regular_bytes, used_rollback_bytes, updated_at_ms
                 ) VALUES (1, ?1, ?2, ?3, ?4, 103)",
                rusqlite::params![
                    i64::try_from(DEFAULT_TOTAL_QUOTA_BYTES).expect("total"),
                    i64::try_from(DEFAULT_ROLLBACK_RESERVE_BYTES)
                        .expect("reserve"),
                    i64::try_from(dead_bytes.len() + reg_live_bytes.len())
                        .expect("reg len"),
                    i64::try_from(live_bytes.len()).expect("live len"),
                ],
            )
            .expect("seed legacy quota_ledger");
            raw.execute(
                "INSERT INTO cas_objects (
                    sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                 ) VALUES (?1, ?2, 1, 1, 104)",
                rusqlite::params![
                    &live_hex,
                    i64::try_from(live_bytes.len()).expect("len"),
                ],
            )
            .expect("seed legacy live cas_objects row");
            raw.execute(
                "INSERT INTO cas_objects (
                    sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                 ) VALUES (?1, ?2, 0, 0, 105)",
                rusqlite::params![
                    &dead_hex,
                    i64::try_from(dead_bytes.len()).expect("len"),
                ],
            )
            .expect("seed legacy unref cas_objects row");
            raw.execute(
                "INSERT INTO cas_objects (
                    sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                 ) VALUES (?1, ?2, 1, 0, 105)",
                rusqlite::params![
                    &reg_live_hex,
                    i64::try_from(reg_live_bytes.len()).expect("len"),
                ],
            )
            .expect("seed legacy live regular cas_objects row");
            raw.execute(
                "INSERT INTO work_queue (
                    task_id, session_id, task_scope_id, status, priority,
                    assigned_slot, payload_json, created_at_ms, updated_at_ms
                 ) VALUES ('task-legacy', 'sess-legacy', NULL, 'completed', 0, NULL, '{}', 106, 107)",
                [],
            )
            .expect("seed legacy work_queue");
            raw.execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms
                 ) VALUES ('task-legacy', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 108)",
                rusqlite::params![
                    ws.join("doc.txt").to_string_lossy().as_ref(),
                    &live_hex,
                ],
            )
            .expect("seed legacy mutation_wal");
            raw.execute(
                "INSERT INTO rollback_plans (
                    plan_id, task_id, target_wal_seq, current_wal_seq,
                    state, last_error, updated_at_ms
                 ) VALUES ('rb-legacy', 'task-legacy', 0, 1, 'completed', NULL, 109)",
                [],
            )
            .expect("seed legacy rollback_plans");
            raw.execute(
                "INSERT INTO verify_reports (
                    run_id, task_id, artifact_sha256, wal_seq,
                    outcomes_json, stale_reason_json, created_at_ms
                 ) VALUES ('run-legacy', 'task-legacy', ?1, 1, '[]', NULL, 110)",
                rusqlite::params![&live_hex],
            )
            .expect("seed legacy verify_reports");
        }

        // Open via upgraded RuntimeStore -> seamless upgrade to v3.
        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("boot-legacy-upgrade").expect("valid boot"),
                HostImmutableConfig::default(),
            )
            .expect("upgrade legacy store to v3"),
        );
        assert_eq!(
            store.schema_metadata().current_version,
            flowy_agent_store::CURRENT_SCHEMA_VERSION
        );
        assert_eq!(
            store.schema_metadata().min_reader_version,
            flowy_agent_store::CURRENT_SCHEMA_VERSION
        );

        // Existing rows across work_queue, mutation_wal, rollback_plans, verify_reports, and cas_objects survive intact.
        let legacy_task = TaskId::new("task-legacy").expect("valid task");
        assert!(store.get_work_item(&legacy_task).expect("q work").is_some());
        assert_eq!(
            store.list_mutation_wal(&legacy_task).expect("q wal").len(),
            1
        );
        let legacy_run = RunId::new("run-legacy").expect("valid run");
        assert!(
            store
                .get_verify_report(&legacy_run)
                .expect("q verify report")
                .is_some()
        );

        let cas =
            CasStore::for_workspace(&ws, Arc::clone(&store)).expect("open cas");
        let exec = flowy_agent_store::RollbackExecutor::new(cas.clone());
        assert!(exec.get_plan("rb-legacy").expect("q legacy plan").is_some());
        let live_rec = cas
            .get_object(&live_digest)
            .expect("q live")
            .expect("legacy live row preserved");
        assert_eq!(live_rec.ref_count, 1);
        assert!(live_rec.pinned_for_rollback);

        // Before explicit exhaustive-root reconciliation, live pre-v3 rows remain
        // unattributed fail-closed (no migration-time guessing) while dead ref_count=0
        // legacy rows still reclaim immediately via GC.
        assert!(cas.get_root_ref(&live_digest).expect("q root").is_none());
        assert!(
            cas.get_root_ref(&reg_live_digest)
                .expect("q reg root")
                .is_none()
        );
        assert!(
            !cas.release_rollback_pin(&live_digest)
                .expect("unreconciled legacy pin must fail closed")
        );
        assert_eq!(
            cas.release_ref(&reg_live_digest)
                .expect("unreconciled legacy reg must fail closed"),
            1
        );

        // GC reclaims legacy unreferenced row only and NEVER falsely deletes live legacy blobs.
        let gc = cas.collect_garbage(0).expect("gc after upgrade");
        assert_eq!(gc.unreferenced_reclaimed, 1);
        assert_eq!(gc.reclaimed_bytes, dead_bytes.len() as u64);
        assert!(
            !flowy_core::fs::exists(cas.object_path(&dead_digest))
                .unwrap_or(false)
        );
        assert!(cas.get_object(&dead_digest).expect("q dead").is_none());
        assert!(
            flowy_core::fs::exists(cas.object_path(&live_digest))
                .unwrap_or(false)
        );
        assert_eq!(
            cas.verify_object(&live_digest).expect("verify legacy live"),
            live_bytes.len() as u64
        );
        assert_eq!(
            cas.verify_object(&reg_live_digest)
                .expect("verify legacy reg"),
            reg_live_bytes.len() as u64
        );

        // Host supplies exhaustive local CAS root list to reconcile provable single-ref legacy rows.
        let recon = CasStore::reconcile_unique_legacy_roots(
            &store,
            std::slice::from_ref(&cas_dir),
        )
        .expect("reconcile unique legacy roots");
        assert_eq!(
            recon,
            flowy_agent_store::LegacyCasAttributionReport {
                attributed: 2,
                skipped_ambiguous: 0,
                skipped_multi_ref: 0,
                skipped_missing_or_corrupt: 0,
            }
        );
        // Second call is a pure idempotent no-op.
        assert_eq!(
            CasStore::reconcile_unique_legacy_roots(
                &store,
                std::slice::from_ref(&cas_dir),
            )
            .expect("idempotent second reconcile"),
            flowy_agent_store::LegacyCasAttributionReport::default()
        );

        // Non-pinned legacy Regular row must NOT be decremented by release_rollback_pin.
        assert!(
            !cas.release_rollback_pin(&reg_live_digest)
                .expect("release_rollback_pin on legacy regular must no-op")
        );
        assert_eq!(
            cas.get_object(&reg_live_digest)
                .expect("q legacy reg")
                .expect("legacy reg preserved")
                .ref_count,
            1
        );
        assert_eq!(
            cas.release_ref(&reg_live_digest)
                .expect("release legacy reg"),
            0
        );
        let gc_reg = cas.collect_garbage(0).expect("gc legacy reg");
        assert_eq!(gc_reg.unreferenced_reclaimed, 1);
        assert!(
            !flowy_core::fs::exists(cas.object_path(&reg_live_digest))
                .unwrap_or(false)
        );

        // Storing identical bytes as Regular on v3 then releasing (even twice!)
        // must keep the legacy rollback pin & disk blob alive while legacy ref_count=1.
        let bumped_reg = cas
            .store_bytes(live_bytes, QuotaReservationKind::Regular)
            .expect("store regular over legacy pinned row");
        assert_eq!(bumped_reg.ref_count, 2);
        assert_eq!(cas.release_ref(&live_digest).expect("rel v3 reg ref"), 1);
        assert_eq!(
            cas.release_ref(&live_digest)
                .expect("dup rel_ref must not erode legacy rollback pin"),
            1
        );
        let gc_mid = cas.collect_garbage(0).expect("gc while legacy ref live");
        assert_eq!(gc_mid.unreferenced_reclaimed, 0);
        assert!(
            flowy_core::fs::exists(cas.object_path(&live_digest))
                .unwrap_or(false),
            "legacy live blob must NOT be unlinked while legacy ref_count=1"
        );

        // Storing identical bytes as RollbackPinned on v3 then releasing the v3 pin
        // must also preserve the disk blob while the legacy pin remains unattributed!
        let bumped_pin = cas
            .store_bytes(live_bytes, QuotaReservationKind::RollbackPinned)
            .expect("store rollback pin over legacy pinned row");
        assert_eq!(bumped_pin.ref_count, 2);
        assert!(
            !cas.release_rollback_pin(&live_digest)
                .expect("rel v3 pin while legacy pin live")
        );
        let gc_pin_mid = cas.collect_garbage(0).expect("gc after v3 pin rel");
        assert_eq!(gc_pin_mid.unreferenced_reclaimed, 0);
        assert!(
            flowy_core::fs::exists(cas.object_path(&live_digest))
                .unwrap_or(false)
        );

        // Releasing the remaining legacy ref frees disk blob and rollback quota cleanly.
        assert!(
            cas.release_rollback_pin(&live_digest)
                .expect("release remaining legacy rollback pin")
        );
        assert!(
            !flowy_core::fs::exists(cas.object_path(&live_digest))
                .unwrap_or(false)
        );
        assert!(cas.get_object(&live_digest).expect("q final").is_none());
        let snap = cas.quota_snapshot().expect("final quota");
        assert_eq!(snap.used_regular_bytes, 0);
        assert_eq!(snap.used_rollback_bytes, 0);

        drop(cas);
        drop(store);

        // Idempotent reopen on already-upgraded v3 DB preserves version and migrations.
        let reopened = RuntimeStore::open(
            &db_path,
            BootId::new("boot-legacy-reopen").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("reopen upgraded store");
        assert_eq!(
            reopened.schema_metadata().current_version,
            flowy_agent_store::CURRENT_SCHEMA_VERSION
        );
        drop(reopened);

        let verify_conn = open_raw_sqlite(&db_path);
        let mut mig_stmt = verify_conn
            .prepare(
                "SELECT version FROM schema_migrations ORDER BY version ASC",
            )
            .expect("prep migs");
        let mig_versions: Vec<i64> = mig_stmt
            .query_map([], |row| row.get(0))
            .expect("query migs")
            .map(|r| r.expect("ver"))
            .collect();
        let expected_migs: Vec<i64> =
            (1..=i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION))
                .collect();
        assert_eq!(mig_versions, expected_migs);
    }
}

#[test]
fn legacy_plus_v3_cross_workspace_gc_cleans_both_roots_with_zero_orphans() {
    use flowy_agent_store::CasStore;

    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");

    let dir = ScratchDir::new("legacy-v3-cross-ws-gc");
    let db_path = dir.path("shared_runtime.sqlite3");
    let ws_a = dir.path("ws_a");
    let ws_b = dir.path("ws_b");
    let cas_a_dir = ws_a.join(".flowy").join("cas");
    fs::create_dir_all(&cas_a_dir).expect("create ws_a cas");
    fs::create_dir_all(&ws_b).expect("create ws_b");

    let shared_bytes = b"legacy-ws-a-plus-v3-ws-b-shared-payload";
    let digest = ContentDigest::from_bytes(shared_bytes);
    let hex = digest.to_hex();
    fs::write(cas_a_dir.join(&hex), shared_bytes)
        .expect("seed legacy ws_a blob");

    // Seed legacy v2 DB with `cas_objects(X): ref_count = 1` and zero `cas_object_roots`.
    {
        let raw = open_raw_sqlite(&db_path);
        raw.execute_batch(V1_SQL).expect("apply v1");
        raw.execute_batch(
            "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
        )
        .expect("apply v2");
        raw.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms)
             VALUES (1, 'v1_initial', 100), (2, 'v2_verify_report_target_path', 101)",
            [],
        )
        .expect("record migrations");
        raw.execute(
            "INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
             VALUES (1, 2, 1, 102)",
            [],
        )
        .expect("seed schema_meta");
        raw.execute(
            "INSERT INTO quota_ledger (
                ledger_id, total_limit_bytes, rollback_reserve_bytes,
                used_regular_bytes, used_rollback_bytes, updated_at_ms
             ) VALUES (1, ?1, ?2, ?3, 0, 103)",
            rusqlite::params![
                i64::try_from(DEFAULT_TOTAL_QUOTA_BYTES).expect("total"),
                i64::try_from(DEFAULT_ROLLBACK_RESERVE_BYTES).expect("reserve"),
                i64::try_from(shared_bytes.len()).expect("len"),
            ],
        )
        .expect("seed quota_ledger");
        raw.execute(
            "INSERT INTO cas_objects (
                sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
             ) VALUES (?1, ?2, 1, 0, 104)",
            rusqlite::params![
                &hex,
                i64::try_from(shared_bytes.len()).expect("len")
            ],
        )
        .expect("seed legacy cas_objects row");
    }

    let store = Arc::new(
        RuntimeStore::open(
            &db_path,
            BootId::new("boot-legacy-v3-xws").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("upgrade to v3"),
    );
    let cas_a =
        CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("cas_a");
    let cas_b =
        CasStore::for_workspace(&ws_b, Arc::clone(&store)).expect("cas_b");

    let roots = vec![
        ws_a.join(".flowy").join("cas"),
        ws_b.join(".flowy").join("cas"),
    ];
    let recon = CasStore::reconcile_unique_legacy_roots(&store, &roots)
        .expect("reconcile unique legacy ws_a owner");
    assert_eq!(recon.attributed, 1);

    // Workspace B stores identical X on v3 (creating a `cas_object_roots` row for B too).
    let rec_b = cas_b
        .store_bytes(shared_bytes, QuotaReservationKind::Regular)
        .expect("store X in ws_b");
    assert_eq!(rec_b.digest, digest);
    assert_eq!(rec_b.ref_count, 2);
    assert!(
        flowy_core::fs::exists(cas_a.object_path(&digest)).unwrap_or(false)
    );
    assert!(
        flowy_core::fs::exists(cas_b.object_path(&digest)).unwrap_or(false)
    );

    // Release B's v3 ref and A's reconciled legacy ref, then run multi-root GC across both roots.
    assert_eq!(cas_b.release_ref(&digest).expect("rel b"), 1);
    assert_eq!(cas_a.release_ref(&digest).expect("rel a legacy"), 0);

    let gc = CasStore::collect_garbage_across_roots(&store, &roots, 0)
        .expect("multi-root gc");
    assert_eq!(gc.unreferenced_reclaimed, 1);
    assert_eq!(gc.reclaimed_bytes, shared_bytes.len() as u64);
    assert!(
        !flowy_core::fs::exists(cas_a.object_path(&digest)).unwrap_or(false),
        "legacy ws_a disk blob must be cleaned with zero orphan leak"
    );
    assert!(
        !flowy_core::fs::exists(cas_b.object_path(&digest)).unwrap_or(false),
        "v3 ws_b disk blob must be cleaned"
    );
    assert!(cas_a.get_object(&digest).expect("q final").is_none());
    assert_eq!(cas_a.quota_snapshot().expect("snap").used_regular_bytes, 0);
}

#[test]
fn legacy_v1_v2_plain_ref_mixed_with_v3_rollback_pin_blocks_wrong_workspace_and_preserves_quota()
 {
    use flowy_agent_store::CasStore;

    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");

    for legacy_version in [1_i64, 2_i64] {
        // Part A: Legacy plain ref (`pinned_for_rollback = 0`) + v3 RollbackPinned on same hash.
        let dir = ScratchDir::new(&format!("legacy-mix-v{legacy_version}"));
        let db_path = dir.path("shared_runtime.sqlite3");
        let ws_legacy = dir.path("ws_legacy");
        let ws_a = dir.path("ws_a");
        let ws_b = dir.path("ws_b");
        let ws_c = dir.path("ws_c");
        let cas_legacy_dir = ws_legacy.join(".flowy").join("cas");
        fs::create_dir_all(&cas_legacy_dir).expect("create ws_legacy cas");
        fs::create_dir_all(&ws_a).expect("create ws_a");
        fs::create_dir_all(&ws_b).expect("create ws_b");
        fs::create_dir_all(&ws_c).expect("create ws_c");

        let plain_bytes =
            b"legacy-plain-ref-mixed-with-v3-rollback-pin-same-hash";
        let plain_digest = ContentDigest::from_bytes(plain_bytes);
        let plain_hex = plain_digest.to_hex();
        fs::write(cas_legacy_dir.join(&plain_hex), plain_bytes)
            .expect("seed legacy plain blob");

        let legacy_pin_bytes =
            b"genuine-legacy-rollback-pin-cross-ws-protected";
        let legacy_pin_digest = ContentDigest::from_bytes(legacy_pin_bytes);
        let legacy_pin_hex = legacy_pin_digest.to_hex();
        fs::write(cas_legacy_dir.join(&legacy_pin_hex), legacy_pin_bytes)
            .expect("seed legacy pin blob");

        {
            let raw = open_raw_sqlite(&db_path);
            raw.execute_batch(V1_SQL).expect("apply v1");
            if legacy_version == 2 {
                raw.execute_batch(
                    "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
                )
                .expect("apply v2");
                raw.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at_ms)
                     VALUES (1, 'v1_initial', 100), (2, 'v2_verify_report_target_path', 101)",
                    [],
                )
                .expect("record v2 migrations");
            } else {
                raw.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at_ms)
                     VALUES (1, 'v1_initial', 100)",
                    [],
                )
                .expect("record v1 migration");
            }
            raw.execute(
                "INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
                 VALUES (1, ?1, 1, 102)",
                [legacy_version],
            )
            .expect("seed schema_meta");
            raw.execute(
                "INSERT INTO quota_ledger (
                    ledger_id, total_limit_bytes, rollback_reserve_bytes,
                    used_regular_bytes, used_rollback_bytes, updated_at_ms
                 ) VALUES (1, ?1, ?2, ?3, ?4, 103)",
                rusqlite::params![
                    i64::try_from(DEFAULT_TOTAL_QUOTA_BYTES).expect("total"),
                    i64::try_from(DEFAULT_ROLLBACK_RESERVE_BYTES)
                        .expect("reserve"),
                    i64::try_from(plain_bytes.len()).expect("plain len"),
                    i64::try_from(legacy_pin_bytes.len()).expect("pin len"),
                ],
            )
            .expect("seed quota_ledger");
            raw.execute(
                "INSERT INTO cas_objects (
                    sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                 ) VALUES (?1, ?2, 1, 0, 104)",
                rusqlite::params![
                    &plain_hex,
                    i64::try_from(plain_bytes.len()).expect("plain len"),
                ],
            )
            .expect("seed legacy plain cas_objects");
            raw.execute(
                "INSERT INTO cas_objects (
                    sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                 ) VALUES (?1, ?2, 1, 1, 105)",
                rusqlite::params![
                    &legacy_pin_hex,
                    i64::try_from(legacy_pin_bytes.len()).expect("pin len"),
                ],
            )
            .expect("seed legacy pinned cas_objects");
            raw.execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms
                 ) VALUES ('task-pin-legacy', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 108)",
                rusqlite::params![
                    ws_legacy.join("pinned.txt").to_string_lossy().as_ref(),
                    &legacy_pin_hex,
                ],
            )
            .expect("seed legacy pin mutation_wal");
        }

        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new(format!("boot-legacy-mix-v{legacy_version}"))
                    .expect("valid boot"),
                HostImmutableConfig::default(),
            )
            .expect("upgrade to v3"),
        );
        let cas_legacy =
            CasStore::for_workspace(&ws_legacy, Arc::clone(&store))
                .expect("cas_legacy");
        let cas_a =
            CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("cas_a");
        let cas_b =
            CasStore::for_workspace(&ws_b, Arc::clone(&store)).expect("cas_b");
        let cas_c =
            CasStore::for_workspace(&ws_c, Arc::clone(&store)).expect("cas_c");

        let all_known_roots = vec![
            ws_legacy.join(".flowy").join("cas"),
            ws_a.join(".flowy").join("cas"),
            ws_b.join(".flowy").join("cas"),
            ws_c.join(".flowy").join("cas"),
        ];
        let recon =
            CasStore::reconcile_unique_legacy_roots(&store, &all_known_roots)
                .expect("reconcile unique legacy owner");
        assert_eq!(recon.attributed, 2);

        // Workspace A adds a v3 RollbackPinned ref for the exact same hash as the legacy plain ref.
        let rec_a = cas_a
            .store_bytes(plain_bytes, QuotaReservationKind::RollbackPinned)
            .expect("ws_a store rollback pin over legacy plain ref");
        assert_eq!(rec_a.digest, plain_digest);
        assert_eq!(rec_a.ref_count, 2);
        assert!(rec_a.pinned_for_rollback);
        let snap_after_promote =
            cas_a.quota_snapshot().expect("quota after promote");
        assert_eq!(snap_after_promote.used_regular_bytes, 0);
        assert_eq!(
            snap_after_promote.used_rollback_bytes,
            (plain_bytes.len() + legacy_pin_bytes.len()) as u64
        );

        // Wrong workspace B (no root row, no local blob) MUST NOT enter the legacy release branch.
        assert!(
            !cas_b
                .release_rollback_pin(&plain_digest)
                .expect("ws_b wrong-workspace release_rollback_pin must no-op")
        );
        assert_eq!(
            cas_a
                .get_object(&plain_digest)
                .expect("q plain after ws_b")
                .expect("row preserved")
                .ref_count,
            2,
            "wrong workspace B must not decrement legacy plain ref on v{legacy_version}"
        );
        assert_eq!(
            cas_a
                .get_root_ref(&plain_digest)
                .expect("q root a")
                .expect("root a preserved")
                .rollback_pin_count,
            1
        );
        assert!(
            flowy_core::fs::exists(cas_legacy.object_path(&plain_digest))
                .unwrap_or(false)
        );
        assert!(
            flowy_core::fs::exists(cas_a.object_path(&plain_digest))
                .unwrap_or(false)
        );

        // Workspace C adds a v3 Regular ref on the same hash and tries release_rollback_pin -> must no-op.
        let rec_c = cas_c
            .store_bytes(plain_bytes, QuotaReservationKind::Regular)
            .expect("ws_c store regular");
        assert_eq!(rec_c.ref_count, 3);
        assert!(
            !cas_c
                .release_rollback_pin(&plain_digest)
                .expect("ws_c regular-only root must not release rollback pin")
        );
        assert_eq!(
            cas_a
                .get_object(&plain_digest)
                .expect("q plain after ws_c")
                .expect("row preserved")
                .ref_count,
            3
        );

        // Workspace A releases its v3 rollback pin once (3 -> 2, vacating A's own blob);
        // duplicate release must be a no-op and preserve ws_legacy + ws_c!
        assert!(
            cas_a
                .release_rollback_pin(&plain_digest)
                .expect("ws_a release own v3 pin vacates local blob")
        );
        assert!(
            !flowy_core::fs::exists(cas_a.object_path(&plain_digest))
                .unwrap_or(false)
        );
        assert!(cas_legacy.verify_object(&plain_digest).is_ok());
        assert!(cas_c.verify_object(&plain_digest).is_ok());
        assert_eq!(
            cas_a
                .get_object(&plain_digest)
                .expect("q after ws_a rel 1")
                .expect("row preserved")
                .ref_count,
            2
        );
        assert!(
            !cas_a
                .release_rollback_pin(&plain_digest)
                .expect("ws_a duplicate release_rollback_pin must no-op")
        );
        assert!(
            !cas_b
                .release_rollback_pin(&plain_digest)
                .expect("ws_b release after ws_a unpin must still no-op")
        );
        assert_eq!(
            cas_a
                .get_object(&plain_digest)
                .expect("q after dup/wrong releases")
                .expect("legacy plain + ws_c refs preserved")
                .ref_count,
            2
        );

        // Release ws_c Regular ref (2 -> 1), then release legacy plain ref (1 -> 0; must NOT be wedged!).
        assert_eq!(
            cas_c.release_ref(&plain_digest).expect("ws_c release_ref"),
            1
        );
        assert_eq!(
            cas_legacy
                .release_ref(&plain_digest)
                .expect("legacy plain ref must remain releasable after v3 rollback promotion"),
            0
        );

        // Multi-root GC reclaims all 3 roots and restores rollback quota cleanly.
        let roots_plain = vec![
            ws_legacy.join(".flowy").join("cas"),
            ws_a.join(".flowy").join("cas"),
            ws_c.join(".flowy").join("cas"),
        ];
        let gc_plain =
            CasStore::collect_garbage_across_roots(&store, &roots_plain, 0)
                .expect("gc plain mix");
        assert_eq!(gc_plain.unreferenced_reclaimed, 1);
        assert_eq!(gc_plain.reclaimed_bytes, plain_bytes.len() as u64);
        assert!(
            !flowy_core::fs::exists(cas_legacy.object_path(&plain_digest))
                .unwrap_or(false)
        );
        assert!(
            !flowy_core::fs::exists(cas_a.object_path(&plain_digest))
                .unwrap_or(false)
        );
        assert!(
            !flowy_core::fs::exists(cas_c.object_path(&plain_digest))
                .unwrap_or(false)
        );
        assert!(
            cas_a
                .get_object(&plain_digest)
                .expect("q plain gone")
                .is_none()
        );

        // Part B: Genuine legacy rollback pin (`legacy_pinned_for_rollback = 1`) must reject
        // unrelated workspace B (no disk blob) and stay idempotent on duplicate release when
        // mixed with a v3 Regular ref in workspace A.
        assert!(!cas_b.release_rollback_pin(&legacy_pin_digest).expect(
            "unrelated ws_b without blob must not release genuine legacy pin"
        ));
        assert_eq!(
            cas_legacy
                .get_object(&legacy_pin_digest)
                .expect("q legacy pin after ws_b")
                .expect("genuine legacy pin preserved")
                .ref_count,
            1
        );
        assert!(
            flowy_core::fs::exists(cas_legacy.object_path(&legacy_pin_digest))
                .unwrap_or(false)
        );

        let rec_a_reg = cas_a
            .store_bytes(legacy_pin_bytes, QuotaReservationKind::Regular)
            .expect("ws_a store regular over genuine legacy pin");
        assert_eq!(rec_a_reg.ref_count, 2);

        // Release genuine proven legacy pin once (2 -> 1, vacating ws_legacy's own blob);
        // duplicate release must NOT erode ws_a Regular ref!
        assert!(
            cas_legacy
                .release_rollback_pin(&legacy_pin_digest)
                .expect("release genuine proven legacy pin vacates ws_legacy")
        );
        assert!(
            !flowy_core::fs::exists(cas_legacy.object_path(&legacy_pin_digest))
                .unwrap_or(false)
        );
        assert!(cas_a.verify_object(&legacy_pin_digest).is_ok());
        assert_eq!(
            cas_legacy
                .get_object(&legacy_pin_digest)
                .expect("q legacy pin after rel 1")
                .expect("ws_a ref preserved")
                .ref_count,
            1
        );
        assert!(
            !cas_legacy
                .release_rollback_pin(&legacy_pin_digest)
                .expect("duplicate legacy release_rollback_pin must no-op")
        );
        assert_eq!(
            cas_legacy
                .get_object(&legacy_pin_digest)
                .expect("q legacy pin after dup rel")
                .expect("ws_a ref still preserved")
                .ref_count,
            1
        );
        assert!(
            flowy_core::fs::exists(cas_a.object_path(&legacy_pin_digest))
                .unwrap_or(false)
        );

        // Release ws_a Regular ref (1 -> 0) and verify GC cleans both roots & zeroes quota.
        assert_eq!(
            cas_a
                .release_ref(&legacy_pin_digest)
                .expect("release ws_a regular"),
            0
        );
        let gc_pin = CasStore::collect_garbage_across_roots(
            &store,
            &[
                ws_legacy.join(".flowy").join("cas"),
                ws_a.join(".flowy").join("cas"),
            ],
            0,
        )
        .expect("gc genuine legacy pin");
        assert_eq!(gc_pin.unreferenced_reclaimed, 1);
        assert_eq!(gc_pin.reclaimed_bytes, legacy_pin_bytes.len() as u64);
        assert!(
            !flowy_core::fs::exists(cas_legacy.object_path(&legacy_pin_digest))
                .unwrap_or(false)
        );
        assert!(
            !flowy_core::fs::exists(cas_a.object_path(&legacy_pin_digest))
                .unwrap_or(false)
        );
        assert!(
            cas_a
                .get_object(&legacy_pin_digest)
                .expect("q legacy pin gone")
                .is_none()
        );

        let snap_final = cas_a.quota_snapshot().expect("final quota snapshot");
        assert_eq!(snap_final.used_regular_bytes, 0);
        assert_eq!(snap_final.used_rollback_bytes, 0);
    }
}

#[test]
fn v3_migration_is_idempotent_on_reentry_and_never_backfills_post_v3_rows() {
    use flowy_agent_store::CasStore;

    let dir = ScratchDir::new("v3-reentry-idempotent");
    let db_path = dir.path("runtime.sqlite3");
    let ws = dir.path("ws");
    fs::create_dir_all(&ws).expect("create ws");

    let store = Arc::new(
        RuntimeStore::open(
            &db_path,
            BootId::new("boot-v3-reentry-1").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("open v3 store"),
    );
    let cas = CasStore::for_workspace(&ws, Arc::clone(&store)).expect("cas");
    let rec = cas
        .store_bytes(
            b"post-v3-rollback-pinned-row-must-stay-unchanged",
            QuotaReservationKind::RollbackPinned,
        )
        .expect("store post-v3 rollback pin");
    let hex = rec.digest.to_hex();
    let root_before = cas
        .get_root_ref(&rec.digest)
        .expect("query root before")
        .expect("root exists before");
    assert_eq!(root_before.ref_count, 1);
    assert_eq!(root_before.rollback_pin_count, 1);
    drop(cas);
    drop(store);

    // Simulate a future v4 migration re-entering `apply_migrations` on an already-v3 DB
    // by lowering `schema_meta.current_version` while `schema_migrations(version=3)` exists,
    // and seed a post-v3 `mutation_wal` row + an unattributed row to prove backfill does NOT re-run.
    let unattributed_bytes = b"post-v3-unattributed-reentry-sentinel";
    let unattributed_digest = ContentDigest::from_bytes(unattributed_bytes);
    let unattributed_hex = unattributed_digest.to_hex();
    fs::write(
        ws.join(".flowy").join("cas").join(&unattributed_hex),
        unattributed_bytes,
    )
    .expect("seed sentinel blob");
    {
        let raw = open_raw_sqlite(&db_path);
        enable_v4_fixture_writes(&raw);
        raw.execute(
            "INSERT INTO cas_objects (
                sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
             ) VALUES (?1, ?2, 1, 1, 200)",
            rusqlite::params![
                &unattributed_hex,
                i64::try_from(unattributed_bytes.len()).expect("len"),
            ],
        )
        .expect("seed sentinel cas_objects");
        raw.execute(
            "INSERT INTO mutation_wal (
                task_id, wal_seq, target_path, before_sha256, after_sha256,
                intent_state, volume_id, file_id_hex, recorded_at_ms
             ) VALUES ('task-post-v3', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 201)",
            rusqlite::params![
                ws.join("post.txt").to_string_lossy().as_ref(),
                &unattributed_hex,
            ],
        )
        .expect("seed post-v3 wal");
        raw.execute(
            "UPDATE schema_meta SET current_version = 2 WHERE id = 1",
            [],
        )
        .expect("simulate migration reentry");
    }

    let reopened = Arc::new(
        RuntimeStore::open(
            &db_path,
            BootId::new("boot-v3-reentry-2").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("reentering apply_migrations on v3 DB must succeed"),
    );
    assert_eq!(
        reopened.schema_metadata().current_version,
        flowy_agent_store::CURRENT_SCHEMA_VERSION
    );
    let cas_after =
        CasStore::for_workspace(&ws, Arc::clone(&reopened)).expect("cas after");
    let root_after = cas_after
        .get_root_ref(&rec.digest)
        .expect("query root after")
        .expect("root preserved after");
    assert_eq!(root_after.ref_count, 1);
    assert_eq!(root_after.rollback_pin_count, 1);
    assert!(
        cas_after
            .get_root_ref(&unattributed_digest)
            .expect("query sentinel root")
            .is_none(),
        "reentering apply_migrations must never re-run v3 legacy backfill when version 3 is already applied"
    );
    assert_eq!(
        cas_after
            .list_object_roots(&rec.digest)
            .expect("list roots")
            .len(),
        1
    );
    assert_eq!(
        open_raw_sqlite(&db_path)
            .query_row(
                "SELECT ref_count FROM cas_objects WHERE sha256 = ?1",
                [&hex],
                |row| row.get::<_, i64>(0),
            )
            .expect("query cas_objects ref_count"),
        1
    );
}

#[test]
fn legacy_reconcile_fails_closed_for_ambiguous_multi_ref_corrupt_nested_and_witness_conflicts_across_reopen()
 {
    use flowy_agent_store::{CasStore, LegacyCasAttributionReport};

    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");

    for legacy_version in [1_i64, 2_i64] {
        let dir = ScratchDir::new(&format!("legacy-recon-v{legacy_version}"));
        let db_path = dir.path("shared_runtime.sqlite3");
        let ws_legacy = dir.path("ws_legacy");
        let ws_other = dir.path("ws_other");
        let ws_witness = dir.path("ws_witness");
        let ws_nested = ws_legacy.join("nested_child");
        let ws_v3 = dir.path("ws_v3");
        let cas_legacy_dir = ws_legacy.join(".flowy").join("cas");
        let cas_other_dir = ws_other.join(".flowy").join("cas");
        let cas_witness_dir = ws_witness.join(".flowy").join("cas");
        let cas_nested_dir = ws_nested.join(".flowy").join("cas");
        fs::create_dir_all(&cas_legacy_dir).expect("create ws_legacy cas");
        fs::create_dir_all(&cas_other_dir).expect("create ws_other cas");
        fs::create_dir_all(&cas_witness_dir).expect("create ws_witness cas");
        fs::create_dir_all(&cas_nested_dir).expect("create ws_nested cas");
        fs::create_dir_all(&ws_v3).expect("create ws_v3");

        // 1. Trigger A': shared rollback pin on disk in BOTH ws_legacy & ws_other even with
        //    a 'committed' mutation_wal.before_sha256 row pointing to ws_other -> must fail closed!
        let shared_pin = b"trigger-a-shared-pin-with-committed-wal-in-other";
        let shared_pin_d = ContentDigest::from_bytes(shared_pin);
        let shared_pin_hex = shared_pin_d.to_hex();
        fs::write(cas_legacy_dir.join(&shared_pin_hex), shared_pin)
            .expect("seed shared pin legacy");
        fs::write(cas_other_dir.join(&shared_pin_hex), shared_pin)
            .expect("seed shared pin other");

        // 2. Non-CAS table attack: verify_reports + mutation_wal.after_sha256 on ws_other with
        //    residual disk copy while ws_legacy owns the live Regular ref -> must fail closed!
        let verify_decoy_reg =
            b"verify-report-and-wal-after-must-never-steal-regular";
        let verify_decoy_reg_d = ContentDigest::from_bytes(verify_decoy_reg);
        let verify_decoy_reg_hex = verify_decoy_reg_d.to_hex();
        fs::write(cas_legacy_dir.join(&verify_decoy_reg_hex), verify_decoy_reg)
            .expect("seed verify decoy reg legacy");
        fs::write(cas_other_dir.join(&verify_decoy_reg_hex), verify_decoy_reg)
            .expect("seed verify decoy reg other");

        // 3. Hidden DB-known witness workspace (ws_witness recorded in task_scopes, OMITTED from
        //    known_cas_roots) also holds the blob -> witness conflict must fail closed!
        let witness_pin = b"hidden-db-witness-workspace-coexisting-blob-pin";
        let witness_pin_d = ContentDigest::from_bytes(witness_pin);
        let witness_pin_hex = witness_pin_d.to_hex();
        fs::write(cas_legacy_dir.join(&witness_pin_hex), witness_pin)
            .expect("seed witness pin legacy");
        fs::write(cas_witness_dir.join(&witness_pin_hex), witness_pin)
            .expect("seed witness pin witness");

        // 4. Trigger B: ref_count = 2, pinned_for_rollback = 1 (mixed pin + regular) ->
        //    skipped_multi_ref, NEVER over-attributed as (2, 2)!
        let multi_ref_pin = b"trigger-b-multi-ref-mixed-pin-and-regular-legacy";
        let multi_ref_pin_d = ContentDigest::from_bytes(multi_ref_pin);
        let multi_ref_pin_hex = multi_ref_pin_d.to_hex();
        fs::write(cas_legacy_dir.join(&multi_ref_pin_hex), multi_ref_pin)
            .expect("seed multi ref pin");

        // 5. Same-length corrupted decoy blob on disk -> must fail full SHA-256 verification!
        let corrupt_pin = b"same-length-corrupted-blob-must-fail-sha256-chk";
        let corrupt_pin_d = ContentDigest::from_bytes(corrupt_pin);
        let corrupt_pin_hex = corrupt_pin_d.to_hex();
        let corrupt_bytes = b"XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX";
        assert_eq!(corrupt_bytes.len(), corrupt_pin.len());
        fs::write(cas_legacy_dir.join(&corrupt_pin_hex), corrupt_bytes)
            .expect("seed same-length corrupted decoy");

        // 6. Nested workspace boundary: WAL targets ws_legacy/nested_child/doc.txt while only
        //    outer parent ws_legacy/.flowy/cas holds the blob -> must NOT cross inner .flowy/cas!
        let nested_wal_pin =
            b"nested-workspace-boundary-must-not-climb-to-parent";
        let nested_wal_pin_d = ContentDigest::from_bytes(nested_wal_pin);
        let nested_wal_pin_hex = nested_wal_pin_d.to_hex();
        fs::write(cas_legacy_dir.join(&nested_wal_pin_hex), nested_wal_pin)
            .expect("seed nested wal pin in outer parent only");

        // 7. Multi-scope nested task (task has both ws_legacy & ws_nested containing target) -> fail closed!
        let multi_scope_pin =
            b"multi-scope-nested-task-must-fail-closed-ambiguous";
        let multi_scope_pin_d = ContentDigest::from_bytes(multi_scope_pin);
        let multi_scope_pin_hex = multi_scope_pin_d.to_hex();
        fs::write(cas_nested_dir.join(&multi_scope_pin_hex), multi_scope_pin)
            .expect("seed multi-scope pin in nested");

        // 8. Legitimate uniquely provable legacy RollbackPinned (single root, SHA-256 + WAL match).
        let provable_pin = b"provable-unique-owner-legacy-rollback-pin-ok";
        let provable_pin_d = ContentDigest::from_bytes(provable_pin);
        let provable_pin_hex = provable_pin_d.to_hex();
        fs::write(cas_legacy_dir.join(&provable_pin_hex), provable_pin)
            .expect("seed provable pin");

        // 9. Legitimate uniquely provable legacy Regular (single root, SHA-256 verified, zero conflicts).
        let provable_reg = b"provable-unique-owner-legacy-regular-ref-ok";
        let provable_reg_d = ContentDigest::from_bytes(provable_reg);
        let provable_reg_hex = provable_reg_d.to_hex();
        fs::write(cas_legacy_dir.join(&provable_reg_hex), provable_reg)
            .expect("seed provable reg");

        let total_rb_bytes = (shared_pin.len()
            + witness_pin.len()
            + multi_ref_pin.len()
            + corrupt_pin.len()
            + nested_wal_pin.len()
            + multi_scope_pin.len()
            + provable_pin.len()) as u64;
        let total_reg_bytes =
            (verify_decoy_reg.len() + provable_reg.len()) as u64;

        {
            let raw = open_raw_sqlite(&db_path);
            raw.execute_batch(V1_SQL).expect("apply v1");
            if legacy_version == 2 {
                raw.execute_batch(
                    "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
                )
                .expect("apply v2");
                raw.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at_ms)
                     VALUES (1, 'v1_initial', 100), (2, 'v2_verify_report_target_path', 101)",
                    [],
                )
                .expect("record v2");
            } else {
                raw.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at_ms)
                     VALUES (1, 'v1_initial', 100)",
                    [],
                )
                .expect("record v1");
            }
            raw.execute(
                "INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
                 VALUES (1, ?1, 1, 102)",
                [legacy_version],
            )
            .expect("seed schema_meta");
            raw.execute(
                "INSERT INTO quota_ledger (
                    ledger_id, total_limit_bytes, rollback_reserve_bytes,
                    used_regular_bytes, used_rollback_bytes, updated_at_ms
                 ) VALUES (1, ?1, ?2, ?3, ?4, 103)",
                rusqlite::params![
                    i64::try_from(DEFAULT_TOTAL_QUOTA_BYTES).expect("total"),
                    i64::try_from(DEFAULT_ROLLBACK_RESERVE_BYTES)
                        .expect("reserve"),
                    i64::try_from(total_reg_bytes).expect("reg"),
                    i64::try_from(total_rb_bytes).expect("rb"),
                ],
            )
            .expect("seed quota_ledger");

            for (hex, len, refs, pin) in [
                (&shared_pin_hex, shared_pin.len(), 1_i64, 1_i64),
                (&verify_decoy_reg_hex, verify_decoy_reg.len(), 1_i64, 0_i64),
                (&witness_pin_hex, witness_pin.len(), 1_i64, 1_i64),
                (&multi_ref_pin_hex, multi_ref_pin.len(), 2_i64, 1_i64),
                (&corrupt_pin_hex, corrupt_pin.len(), 1_i64, 1_i64),
                (&nested_wal_pin_hex, nested_wal_pin.len(), 1_i64, 1_i64),
                (&multi_scope_pin_hex, multi_scope_pin.len(), 1_i64, 1_i64),
                (&provable_pin_hex, provable_pin.len(), 1_i64, 1_i64),
                (&provable_reg_hex, provable_reg.len(), 1_i64, 0_i64),
            ] {
                raw.execute(
                    "INSERT INTO cas_objects (
                        sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, 104)",
                    rusqlite::params![
                        hex,
                        i64::try_from(len).expect("len"),
                        refs,
                        pin,
                    ],
                )
                .expect("seed cas_objects");
            }

            // Trigger A': committed WAL row in ws_other for shared_pin.
            raw.execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms
                 ) VALUES ('task-trig-a', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 105)",
                rusqlite::params![
                    ws_other.join("a.txt").to_string_lossy().as_ref(),
                    &shared_pin_hex,
                ],
            )
            .expect("seed trigger-a wal");

            // Non-CAS decoy tables on ws_other for verify_decoy_reg.
            raw.execute(
                "INSERT INTO task_scopes (
                    scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
                 ) VALUES ('scope-decoy-other', 'task-decoy-other', 'fs', ?1, '[]', 106)",
                rusqlite::params![ws_other.to_string_lossy().as_ref()],
            )
            .expect("seed decoy scope");
            raw.execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms
                 ) VALUES ('task-decoy-other', 1, ?1, NULL, ?2, 'committed', NULL, NULL, 107)",
                rusqlite::params![
                    ws_other.join("out.txt").to_string_lossy().as_ref(),
                    &verify_decoy_reg_hex,
                ],
            )
            .expect("seed decoy after wal");
            raw.execute(
                "INSERT INTO verify_reports (
                    run_id, task_id, artifact_sha256, wal_seq,
                    outcomes_json, stale_reason_json, created_at_ms
                 ) VALUES ('run-decoy-other', 'task-decoy-other', ?1, 1, '[]', NULL, 108)",
                rusqlite::params![&verify_decoy_reg_hex],
            )
            .expect("seed decoy verify report");

            // Hidden witness workspace recorded in task_scopes (NOT passed in known_cas_roots!).
            raw.execute(
                "INSERT INTO task_scopes (
                    scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
                 ) VALUES ('scope-hidden-witness', 'task-hidden-witness', 'fs', ?1, '[]', 109)",
                rusqlite::params![ws_witness.to_string_lossy().as_ref()],
            )
            .expect("seed hidden witness scope");

            // Trigger B: 2 WAL rows matching ref_count = 2.
            for seq in [1_i64, 2_i64] {
                raw.execute(
                    "INSERT INTO mutation_wal (
                        task_id, wal_seq, target_path, before_sha256, after_sha256,
                        intent_state, volume_id, file_id_hex, recorded_at_ms
                     ) VALUES ('task-trig-b', ?1, ?2, ?3, NULL, 'committed', NULL, NULL, 110)",
                    rusqlite::params![
                        seq,
                        ws_legacy.join("b.txt").to_string_lossy().as_ref(),
                        &multi_ref_pin_hex,
                    ],
                )
                .expect("seed trigger-b wal");
            }

            // Nested workspace WAL pointing inside ws_nested while only ws_legacy holds the blob.
            raw.execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms
                 ) VALUES ('task-nested', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 111)",
                rusqlite::params![
                    ws_nested.join("doc.txt").to_string_lossy().as_ref(),
                    &nested_wal_pin_hex,
                ],
            )
            .expect("seed nested wal");

            // Multi-scope nested task with 2 overlapping fs scopes containing target_path.
            raw.execute(
                "INSERT INTO task_scopes (
                    scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
                 ) VALUES ('scope-ms-1', 'task-multi-scope', 'fs', ?1, '[]', 112)",
                rusqlite::params![ws_legacy.to_string_lossy().as_ref()],
            )
            .expect("seed ms scope 1");
            raw.execute(
                "INSERT INTO task_scopes (
                    scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
                 ) VALUES ('scope-ms-2', 'task-multi-scope', 'fs', ?1, '[]', 113)",
                rusqlite::params![ws_nested.to_string_lossy().as_ref()],
            )
            .expect("seed ms scope 2");
            raw.execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms
                 ) VALUES ('task-multi-scope', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 114)",
                rusqlite::params![
                    ws_nested.join("ms.txt").to_string_lossy().as_ref(),
                    &multi_scope_pin_hex,
                ],
            )
            .expect("seed multi-scope wal");

            // Legitimate provable rollback pin WAL under ws_legacy.
            raw.execute(
                "INSERT INTO mutation_wal (
                    task_id, wal_seq, target_path, before_sha256, after_sha256,
                    intent_state, volume_id, file_id_hex, recorded_at_ms
                 ) VALUES ('task-prov-pin', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 115)",
                rusqlite::params![
                    ws_legacy.join("prov_pin.txt").to_string_lossy().as_ref(),
                    &provable_pin_hex,
                ],
            )
            .expect("seed prov pin wal");
        }

        // First open upgrades legacy DB to v3 (0 automatic guesses), validates fail-closed root args,
        // reconciles with known roots (intentionally omitting ws_witness to prove DB witness check),
        // seeds mixed v3 refs, then drops & reopens!
        let known_roots = vec![
            cas_legacy_dir.clone(),
            cas_other_dir.clone(),
            cas_nested_dir.clone(),
            ws_v3.join(".flowy").join("cas"),
        ];
        {
            let first_store = Arc::new(
                RuntimeStore::open(
                    &db_path,
                    BootId::new(format!("boot-recon-1-v{legacy_version}"))
                        .expect("valid boot"),
                    HostImmutableConfig::default(),
                )
                .expect("upgrade to v3"),
            );
            // Invalid relative root in known_cas_roots MUST fail closed with Err (never skipped).
            let bad_roots = vec![
                cas_legacy_dir.clone(),
                PathBuf::from("relative/unsafe/cas"),
            ];
            let err = CasStore::reconcile_unique_legacy_roots(
                &first_store,
                &bad_roots,
            )
            .expect_err("relative known_cas_root must fail closed");
            assert!(matches!(err, StoreError::InvalidCapabilityPath { .. }));

            // Reconcile with valid known_roots (including duplicate ws_legacy entry to test dedup).
            let mut dedup_roots = known_roots.clone();
            dedup_roots.push(ws_legacy.join(".").join(".flowy").join("cas"));
            let recon = CasStore::reconcile_unique_legacy_roots(
                &first_store,
                &dedup_roots,
            )
            .expect("reconcile unique legacy roots");
            assert_eq!(
                recon,
                LegacyCasAttributionReport {
                    attributed: 2,                 // provable_pin + provable_reg
                    skipped_ambiguous: 5, // shared_pin + verify_decoy_reg + witness_pin + nested_wal_pin + multi_scope_pin
                    skipped_multi_ref: 1, // multi_ref_pin (ref_count = 2)
                    skipped_missing_or_corrupt: 1, // corrupt_pin (same-length SHA-256 mismatch)
                }
            );

            // Seed shared v3 Regular + RollbackPinned copies in ws_v3 before reopen.
            let cas_v3_pre =
                CasStore::for_workspace(&ws_v3, Arc::clone(&first_store))
                    .expect("cas_v3_pre");
            cas_v3_pre
                .store_bytes(provable_pin, QuotaReservationKind::Regular)
                .expect("v3 regular over provable pin");
            cas_v3_pre
                .store_bytes(provable_reg, QuotaReservationKind::RollbackPinned)
                .expect("v3 pin over provable reg");
            cas_v3_pre
                .store_bytes(shared_pin, QuotaReservationKind::Regular)
                .expect("v3 regular over shared pin");
        }

        // Reopen database cleanly and verify all persisted attribution & fail-closed invariants.
        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new(format!("boot-recon-2-v{legacy_version}"))
                    .expect("valid boot"),
                HostImmutableConfig::default(),
            )
            .expect("reopen upgraded v3 DB"),
        );
        // Re-running reconciliation after reopen must be idempotent (0 new attributions).
        let recon_reopen =
            CasStore::reconcile_unique_legacy_roots(&store, &known_roots)
                .expect("re-reconcile after reopen");
        assert_eq!(recon_reopen.attributed, 0);

        let cas_legacy =
            CasStore::for_workspace(&ws_legacy, Arc::clone(&store))
                .expect("cas_legacy");
        let cas_other = CasStore::for_workspace(&ws_other, Arc::clone(&store))
            .expect("cas_other");
        let cas_nested =
            CasStore::for_workspace(&ws_nested, Arc::clone(&store))
                .expect("cas_nested");
        let cas_v3 = CasStore::for_workspace(&ws_v3, Arc::clone(&store))
            .expect("cas_v3");
        let all_gc_roots = vec![
            cas_legacy_dir,
            cas_other_dir,
            cas_witness_dir,
            cas_nested_dir,
            ws_v3.join(".flowy").join("cas"),
        ];

        // All 7 unattributed fail-closed digests have zero root rows for ws_legacy/ws_other/ws_nested
        // and reject every unauthorized release!
        for d in [
            &shared_pin_d,
            &witness_pin_d,
            &multi_ref_pin_d,
            &corrupt_pin_d,
            &nested_wal_pin_d,
            &multi_scope_pin_d,
        ] {
            assert!(cas_legacy.get_root_ref(d).expect("q leg").is_none());
            assert!(cas_other.get_root_ref(d).expect("q oth").is_none());
            assert!(cas_nested.get_root_ref(d).expect("q nes").is_none());
            assert!(!cas_legacy.release_rollback_pin(d).expect("leg noop"));
            assert!(!cas_other.release_rollback_pin(d).expect("oth noop"));
            assert!(!cas_nested.release_rollback_pin(d).expect("nes noop"));
            assert!(!cas_v3.release_rollback_pin(d).expect("v3 noop"));
        }
        assert_eq!(
            cas_other
                .release_ref(&verify_decoy_reg_d)
                .expect("other decoy reg must no-op"),
            1
        );
        assert_eq!(
            cas_legacy
                .release_ref(&verify_decoy_reg_d)
                .expect("unattributed reg must no-op"),
            1
        );

        // Release ws_v3's Regular ref on shared_pin (2 -> 1); duplicate release must no-op!
        assert_eq!(cas_v3.release_ref(&shared_pin_d).expect("v3 rel"), 1);
        assert_eq!(cas_v3.release_ref(&shared_pin_d).expect("v3 dup rel"), 1);

        // Wrong workspaces cannot release provable_pin or provable_reg even after reopen.
        assert!(!cas_other.release_rollback_pin(&provable_pin_d).expect("no"));
        assert!(!cas_v3.release_rollback_pin(&provable_pin_d).expect("no"));
        assert_eq!(
            cas_other
                .release_ref(&provable_reg_d)
                .expect("other reg no"),
            2
        );
        assert_eq!(cas_v3.release_ref(&provable_reg_d).expect("v3 reg no"), 2);

        // ws_v3 releases its own Regular ref on provable_pin & own RollbackPinned on provable_reg;
        // duplicate releases must NOT erode ws_legacy!
        assert_eq!(cas_v3.release_ref(&provable_pin_d).expect("v3 rel pin"), 1);
        assert_eq!(
            cas_v3.release_ref(&provable_pin_d).expect("v3 dup rel pin"),
            1
        );
        assert!(
            cas_v3
                .release_rollback_pin(&provable_reg_d)
                .expect("v3 rel own pin on reg")
        );
        assert!(
            !cas_v3
                .release_rollback_pin(&provable_reg_d)
                .expect("v3 dup rel own pin on reg")
        );

        // Multi-root GC cleans ws_v3's released copy of provable_pin while preserving all ws_legacy blobs!
        let gc_mid =
            CasStore::collect_garbage_across_roots(&store, &all_gc_roots, 0)
                .expect("mid gc");
        assert_eq!(gc_mid.reclaimed_bytes, 0);
        for d in [
            &shared_pin_d,
            &verify_decoy_reg_d,
            &witness_pin_d,
            &multi_ref_pin_d,
            &nested_wal_pin_d,
            &provable_pin_d,
            &provable_reg_d,
        ] {
            assert!(
                cas_legacy.verify_object(d).is_ok(),
                "ws_legacy blob must remain readable after wrong/v3 releases and GC"
            );
        }
        assert!(cas_nested.verify_object(&multi_scope_pin_d).is_ok());
        assert!(
            !flowy_core::fs::exists(cas_v3.object_path(&provable_pin_d))
                .unwrap_or(false),
            "ws_v3 unreferenced copy of provable_pin should be cleaned when ws_legacy is attributed"
        );

        // Legitimate owner ws_legacy releases its provable pin & provable regular ref (duplicates no-op).
        assert!(
            cas_legacy
                .release_rollback_pin(&provable_pin_d)
                .expect("ws_legacy releases own provable pin")
        );
        assert!(
            !cas_legacy
                .release_rollback_pin(&provable_pin_d)
                .expect("ws_legacy dup pin release no-op")
        );
        assert_eq!(
            cas_legacy
                .release_ref(&provable_reg_d)
                .expect("ws_legacy releases own provable reg"),
            0
        );
        assert_eq!(
            cas_legacy
                .release_ref(&provable_reg_d)
                .expect("ws_legacy dup reg release no-op"),
            0
        );

        let gc_final =
            CasStore::collect_garbage_across_roots(&store, &all_gc_roots, 0)
                .expect("final gc");
        assert_eq!(gc_final.unreferenced_reclaimed, 1);
        assert_eq!(gc_final.reclaimed_bytes, provable_reg.len() as u64);
        assert!(cas_legacy.get_object(&provable_pin_d).expect("q").is_none());
        assert!(cas_legacy.get_object(&provable_reg_d).expect("q").is_none());

        // All fail-closed unattributed objects remain readable & accounted in exact quotas!
        for d in [
            &shared_pin_d,
            &verify_decoy_reg_d,
            &witness_pin_d,
            &nested_wal_pin_d,
        ] {
            assert!(cas_legacy.verify_object(d).is_ok());
            assert_eq!(
                cas_legacy
                    .get_object(d)
                    .expect("q")
                    .expect("preserved")
                    .ref_count,
                1
            );
        }
        assert!(cas_legacy.verify_object(&multi_ref_pin_d).is_ok());
        assert_eq!(
            cas_legacy
                .get_object(&multi_ref_pin_d)
                .expect("q")
                .expect("preserved")
                .ref_count,
            2
        );
        assert!(cas_nested.verify_object(&multi_scope_pin_d).is_ok());
        assert_eq!(
            cas_legacy
                .get_object(&corrupt_pin_d)
                .expect("q")
                .expect("corrupt ledger row preserved")
                .ref_count,
            1
        );

        let snap = cas_legacy.quota_snapshot().expect("final quota");
        assert_eq!(snap.used_regular_bytes, verify_decoy_reg.len() as u64);
        assert_eq!(
            snap.used_rollback_bytes,
            (shared_pin.len()
                + witness_pin.len()
                + multi_ref_pin.len()
                + corrupt_pin.len()
                + nested_wal_pin.len()
                + multi_scope_pin.len()) as u64
        );
    }
}

#[test]
fn review_legacy_pin_shared_blob() {
    use flowy_agent_store::CasStore;

    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");

    let mut bad = 0;
    for duplicate in [false, true] {
        for legacy_version in [1_i64, 2_i64] {
            // Part A: Legacy plain ref (`pinned_for_rollback = 0`) + v3 RollbackPinned on same hash.
            let dir = ScratchDir::new(&format!("review-mix-v{legacy_version}"));
            let db_path = dir.path("shared_runtime.sqlite3");
            let ws_legacy = dir.path("ws_legacy");
            let ws_a = dir.path("ws_a");
            let ws_b = dir.path("ws_b");
            let ws_c = dir.path("ws_c");
            let cas_legacy_dir = ws_legacy.join(".flowy").join("cas");
            fs::create_dir_all(&cas_legacy_dir).expect("create ws_legacy cas");
            fs::create_dir_all(&ws_a).expect("create ws_a");
            fs::create_dir_all(&ws_b).expect("create ws_b");
            fs::create_dir_all(&ws_c).expect("create ws_c");

            let plain_bytes =
                b"legacy-plain-ref-mixed-with-v3-rollback-pin-same-hash";
            let plain_digest = ContentDigest::from_bytes(plain_bytes);
            let plain_hex = plain_digest.to_hex();
            fs::write(cas_legacy_dir.join(&plain_hex), plain_bytes)
                .expect("seed legacy plain blob");

            let legacy_pin_bytes =
                b"genuine-legacy-rollback-pin-cross-ws-protected";
            let legacy_pin_digest = ContentDigest::from_bytes(legacy_pin_bytes);
            let legacy_pin_hex = legacy_pin_digest.to_hex();
            fs::write(cas_legacy_dir.join(&legacy_pin_hex), legacy_pin_bytes)
                .expect("seed legacy pin blob");

            {
                let raw = open_raw_sqlite(&db_path);
                raw.execute_batch(V1_SQL).expect("apply v1");
                if legacy_version == 2 {
                    raw.execute_batch(
                        "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
                    )
                    .expect("apply v2");
                    raw.execute(
                        "INSERT INTO schema_migrations (version, name, applied_at_ms)
                         VALUES (1, 'v1_initial', 100), (2, 'v2_verify_report_target_path', 101)",
                        [],
                    )
                    .expect("record v2 migrations");
                } else {
                    raw.execute(
                        "INSERT INTO schema_migrations (version, name, applied_at_ms)
                         VALUES (1, 'v1_initial', 100)",
                        [],
                    )
                    .expect("record v1 migration");
                }
                raw.execute(
                    "INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
                     VALUES (1, ?1, 1, 102)",
                    [legacy_version],
                )
                .expect("seed schema_meta");
                raw.execute(
                    "INSERT INTO quota_ledger (
                        ledger_id, total_limit_bytes, rollback_reserve_bytes,
                        used_regular_bytes, used_rollback_bytes, updated_at_ms
                     ) VALUES (1, ?1, ?2, ?3, ?4, 103)",
                    rusqlite::params![
                        i64::try_from(DEFAULT_TOTAL_QUOTA_BYTES)
                            .expect("total"),
                        i64::try_from(DEFAULT_ROLLBACK_RESERVE_BYTES)
                            .expect("reserve"),
                        i64::try_from(plain_bytes.len()).expect("plain len"),
                        i64::try_from(legacy_pin_bytes.len()).expect("pin len"),
                    ],
                )
                .expect("seed quota_ledger");
                raw.execute(
                    "INSERT INTO cas_objects (
                        sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                     ) VALUES (?1, ?2, 1, 0, 104)",
                    rusqlite::params![
                        &plain_hex,
                        i64::try_from(plain_bytes.len()).expect("plain len"),
                    ],
                )
                .expect("seed legacy plain cas_objects");
                raw.execute(
                    "INSERT INTO cas_objects (
                        sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                     ) VALUES (?1, ?2, 1, 1, 105)",
                    rusqlite::params![
                        &legacy_pin_hex,
                        i64::try_from(legacy_pin_bytes.len()).expect("pin len"),
                    ],
                )
                .expect("seed legacy pinned cas_objects");
            }

            let store = Arc::new(
                RuntimeStore::open(
                    &db_path,
                    BootId::new(format!("boot-review-mix-v{legacy_version}"))
                        .expect("valid boot"),
                    HostImmutableConfig::default(),
                )
                .expect("upgrade to v3"),
            );
            let cas_legacy =
                CasStore::for_workspace(&ws_legacy, Arc::clone(&store))
                    .expect("cas_legacy");
            let cas_a = CasStore::for_workspace(&ws_a, Arc::clone(&store))
                .expect("cas_a");
            let cas_b = CasStore::for_workspace(&ws_b, Arc::clone(&store))
                .expect("cas_b");
            let cas_c = CasStore::for_workspace(&ws_c, Arc::clone(&store))
                .expect("cas_c");

            let roots = [
                ws_legacy.join(".flowy").join("cas"),
                ws_a.join(".flowy").join("cas"),
                ws_b.join(".flowy").join("cas"),
            ];
            let _ = (&cas_b, &cas_c);
            let h = &legacy_pin_digest;
            if duplicate {
                cas_a
                    .store_bytes(
                        legacy_pin_bytes,
                        QuotaReservationKind::RollbackPinned,
                    )
                    .expect("ws_a store pin");
                let _ = cas_a
                    .release_rollback_pin(h)
                    .expect("legitimate v3 release");
            } else {
                cas_a
                    .store_bytes(
                        legacy_pin_bytes,
                        QuotaReservationKind::Regular,
                    )
                    .expect("ws_a store reg");
            }
            let before = cas_legacy
                .get_object(h)
                .expect("q before")
                .expect("row before")
                .ref_count;
            let pins = cas_a
                .get_root_ref(h)
                .expect("q root")
                .expect("root row")
                .rollback_pin_count;
            assert_eq!(pins, 0);
            let returned = cas_a
                .release_rollback_pin(h)
                .expect("no local pin to release");
            let after = cas_legacy
                .get_object(h)
                .expect("q after")
                .map_or(0, |o| o.ref_count);
            if !duplicate {
                cas_a.release_ref(h).expect("release ws_a regular");
            }
            let gc = CasStore::collect_garbage_across_roots(&store, &roots, 0)
                .expect("multi-root gc");
            let legacy_readable = cas_legacy.verify_object(h).is_ok();
            let quota = cas_legacy
                .quota_snapshot()
                .expect("quota")
                .used_rollback_bytes;
            eprintln!(
                "OBS v{legacy_version} duplicate={duplicate} local_pins={pins} refs={before}->{after} returned={returned} gc_bytes={} legacy_readable={legacy_readable} rollback_quota={quota}",
                gc.reclaimed_bytes
            );
            if before != after
                || !legacy_readable
                || quota != legacy_pin_bytes.len() as u64
            {
                bad += 1;
            }
        }
    }
    assert_eq!(
        bad, 0,
        "unreleased legacy pins must survive a different root's no-op release and GC"
    );
}

#[test]
fn review_legacy_regular_shared_blob() {
    use flowy_agent_store::CasStore;

    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");

    let mut bad = 0;
    for duplicate in [false, true] {
        for legacy_version in [1_i64, 2_i64] {
            // Part A: Legacy plain ref (`pinned_for_rollback = 0`) + v3 RollbackPinned on same hash.
            let dir = ScratchDir::new(&format!("review-mix-v{legacy_version}"));
            let db_path = dir.path("shared_runtime.sqlite3");
            let ws_legacy = dir.path("ws_legacy");
            let ws_a = dir.path("ws_a");
            let ws_b = dir.path("ws_b");
            let ws_c = dir.path("ws_c");
            let cas_legacy_dir = ws_legacy.join(".flowy").join("cas");
            fs::create_dir_all(&cas_legacy_dir).expect("create ws_legacy cas");
            fs::create_dir_all(&ws_a).expect("create ws_a");
            fs::create_dir_all(&ws_b).expect("create ws_b");
            fs::create_dir_all(&ws_c).expect("create ws_c");

            let plain_bytes =
                b"legacy-plain-ref-mixed-with-v3-rollback-pin-same-hash";
            let plain_digest = ContentDigest::from_bytes(plain_bytes);
            let plain_hex = plain_digest.to_hex();
            fs::write(cas_legacy_dir.join(&plain_hex), plain_bytes)
                .expect("seed legacy plain blob");

            let legacy_pin_bytes =
                b"genuine-legacy-rollback-pin-cross-ws-protected";
            let legacy_pin_digest = ContentDigest::from_bytes(legacy_pin_bytes);
            let legacy_pin_hex = legacy_pin_digest.to_hex();
            fs::write(cas_legacy_dir.join(&legacy_pin_hex), legacy_pin_bytes)
                .expect("seed legacy pin blob");

            {
                let raw = open_raw_sqlite(&db_path);
                raw.execute_batch(V1_SQL).expect("apply v1");
                if legacy_version == 2 {
                    raw.execute_batch(
                        "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
                    )
                    .expect("apply v2");
                    raw.execute(
                        "INSERT INTO schema_migrations (version, name, applied_at_ms)
                         VALUES (1, 'v1_initial', 100), (2, 'v2_verify_report_target_path', 101)",
                        [],
                    )
                    .expect("record v2 migrations");
                } else {
                    raw.execute(
                        "INSERT INTO schema_migrations (version, name, applied_at_ms)
                         VALUES (1, 'v1_initial', 100)",
                        [],
                    )
                    .expect("record v1 migration");
                }
                raw.execute(
                    "INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
                     VALUES (1, ?1, 1, 102)",
                    [legacy_version],
                )
                .expect("seed schema_meta");
                raw.execute(
                    "INSERT INTO quota_ledger (
                        ledger_id, total_limit_bytes, rollback_reserve_bytes,
                        used_regular_bytes, used_rollback_bytes, updated_at_ms
                     ) VALUES (1, ?1, ?2, ?3, ?4, 103)",
                    rusqlite::params![
                        i64::try_from(DEFAULT_TOTAL_QUOTA_BYTES)
                            .expect("total"),
                        i64::try_from(DEFAULT_ROLLBACK_RESERVE_BYTES)
                            .expect("reserve"),
                        i64::try_from(plain_bytes.len()).expect("plain len"),
                        i64::try_from(legacy_pin_bytes.len()).expect("pin len"),
                    ],
                )
                .expect("seed quota_ledger");
                raw.execute(
                    "INSERT INTO cas_objects (
                        sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                     ) VALUES (?1, ?2, 1, 0, 104)",
                    rusqlite::params![
                        &plain_hex,
                        i64::try_from(plain_bytes.len()).expect("plain len"),
                    ],
                )
                .expect("seed legacy plain cas_objects");
                raw.execute(
                    "INSERT INTO cas_objects (
                        sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                     ) VALUES (?1, ?2, 1, 1, 105)",
                    rusqlite::params![
                        &legacy_pin_hex,
                        i64::try_from(legacy_pin_bytes.len()).expect("pin len"),
                    ],
                )
                .expect("seed legacy pinned cas_objects");
            }

            let store = Arc::new(
                RuntimeStore::open(
                    &db_path,
                    BootId::new(format!("boot-review-mix-v{legacy_version}"))
                        .expect("valid boot"),
                    HostImmutableConfig::default(),
                )
                .expect("upgrade to v3"),
            );
            let cas_legacy =
                CasStore::for_workspace(&ws_legacy, Arc::clone(&store))
                    .expect("cas_legacy");
            let cas_a = CasStore::for_workspace(&ws_a, Arc::clone(&store))
                .expect("cas_a");
            let cas_b = CasStore::for_workspace(&ws_b, Arc::clone(&store))
                .expect("cas_b");
            let cas_c = CasStore::for_workspace(&ws_c, Arc::clone(&store))
                .expect("cas_c");

            let roots = [
                ws_legacy.join(".flowy").join("cas"),
                ws_a.join(".flowy").join("cas"),
                ws_b.join(".flowy").join("cas"),
            ];
            let _ = (&cas_b, &cas_c);
            let h = &plain_digest;
            if duplicate {
                cas_a
                    .store_bytes(plain_bytes, QuotaReservationKind::Regular)
                    .expect("ws_a store reg");
                assert_eq!(cas_a.release_ref(h).expect("ws_a release reg"), 1);
            }
            let before = cas_legacy
                .get_object(h)
                .expect("q before")
                .expect("row before")
                .ref_count;
            let pins = cas_a
                .get_root_ref(h)
                .expect("q root")
                .map_or(0, |r| r.ref_count);
            assert_eq!(pins, 0);
            let returned =
                cas_a.release_ref(h).expect("no local regular reference");
            let after = cas_legacy
                .get_object(h)
                .expect("q after")
                .map_or(0, |o| o.ref_count);

            let gc = CasStore::collect_garbage_across_roots(&store, &roots, 0)
                .expect("multi-root gc");
            let legacy_readable = cas_legacy.verify_object(h).is_ok();
            let quota = cas_legacy
                .quota_snapshot()
                .expect("quota")
                .used_regular_bytes;
            eprintln!(
                "OBS v{legacy_version} duplicate={duplicate} local_refs={pins} refs={before}->{after} returned={returned} gc_bytes={} legacy_readable={legacy_readable} regular_quota={quota}",
                gc.reclaimed_bytes
            );
            if before != after
                || !legacy_readable
                || quota != plain_bytes.len() as u64
            {
                bad += 1;
            }
        }
    }
    assert_eq!(
        bad, 0,
        "unreleased legacy regular references must survive a different root's no-op release and GC"
    );
}

#[test]
fn r3_distinct_workspace_keys() {
    use flowy_agent_store::CasStore;
    let dir = ScratchDir::new("r3-keys");
    let store = Arc::new(
        RuntimeStore::open(
            dir.path("db.sqlite3"),
            BootId::new("r3-keys").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("open store"),
    );
    let mut failures = 0;
    for special in [false, true] {
        #[cfg(windows)]
        let pair = ("team-\u{0130}", "team-i\u{0307}");
        #[cfg(not(windows))]
        let pair = ("team\\client", "team/client");
        let (a, b) = if special { pair } else { ("team-A", "team-B") };
        let wa = dir.path(a);
        let wb = dir.path(b);
        fs::create_dir_all(&wa).expect("create wa");
        fs::create_dir_all(&wb).expect("create wb");
        fs::write(wa.join("marker"), b"first").expect("write marker");
        assert!(
            !flowy_core::fs::exists(wb.join("marker")).expect("check marker"),
            "requires distinct physical directories"
        );
        let ca = CasStore::for_workspace(&wa, Arc::clone(&store)).expect("ca");
        let cb = CasStore::for_workspace(&wb, Arc::clone(&store)).expect("cb");
        let bytes = if special { b"first1" } else { b"first2" };
        let h = ca
            .store_bytes(bytes, QuotaReservationKind::Regular)
            .expect("store regular")
            .digest;
        assert!(ca.verify_object(&h).is_ok());
        assert!(cb.verify_object(&h).is_err());
        let wrong = cb.release_ref(&h).expect("wrong release_ref");
        let roots =
            [wa.join(".flowy").join("cas"), wb.join(".flowy").join("cas")];
        let gc = CasStore::collect_garbage_across_roots(&store, &roots, 0)
            .expect("gc");
        let ok = ca.verify_object(&h).is_ok();
        let same = ca.cas_root_key() == cb.cas_root_key();
        eprintln!(
            "OBS distinct regular special={special} same_key={same} remaining={wrong} reclaimed={} owner_readable={ok}",
            gc.reclaimed_bytes
        );
        if !ok || wrong != 1 || same {
            failures += 1;
        }
        let h = ca
            .store_bytes(
                if special { b"pinned1" } else { b"pinned2" },
                QuotaReservationKind::RollbackPinned,
            )
            .expect("store pinned")
            .digest;
        assert!(ca.verify_object(&h).is_ok());
        assert!(cb.verify_object(&h).is_err());
        let released = cb
            .release_rollback_pin(&h)
            .expect("wrong release_rollback_pin");
        let count = ca
            .get_object(&h)
            .expect("get obj")
            .map_or(0, |r| r.ref_count);
        let ok = ca.verify_object(&h).is_ok();
        eprintln!(
            "OBS distinct pinned special={special} same_key={same} released={released} remaining={count} owner_readable={ok}"
        );
        if released || count != 1 || !ok {
            failures += 1;
        }
    }
    assert_eq!(failures, 0);
}

#[test]
fn r3_wal_conflict() {
    use flowy_agent_store::CasStore;
    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");
    for conflict in [false, true] {
        let dir = ScratchDir::new("r3-wal");
        let db = dir.path("db.sqlite3");
        let (wa, wb) = (dir.path("one"), dir.path("two"));
        let roots =
            [wa.join(".flowy").join("cas"), wb.join(".flowy").join("cas")];
        for root in &roots {
            fs::create_dir_all(root).expect("create root");
        }
        let bytes = b"wal-legacy";
        let digest = ContentDigest::from_bytes(bytes);
        let h = digest.to_hex();
        fs::write(roots[0].join(&h), bytes).expect("seed blob");
        {
            let raw = open_raw_sqlite(&db);
            raw.execute_batch(V1_SQL).expect("apply v1");
            raw.execute("INSERT INTO schema_meta VALUES (1,1,1,111)", [])
                .expect("seed meta");
            raw.execute(
                "INSERT INTO schema_migrations VALUES (1,'v1_initial',111)",
                [],
            )
            .expect("seed mig");
            raw.execute("INSERT INTO cas_objects VALUES (?1,10,1,1,111)", [&h])
                .expect("seed cas");
            raw.execute(
                "INSERT INTO quota_ledger VALUES (1,1073741824,134217728,0,10,111)",
                [],
            )
            .expect("seed quota");
            for (i, base) in
                [&wa, if conflict { &wb } else { &wa }].iter().enumerate()
            {
                let p = base.join("doc.txt").to_string_lossy().into_owned();
                let seq = i64::try_from(i + 1).expect("wal seq");
                raw.execute(
                    "INSERT INTO mutation_wal(task_id,wal_seq,target_path,before_sha256,intent_state,recorded_at_ms) VALUES ('r3',?1,?2,?3,'committed',111)",
                    rusqlite::params![seq, p, &h],
                )
                .expect("seed wal");
            }
        }
        let open = || {
            Arc::new(
                RuntimeStore::open(
                    &db,
                    BootId::new("r3-wal").expect("valid boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open store"),
            )
        };
        let report = {
            let store = open();
            CasStore::reconcile_unique_legacy_roots(&store, &roots)
                .expect("reconcile")
        };
        let store = open();
        let a = CasStore::for_workspace(&wa, Arc::clone(&store)).expect("a");
        let b = CasStore::for_workspace(&wb, Arc::clone(&store)).expect("b");
        assert!(!b.release_rollback_pin(&digest).expect("b rel"));
        let vacated = a.release_rollback_pin(&digest).expect("a rel");
        CasStore::collect_garbage_across_roots(&store, &roots, 0).expect("gc");
        let readable = a.verify_object(&digest).is_ok();
        eprintln!(
            "OBS wal conflict={conflict} attributed={} skipped={} released={vacated} readable={readable}",
            report.attributed, report.skipped_ambiguous
        );
        assert_eq!(report.attributed, usize::from(!conflict));
        assert_eq!(report.skipped_ambiguous, usize::from(conflict));
        assert_eq!(readable, conflict);
        assert_eq!(vacated, !conflict);
    }
}

#[test]
fn distinct_os_cas_roots_survive_reopen_swapped_gc_order_and_shared_hash_legacy_reconcile()
 {
    use flowy_agent_store::{CasStore, LegacyCasAttributionReport};

    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");

    let dir = ScratchDir::new("os-distinct-roots-full");
    let db_path = dir.path("shared_runtime.sqlite3");

    // 1. OS-distinct physical directories that naive text folding or Unix `\`->`/` would collide.
    #[cfg(windows)]
    let (name_a, name_b) = ("ws-team-\u{0130}", "ws-team-i\u{0307}");
    #[cfg(not(windows))]
    let (name_a, name_b) = ("ws-team\\client", "ws-team/client");

    let wa = dir.path(name_a);
    let wb = dir.path(name_b);
    let cas_a_dir = wa.join(".flowy").join("cas");
    let cas_b_dir = wb.join(".flowy").join("cas");
    fs::create_dir_all(&cas_a_dir).expect("create wa cas");
    fs::create_dir_all(&cas_b_dir).expect("create wb cas");
    fs::write(wa.join("identity.marker"), b"alpha").expect("write marker");
    assert!(
        !flowy_core::fs::exists(wb.join("identity.marker"))
            .expect("probe marker"),
        "wa and wb must be physically distinct directories"
    );

    // On Unix, also verify backslash+dot literal filename boundary (e.g. `team\..` and `team\.`)
    // is accepted as a legal directory name and stays distinct from sibling paths.
    #[cfg(not(windows))]
    {
        let unix_bs_dir = dir.path("team\\..");
        let unix_bs_dot = dir.path("team\\.");
        fs::create_dir_all(&unix_bs_dir).expect("create unix team\\..");
        fs::create_dir_all(&unix_bs_dot).expect("create unix team\\.");
        let mem_store = Arc::new(
            RuntimeStore::open_in_memory(
                BootId::new("boot-unix-bs").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("open mem store"),
        );
        let c1 = CasStore::for_workspace(&unix_bs_dir, Arc::clone(&mem_store))
            .expect("unix dir containing literal backslash+dotdot must open");
        let c2 = CasStore::for_workspace(&unix_bs_dot, Arc::clone(&mem_store))
            .expect("unix dir containing literal backslash+dot must open");
        assert_ne!(c1.cas_root_key(), c2.cas_root_key());
        let rec = c1
            .store_bytes(b"unix-bs-payload", QuotaReservationKind::Regular)
            .expect("store in team\\..");
        assert_eq!(c2.release_ref(&rec.digest).expect("wrong rel"), 1);
        let gc = CasStore::collect_garbage_across_roots(
            &mem_store,
            &[
                unix_bs_dot.join(".flowy").join("cas"),
                unix_bs_dir.join(".flowy").join("cas"),
            ],
            0,
        )
        .expect("gc unix bs roots");
        assert_eq!(gc.reclaimed_bytes, 0);
        assert!(c1.verify_object(&rec.digest).is_ok());
    }

    // On Windows, verify genuine same-directory Unicode case alias (`Team-Übung` vs `team-übung`)
    // unifies cleanly while distinct Unicode directories (`team-İ` vs `team-i̇`) stay separate.
    #[cfg(windows)]
    {
        let u_dir = dir.path("Team-\u{00dc}bung");
        fs::create_dir_all(&u_dir).expect("create unicode dir");
        let u_lower = dir.path("team-\u{00fc}bung");
        let mem_store = Arc::new(
            RuntimeStore::open_in_memory(
                BootId::new("boot-win-uni-alias").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("open mem"),
        );
        let cu1 = CasStore::for_workspace(&u_dir, Arc::clone(&mem_store))
            .expect("open Team-Übung");
        let cu2 = CasStore::for_workspace(&u_lower, Arc::clone(&mem_store))
            .expect("open team-übung alias");
        assert_eq!(
            cu1.cas_root_key(),
            cu2.cas_root_key(),
            "same NTFS directory under Unicode case alias must share one canonical key"
        );
    }

    // 2. Seed legacy v2 DB with two single-ref objects:
    //    - `shared_legacy`: identical bytes on disk in BOTH distinct roots `wa` AND `wb` -> MUST fail closed!
    //    - `unique_a_legacy`: present ONLY in `wa`, with WAL under `wa` and task_scopes listing BOTH `wa` and `wb` -> MUST attribute to `wa` only!
    let shared_legacy = b"legacy-shared-across-two-distinct-special-roots";
    let shared_legacy_d = ContentDigest::from_bytes(shared_legacy);
    let shared_legacy_hex = shared_legacy_d.to_hex();
    fs::write(cas_a_dir.join(&shared_legacy_hex), shared_legacy)
        .expect("seed shared in wa");
    fs::write(cas_b_dir.join(&shared_legacy_hex), shared_legacy)
        .expect("seed shared in wb");

    let unique_a_legacy = b"legacy-unique-to-special-root-wa-only";
    let unique_a_legacy_d = ContentDigest::from_bytes(unique_a_legacy);
    let unique_a_legacy_hex = unique_a_legacy_d.to_hex();
    fs::write(cas_a_dir.join(&unique_a_legacy_hex), unique_a_legacy)
        .expect("seed unique in wa");

    let initial_rb_quota = (shared_legacy.len() + unique_a_legacy.len()) as u64;
    {
        let raw = open_raw_sqlite(&db_path);
        raw.execute_batch(V1_SQL).expect("v1");
        raw.execute_batch(
            "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
        )
        .expect("v2");
        raw.execute(
            "INSERT INTO schema_migrations (version, name, applied_at_ms)
             VALUES (1, 'v1_initial', 100), (2, 'v2_verify_report_target_path', 101)",
            [],
        )
        .expect("migs");
        raw.execute(
            "INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
             VALUES (1, 2, 1, 102)",
            [],
        )
        .expect("meta");
        raw.execute(
            "INSERT INTO quota_ledger (
                ledger_id, total_limit_bytes, rollback_reserve_bytes,
                used_regular_bytes, used_rollback_bytes, updated_at_ms
             ) VALUES (1, ?1, ?2, 0, ?3, 103)",
            rusqlite::params![
                i64::try_from(DEFAULT_TOTAL_QUOTA_BYTES).expect("total"),
                i64::try_from(DEFAULT_ROLLBACK_RESERVE_BYTES).expect("res"),
                i64::try_from(initial_rb_quota).expect("rb"),
            ],
        )
        .expect("quota");
        for (hex, len) in [
            (&shared_legacy_hex, shared_legacy.len()),
            (&unique_a_legacy_hex, unique_a_legacy.len()),
        ] {
            raw.execute(
                "INSERT INTO cas_objects (
                    sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms
                 ) VALUES (?1, ?2, 1, 1, 104)",
                rusqlite::params![hex, i64::try_from(len).expect("len")],
            )
            .expect("seed cas");
        }
        // Task has BOTH wa and wb as fs scopes; WAL targets wa/doc.txt.
        // Scope matching must NOT collide wa and wb!
        raw.execute(
            "INSERT INTO task_scopes (
                scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms
             ) VALUES ('scope-a', 'task-special', 'fs', ?1, '[]', 105),
                      ('scope-b', 'task-special', 'fs', ?2, '[]', 106)",
            rusqlite::params![
                wa.to_string_lossy().as_ref(),
                wb.to_string_lossy().as_ref(),
            ],
        )
        .expect("seed scopes");
        raw.execute(
            "INSERT INTO mutation_wal (
                task_id, wal_seq, target_path, before_sha256, after_sha256,
                intent_state, volume_id, file_id_hex, recorded_at_ms
             ) VALUES ('task-special', 1, ?1, ?2, NULL, 'committed', NULL, NULL, 107)",
            rusqlite::params![
                wa.join("doc.txt").to_string_lossy().as_ref(),
                &unique_a_legacy_hex,
            ],
        )
        .expect("seed wal");
    }

    let roots_ab = [cas_a_dir.clone(), cas_b_dir.clone()];
    let roots_ba = [cas_b_dir.clone(), cas_a_dir.clone()];
    let dotted_a = wa.join(".").join(".flowy").join("cas");

    // 3. Upgrade DB, reconcile with both distinct roots (+ dotted duplicate of wa),
    //    and store v3 Regular + RollbackPinned blobs before closing DB.
    let v3_reg_bytes = b"v3-regular-isolated-across-reopen";
    let v3_pin_bytes = b"v3-pinned-isolated-across-reopen";
    let v3_shared_bytes = b"v3-shared-hash-two-distinct-roots";
    let (v3_reg_d, v3_pin_d, v3_shared_d);
    {
        let store1 = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("boot-os-keys-1").expect("boot1"),
                HostImmutableConfig::default(),
            )
            .expect("open store1"),
        );
        let recon = CasStore::reconcile_unique_legacy_roots(
            &store1,
            &[cas_a_dir.clone(), dotted_a.clone(), cas_b_dir.clone()],
        )
        .expect("reconcile special roots");
        assert_eq!(
            recon,
            LegacyCasAttributionReport {
                attributed: 1,        // unique_a_legacy -> wa ONLY
                skipped_ambiguous: 1, // shared_legacy in BOTH wa & wb must NOT collapse to 1 root!
                skipped_multi_ref: 0,
                skipped_missing_or_corrupt: 0,
            }
        );

        let ca = CasStore::for_workspace(&wa, Arc::clone(&store1)).expect("ca");
        let cb = CasStore::for_workspace(&wb, Arc::clone(&store1)).expect("cb");
        assert_ne!(ca.cas_root_key(), cb.cas_root_key());
        v3_reg_d = ca
            .store_bytes(v3_reg_bytes, QuotaReservationKind::Regular)
            .expect("store v3 reg")
            .digest;
        v3_pin_d = ca
            .store_bytes(v3_pin_bytes, QuotaReservationKind::RollbackPinned)
            .expect("store v3 pin")
            .digest;
        v3_shared_d = ca
            .store_bytes(v3_shared_bytes, QuotaReservationKind::Regular)
            .expect("store shared in wa")
            .digest;
        let rec_b = cb
            .store_bytes(v3_shared_bytes, QuotaReservationKind::Regular)
            .expect("store shared in wb");
        assert_eq!(rec_b.ref_count, 2);
        assert_eq!(ca.list_object_roots(&v3_shared_d).expect("roots").len(), 2);
    }

    // 4. Reopen DB cleanly: verify wrong-root isolation, swapped GC root order [A, B] & [B, A],
    //    cross-workspace same-hash release, and legitimate legacy release + quota consistency.
    let store2 = Arc::new(
        RuntimeStore::open(
            &db_path,
            BootId::new("boot-os-keys-2").expect("boot2"),
            HostImmutableConfig::default(),
        )
        .expect("reopen store2"),
    );
    let ca = CasStore::for_workspace(&wa, Arc::clone(&store2)).expect("ca2");
    let cb = CasStore::for_workspace(&wb, Arc::clone(&store2)).expect("cb2");
    let ca_dotted =
        CasStore::open(dotted_a.clone(), Arc::clone(&store2)).expect("dotted");
    assert_eq!(ca.cas_root_key(), ca_dotted.cas_root_key());
    assert_ne!(ca.cas_root_key(), cb.cas_root_key());

    // Wrong workspace `cb` attempts release on all of `wa`'s blobs after reopen -> all no-op!
    assert_eq!(cb.release_ref(&v3_reg_d).expect("cb reg noop"), 1);
    assert!(!cb.release_rollback_pin(&v3_pin_d).expect("cb pin noop"));
    assert!(
        !cb.release_rollback_pin(&unique_a_legacy_d)
            .expect("cb unique legacy noop")
    );
    assert!(
        !cb.release_rollback_pin(&shared_legacy_d)
            .expect("cb shared legacy noop")
    );
    assert!(
        !ca.release_rollback_pin(&shared_legacy_d)
            .expect("ca shared legacy fail-closed noop")
    );

    // Swap GC order ([A, B] AND [B, A] AND with dotted alias): all `wa` blobs & shared legacy survive!
    for gc_roots in [
        roots_ab.as_slice(),
        roots_ba.as_slice(),
        &[dotted_a, cas_b_dir, cas_a_dir],
    ] {
        let gc = CasStore::collect_garbage_across_roots(&store2, gc_roots, 0)
            .expect("swapped gc");
        assert_eq!(gc.reclaimed_bytes, 0);
        for d in [
            &v3_reg_d,
            &v3_pin_d,
            &v3_shared_d,
            &unique_a_legacy_d,
            &shared_legacy_d,
        ] {
            assert!(ca.verify_object(d).is_ok());
        }
        assert!(cb.verify_object(&v3_shared_d).is_ok());
        assert!(cb.verify_object(&shared_legacy_d).is_ok());
    }

    // Release ONLY `cb`'s copy of `v3_shared_d` (2 -> 1), then run GC in swapped order [B, A] and [A, B]:
    // `cb`'s disk copy is reclaimed while `ca`'s copy stays 100% readable!
    assert_eq!(cb.release_ref(&v3_shared_d).expect("cb rel own shared"), 1);
    let gc_ba = CasStore::collect_garbage_across_roots(&store2, &roots_ba, 0)
        .expect("gc [B, A]");
    assert_eq!(gc_ba.reclaimed_bytes, 0);
    assert!(ca.verify_object(&v3_shared_d).is_ok());
    assert!(
        !flowy_core::fs::exists(cb.object_path(&v3_shared_d)).unwrap_or(false),
        "wb unreferenced copy must be cleaned while wa copy stays alive"
    );
    let gc_ab = CasStore::collect_garbage_across_roots(&store2, &roots_ab, 0)
        .expect("gc [A, B]");
    assert_eq!(gc_ab.reclaimed_bytes, 0);
    assert!(ca.verify_object(&v3_shared_d).is_ok());

    // Legitimate owner `ca` releases `unique_a_legacy`, `v3_pin_d`, `v3_reg_d`, `v3_shared_d`;
    // only `shared_legacy` remains preserved fail-closed with exact quota!
    assert!(
        ca.release_rollback_pin(&unique_a_legacy_d)
            .expect("rel unique")
    );
    assert!(ca.release_rollback_pin(&v3_pin_d).expect("rel v3 pin"));
    assert_eq!(ca.release_ref(&v3_reg_d).expect("rel v3 reg"), 0);
    assert_eq!(ca.release_ref(&v3_shared_d).expect("rel v3 shared"), 0);
    let gc_final =
        CasStore::collect_garbage_across_roots(&store2, &roots_ba, 0)
            .expect("final gc");
    assert_eq!(
        gc_final.reclaimed_bytes,
        (v3_reg_bytes.len() + v3_shared_bytes.len()) as u64
    );
    assert!(ca.verify_object(&shared_legacy_d).is_ok());
    assert!(cb.verify_object(&shared_legacy_d).is_ok());
    let snap = ca.quota_snapshot().expect("final quota");
    assert_eq!(snap.used_regular_bytes, 0);
    assert_eq!(snap.used_rollback_bytes, shared_legacy.len() as u64);
}

#[test]
fn v4_migration_creates_wal_rollback_pins_from_v3_and_enforces_fks() {
    let dir = ScratchDir::new("v4-wal-rollback-pins");
    let db_path = dir.path("runtime.sqlite3");

    // Seed an authentic v3 database (with existing cas_objects, cas_object_roots, and mutation_wal)
    // before opening RuntimeStore to prove append-only v3 -> v4 upgrade preserves all rows cleanly.
    let raw_v3 = open_raw_sqlite(&db_path);
    raw_v3
        .execute_batch(include_str!("../src/schema/v1_initial.sql"))
        .expect("apply v1");
    raw_v3
        .execute_batch(
            "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
        )
        .expect("apply v2");
    raw_v3
        .execute_batch(include_str!(
            "../src/schema/v3_cas_roots_and_indexes.sql"
        ))
        .expect("apply v3");
    raw_v3
        .execute_batch(
            "PRAGMA foreign_keys = ON;
             INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES
                 (1, 'v1_initial', 1000),
                 (2, 'v2_verify_report_target_path', 1000),
                 (3, 'v3_cas_roots_and_indexes', 1000);
             INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
                 VALUES (1, 3, 1, 1000);
             INSERT INTO quota_ledger (
                 ledger_id, total_limit_bytes, rollback_reserve_bytes,
                 used_regular_bytes, used_rollback_bytes, updated_at_ms
             ) VALUES (1, 1073741824, 134217728, 0, 12, 1000);
             INSERT INTO cas_objects (sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms)
                 VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 12, 1, 1, 1000);
             INSERT INTO cas_object_roots (sha256, cas_root, ref_count, rollback_pin_count, created_at_ms, updated_at_ms)
                 VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '/v3/ws/.flowy/cas', 1, 1, 1000, 1000);
             INSERT INTO mutation_wal (task_id, wal_seq, target_path, before_sha256, after_sha256, intent_state, recorded_at_ms)
                 VALUES ('task-v3', 1, '/v3/ws/a.txt', 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', NULL, 'prepared', 1000);",
        )
        .expect("seed v3 data");
    raw_v3.execute_batch("CREATE TRIGGER interrupt_upgrade BEFORE UPDATE OF min_reader_version ON schema_meta
        BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
    let err = RuntimeStore::open(
        &db_path,
        BootId::new("interruption").unwrap(),
        HostImmutableConfig::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("interrupted"), "{err:?}");
    let previous: (i64,i64,i64,i64) = raw_v3.query_row(
        "SELECT current_version,min_reader_version,
         (SELECT COUNT(*) FROM schema_migrations WHERE version=4),
         (SELECT COUNT(*) FROM sqlite_master WHERE name='wal_rollback_pins') FROM schema_meta",[],
         |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    assert_eq!(previous, (3, 1, 0, 0));
    raw_v3
        .execute_batch("DROP TRIGGER interrupt_upgrade")
        .unwrap();

    let store = RuntimeStore::open(
        &db_path,
        BootId::new("boot-v4-upgrade").expect("valid boot"),
        HostImmutableConfig::default(),
    )
    .expect("upgrade v3 -> current");
    assert_eq!(
        store.schema_metadata().current_version,
        flowy_agent_store::CURRENT_SCHEMA_VERSION
    );
    assert_eq!(
        store.schema_metadata().min_reader_version,
        flowy_agent_store::CURRENT_SCHEMA_VERSION
    );
    drop(store);

    let conn = open_raw_sqlite(&db_path);
    enable_v4_fixture_writes(&conn);
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");

    let integrity: String = conn
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .expect("integrity check");
    assert_eq!(integrity, "ok");

    let fk_errors: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check;", [], |r| {
            r.get(0)
        })
        .expect("fk check");
    assert_eq!(fk_errors, 0);

    let v4_name: String = conn
        .query_row(
            "SELECT name FROM schema_migrations WHERE version = 4",
            [],
            |r| r.get(0),
        )
        .expect("v4 migration recorded");
    assert_eq!(v4_name, "v4_wal_rollback_pins");

    let pin_indexes = sqlite_table_indexes(&conn, "wal_rollback_pins");
    assert!(
        pin_indexes.iter().any(|(_, cols)| cols
            == &vec!["sha256".to_owned(), "cas_root".to_owned()]),
        "expected index on wal_rollback_pins(sha256, cas_root), got {pin_indexes:?}"
    );

    // Pre-v4 rows remain intact and unbackfilled (zero auto-guessing).
    let existing_vouchers: i64 = conn
        .query_row("SELECT COUNT(*) FROM wal_rollback_pins", [], |r| r.get(0))
        .expect("count vouchers");
    assert_eq!(existing_vouchers, 0);

    // Inserting a voucher referencing missing mutation_wal or cas_object_roots fails FK.
    assert!(
        conn.execute(
            "INSERT INTO wal_rollback_pins (task_id, wal_seq, sha256, cas_root, created_at_ms)
             VALUES ('missing-task', 1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '/v3/ws/.flowy/cas', 2000)",
            [],
        )
        .is_err(),
        "voucher without matching mutation_wal must fail FK"
    );
    assert!(
        conn.execute(
            "INSERT INTO wal_rollback_pins (task_id, wal_seq, sha256, cas_root, created_at_ms)
             VALUES ('task-v3', 1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '/other/ws/.flowy/cas', 2000)",
            [],
        )
        .is_err(),
        "voucher without matching cas_object_roots must fail FK"
    );

    // Valid voucher insert succeeds, and blocks deleting cas_object_roots via ON DELETE RESTRICT.
    conn.execute(
        "INSERT INTO wal_rollback_pins (task_id, wal_seq, sha256, cas_root, created_at_ms)
         VALUES ('task-v3', 1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '/v3/ws/.flowy/cas', 2000)",
        [],
    )
    .expect("valid voucher insert");
    // This handle was opened on v3 and never passed through the v4 open check.
    for statement in [
        "UPDATE cas_object_roots SET rollback_pin_count=0 WHERE rollback_pin_count=1",
        "INSERT INTO mutation_wal(task_id,wal_seq,target_path,before_sha256,intent_state,recorded_at_ms)
         SELECT 'stale',1,target_path,before_sha256,'prepared',2000 FROM mutation_wal",
    ] {
        let err=raw_v3.execute(statement,[]).unwrap_err();
        assert!(err.to_string().contains("flowy_store_writer_version"),"{err:?}");
    }
    drop(raw_v3);
    assert!(
        conn.execute(
            "DELETE FROM cas_object_roots WHERE sha256 = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' AND cas_root = '/v3/ws/.flowy/cas'",
            [],
        )
        .is_err(),
        "deleting cas_object_roots while live voucher exists must fail ON DELETE RESTRICT"
    );

    // Deleting mutation_wal cascades voucher cleanup via ON DELETE CASCADE.
    conn.execute(
        "DELETE FROM mutation_wal WHERE task_id = 'task-v3' AND wal_seq = 1",
        [],
    )
    .expect("delete wal cascades voucher");
    let remaining_vouchers: i64 = conn
        .query_row("SELECT COUNT(*) FROM wal_rollback_pins", [], |r| r.get(0))
        .expect("count vouchers after cascade");
    assert_eq!(remaining_vouchers, 0);
}

#[test]
fn v4_fresh_and_preview_databases_enforce_writer_floor_on_reopen() {
    let dir = ScratchDir::new("v4-reentry");
    let db = dir.path("runtime.sqlite3");
    let open = || {
        RuntimeStore::open(
            &db,
            BootId::new("reopen").unwrap(),
            HostImmutableConfig::default(),
        )
        .unwrap()
    };
    assert_eq!(
        open().schema_metadata().min_reader_version,
        flowy_agent_store::CURRENT_SCHEMA_VERSION
    );
    let raw = open_raw_sqlite(&db);
    raw.execute_batch(
        "DROP TRIGGER v4_mutation_wal_insert;
         DROP TRIGGER v5_mutation_wal_insert;
         UPDATE schema_meta SET min_reader_version=1",
    )
    .unwrap();
    for _ in 0..2 {
        assert_eq!(
            open().schema_metadata().min_reader_version,
            flowy_agent_store::CURRENT_SCHEMA_VERSION
        );
        let err=raw.execute("INSERT INTO mutation_wal(task_id,wal_seq,target_path,intent_state,recorded_at_ms)
                      VALUES ('stale',1,'/target','prepared',1000)",[]).unwrap_err();
        assert!(
            err.to_string().contains("flowy_store_writer_version"),
            "{err:?}"
        );
    }
}

#[test]
fn v5_triggers_block_stale_connection_writes_to_rollback_plans_and_vouchers() {
    let dir = ScratchDir::new("v5-rollback-plans-guard");
    let db = dir.path("runtime.sqlite3");
    let store = RuntimeStore::open(
        &db,
        BootId::new("boot-v5-guard").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open store");
    drop(store);

    // 1. Pre-v4 connection (no writer_version function registered) is blocked on rollback_plans.
    let stale_unregistered = open_raw_sqlite(&db);
    let plan_err = stale_unregistered.execute(
        "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms)
         VALUES ('rb-stale-v3', 'task-stale', 0, 1, 'planned', NULL, 1000)",
        [],
    );
    assert!(
        plan_err.as_ref().is_err_and(|e| e
            .to_string()
            .contains("flowy_store_writer_version")),
        "unregistered stale connection must be blocked from writing rollback_plans: {plan_err:?}"
    );

    // 2. Old v4 connection (flowy_store_writer_version() == 4) is blocked on ALL 10 protected tables.
    let stale_v4 = open_raw_sqlite(&db);
    register_fixture_writer_version(&stale_v4, 4);
    for sql in [
        "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms)
         VALUES ('rb-stale-v4', 'task-stale', 0, 1, 'planned', NULL, 1000)",
        "INSERT INTO mutation_wal (task_id, wal_seq, target_path, intent_state, recorded_at_ms)
         VALUES ('task-stale-v4', 1, '/tmp/a', 'prepared', 1000)",
        "INSERT INTO cas_object_roots (sha256, cas_root, ref_count, rollback_pin_count, created_at_ms, updated_at_ms)
         VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '/tmp/ws/.flowy/cas', 1, 1, 1000, 1000)",
        "INSERT INTO wal_rollback_pins (task_id, wal_seq, sha256, cas_root, created_at_ms, writer_protocol)
         VALUES ('task-stale-v4', 1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '/tmp/ws/.flowy/cas', 1000, 4)",
        "INSERT INTO cas_objects (sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms)
         VALUES ('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 4, 1, 0, 1000)",
        "UPDATE quota_ledger SET used_rollback_bytes = 0 WHERE ledger_id = 1",
        "INSERT INTO work_queue (task_id, session_id, status, priority, payload_json, created_at_ms, updated_at_ms)
         VALUES ('task-stale-wq', 'sess-stale', 'queued', 0, '{}', 1000, 1000)",
        "INSERT INTO task_scopes (scope_id, task_id, resource_kind, root_locator, members_json, created_at_ms)
         VALUES ('scope-stale', 'task-stale', 'fs', '/tmp/ws', '[]', 1000)",
        "INSERT INTO verify_reports (run_id, task_id, wal_seq, artifact_sha256, outcomes_json, created_at_ms)
         VALUES ('run-stale', 'task-stale', 1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', '[]', 1000)",
        "INSERT INTO approval_tickets (ticket_id, task_id, action_kind, reversibility, boot_id, issued_mono_ms, expires_mono_ms, status)
         VALUES ('tkt-stale', 'task-stale', 'write', 'reversible_local_write', 'boot-stale', 1, 2, 'pending')",
    ] {
        let err = stale_v4
            .execute(sql, [])
            .expect_err("v4 writer must be rejected by v5 trigger");
        assert!(
            err.to_string().contains("v5 store writer"),
            "expected v5 trigger message for `{sql}`, got: {err:?}"
        );
    }

    // 3. Stale v4 `DELETE FROM cas_objects` MUST NOT cascade-wipe `cas_object_roots`.
    let ws = dir.path("ws-cascade");
    std::fs::create_dir_all(&ws).expect("create ws");
    let store_v5 = Arc::new(
        RuntimeStore::open(
            &db,
            BootId::new("boot-v5-cascade").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("reopen v5"),
    );
    let cas = flowy_agent_store::CasStore::for_workspace(&ws, store_v5)
        .expect("open cas");
    let rec = cas
        .store_bytes(
            b"cascade-protected-regular",
            flowy_agent_store::QuotaReservationKind::Regular,
        )
        .expect("store regular");
    let sha = rec.digest.to_hex();
    let del_err = stale_v4
        .execute("DELETE FROM cas_objects WHERE sha256 = ?1", [&sha])
        .expect_err("v4 DELETE FROM cas_objects must be blocked");
    assert!(
        del_err.to_string().contains("v5 store writer"),
        "expected v5 trigger message on cas_objects DELETE, got: {del_err:?}"
    );
    let remaining: i64 = stale_v4
        .query_row(
            "SELECT COUNT(*) FROM cas_object_roots WHERE sha256 = ?1",
            [&sha],
            |r| r.get(0),
        )
        .expect("count roots");
    assert_eq!(
        remaining, 1,
        "cas_object_roots must survive blocked v4 DELETE"
    );
}

#[test]
fn v4_database_upgrades_to_v5_preserving_vouchers_at_protocol_4_and_blocking_stale_v4_writes()
 {
    const V1_SQL: &str = include_str!("../src/schema/v1_initial.sql");
    const V3_SQL: &str =
        include_str!("../src/schema/v3_cas_roots_and_indexes.sql");
    const V4_SQL: &str = include_str!("../src/schema/v4_wal_rollback_pins.sql");

    let dir = ScratchDir::new("v4-to-v5-upgrade");
    let db_path = dir.path("runtime.sqlite3");
    let sha =
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    // Build an authentic Schema v4 database and keep an open v4 writer connection.
    let stale_v4 = open_raw_sqlite(&db_path);
    register_fixture_writer_version(&stale_v4, 4);
    stale_v4
        .execute_batch("PRAGMA foreign_keys = ON;")
        .expect("fk on");
    stale_v4.execute_batch(V1_SQL).expect("v1");
    stale_v4
        .execute_batch(
            "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
        )
        .expect("v2");
    stale_v4.execute_batch(V3_SQL).expect("v3");
    stale_v4.execute_batch(V4_SQL).expect("v4");
    stale_v4
        .execute_batch(
            "INSERT INTO schema_migrations (version, name, applied_at_ms) VALUES
                (1, 'v1_initial', 100),
                (2, 'v2_verify_report_target_path', 101),
                (3, 'v3_cas_object_roots', 102),
                (4, 'v4_wal_rollback_pins', 103);
             INSERT INTO schema_meta (id, current_version, min_reader_version, updated_at_ms)
                VALUES (1, 4, 4, 104);
             INSERT INTO quota_ledger (ledger_id, total_limit_bytes, rollback_reserve_bytes, used_regular_bytes, used_rollback_bytes, updated_at_ms)
                VALUES (1, 536870912, 134217728, 0, 12, 105);",
        )
        .expect("seed v4 meta");
    stale_v4
        .execute(
            "INSERT INTO cas_objects (sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms)
             VALUES (?1, 12, 1, 1, 106)",
            [sha],
        )
        .expect("seed cas_objects");
    stale_v4
        .execute(
            "INSERT INTO cas_object_roots (sha256, cas_root, ref_count, rollback_pin_count, created_at_ms, updated_at_ms)
             VALUES (?1, '/v4/ws/.flowy/cas', 1, 1, 106, 106)",
            [sha],
        )
        .expect("seed cas_object_roots");
    stale_v4
        .execute(
            "INSERT INTO mutation_wal (task_id, wal_seq, target_path, before_sha256, after_sha256, intent_state, volume_id, file_id_hex, recorded_at_ms)
             VALUES ('task-v4-pre', 1, '/v4/ws/doc.txt', ?1, NULL, 'prepared', NULL, NULL, 107)",
            [sha],
        )
        .expect("seed wal");
    stale_v4
        .execute(
            "INSERT INTO wal_rollback_pins (task_id, wal_seq, sha256, cas_root, created_at_ms)
             VALUES ('task-v4-pre', 1, ?1, '/v4/ws/.flowy/cas', 108)",
            [sha],
        )
        .expect("seed v4 voucher");
    stale_v4
        .execute(
            "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms)
             VALUES ('rb-v4-pre', 'task-v4-pre', 0, 1, 'planned', NULL, 109)",
            [],
        )
        .expect("seed v4 plan");

    // Interrupted upgrade rollback safety: fail mid-v5 update -> DB remains cleanly at v4.
    stale_v4
        .execute_batch(
            "CREATE TRIGGER interrupt_v5_upgrade
             BEFORE UPDATE OF min_reader_version ON schema_meta
             BEGIN SELECT RAISE(ABORT, 'v5_interrupted'); END;",
        )
        .expect("install interrupt trigger");
    let err = RuntimeStore::open(
        &db_path,
        BootId::new("boot-v5-interrupted").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect_err("interrupted v5 upgrade must roll back");
    assert!(err.to_string().contains("v5_interrupted"), "{err:?}");
    let pre_state: (i64, i64, i64) = stale_v4
        .query_row(
            "SELECT current_version, min_reader_version,
                    (SELECT COUNT(*) FROM schema_migrations WHERE version = 5)
             FROM schema_meta WHERE id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("read pre-upgrade state");
    assert_eq!(pre_state, (4, 4, 0));
    stale_v4
        .execute_batch("DROP TRIGGER interrupt_v5_upgrade;")
        .expect("drop interrupt trigger");

    // Upgrade from v4 through v5 to the current schema succeeds atomically.
    let store = RuntimeStore::open(
        &db_path,
        BootId::new("boot-v5-upgrade").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("upgrade from v4");
    assert_eq!(
        store.schema_metadata().current_version,
        flowy_agent_store::CURRENT_SCHEMA_VERSION
    );
    assert_eq!(
        store.schema_metadata().min_reader_version,
        flowy_agent_store::INITIAL_MIN_READER_VERSION
    );
    drop(store);

    let conn = open_raw_sqlite(&db_path);
    enable_v4_fixture_writes(&conn);
    conn.execute_batch("PRAGMA foreign_keys = ON;").expect("fk");
    let integrity: String = conn
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .expect("integrity");
    assert_eq!(integrity, "ok");
    let fk_errors: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check;", [], |r| {
            r.get(0)
        })
        .expect("fk check");
    assert_eq!(fk_errors, 0);

    // Pre-v5 voucher defaults strictly to writer_protocol = 4 (fail-closed against v5 auto-abort).
    let pre_proto: i64 = conn
        .query_row(
            "SELECT writer_protocol FROM wal_rollback_pins WHERE task_id = 'task-v4-pre' AND wal_seq = 1",
            [],
            |r| r.get(0),
        )
        .expect("query pre-v5 voucher protocol");
    assert_eq!(pre_proto, 4);

    // CHECK constraint rejects writer_protocol < 4.
    assert!(
        conn.execute(
            "UPDATE wal_rollback_pins SET writer_protocol = 3 WHERE task_id = 'task-v4-pre' AND wal_seq = 1",
            [],
        )
        .is_err(),
        "writer_protocol < 4 must violate CHECK constraint"
    );

    // Already-open stale v4 connection is blocked across UPDATE/DELETE/INSERT on all 4 tables.
    for sql in [
        "UPDATE cas_object_roots SET rollback_pin_count = 0 WHERE cas_root = '/v4/ws/.flowy/cas'",
        "UPDATE mutation_wal SET intent_state = 'failed' WHERE task_id = 'task-v4-pre'",
        "DELETE FROM wal_rollback_pins WHERE task_id = 'task-v4-pre'",
        "UPDATE rollback_plans SET state = 'failed' WHERE plan_id = 'rb-v4-pre'",
        "DELETE FROM rollback_plans WHERE plan_id = 'rb-v4-pre'",
    ] {
        let err = stale_v4
            .execute(sql, [])
            .expect_err("already-open v4 handle must be blocked post-upgrade");
        assert!(
            err.to_string().contains("v5 store writer"),
            "expected v5 trigger block for `{sql}`, got: {err:?}"
        );
    }
    drop(stale_v4);

    // A future reader floor must still fail closed.
    let future = flowy_agent_store::READER_SCHEMA_VERSION + 1;
    conn.execute(
        "UPDATE schema_meta SET current_version = ?1, min_reader_version = ?1 WHERE id = 1",
        [future],
    )
    .expect("bump future min_reader_version");
    drop(conn);
    let downgrade_err = RuntimeStore::open(
        &db_path,
        BootId::new("boot-v5-downgrade").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect_err("reader must reject a future min_reader_version");
    assert!(
        matches!(
            downgrade_err,
            flowy_agent_store::StoreError::SchemaMismatch {
                db_min_reader_version,
                reader_version: flowy_agent_store::READER_SCHEMA_VERSION,
            } if db_min_reader_version == future
        ),
        "expected SchemaMismatch, got {downgrade_err:?}"
    );
}
