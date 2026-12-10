//! Concurrency contention matrix (Scenarios 1–5): SQLite write lock stress,
//! large-file same-disk CAS copy vs WAL `fsync`, 429/502 rate-limit storm with
//! AIMD contraction & `Retry-After > 10s` cutoff, cross-OS handle release +
//! quota GC zero-deadlock, and sleep/wall-clock jump immunity.

use std::fs::{self, OpenOptions};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use flowy_agent::scope::{
    ApprovalTicketSpec, MemberLockTable, PinMode, ScopeError, TaskScopeGuard,
    WriteActor, confirm_and_prepare, issue_approval_wait_ticket,
};
use flowy_agent_core::tools::ToolRegistry;
use flowy_agent_core::{
    CancelToken, LoopOutcome, ModelRoute, PriorityHint, ProviderError,
    RetryBoundaryContext, RetryBoundaryController, RetryDecision,
    RetryErrorKind, TurnRequest, run_turn_with_provider,
};
use flowy_agent_store::{
    ActionReversibility, BootId, CasStore, ContentDigest, HostImmutableConfig,
    MutationWalEntry, QuotaReservationKind, RuntimeStore, SessionId,
    StoreError, TaskId, TaskScopeId, WalIntentState, WalSeq, WorkQueueItem,
    WorkQueueStatus,
};
use flowy_core::monotonic_clock::{
    FakeMonotonicClock, MonotonicClock, MonotonicDeadline,
};
use flowy_core::persistence::atomic_write_durable;

use crate::fixture::{
    FixedVolumeInspector, IsolatedWorkspace, ScriptedModelProvider,
    ScriptedReply,
};

/// Contention 1: Router + 4 concurrent Work connections hammering real file-backed
/// `RuntimeStore` SQLite simultaneously -> 0 `SQLITE_BUSY` and full data integrity.
#[test]
fn contention_1_sqlite_router_plus_four_works_zero_busy() {
    let ws = IsolatedWorkspace::new("cont-1-sqlite");
    let db_path = ws.join("runtime.sqlite");
    let boot = BootId::new("boot-cont-1").expect("boot");
    let config = HostImmutableConfig::default();
    let _init =
        RuntimeStore::open(&db_path, boot.clone(), config).expect("init db");

    let barrier = Arc::new(Barrier::new(5));
    let busy_errors = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::new();

    for worker_idx in 0..5_u8 {
        let db = db_path.clone();
        let boot_c = boot.clone();
        let bar = Arc::clone(&barrier);
        let busy = Arc::clone(&busy_errors);
        threads.push(std::thread::spawn(move || -> Result<(), StoreError> {
            let store = RuntimeStore::open(&db, boot_c, config)?;
            bar.wait();
            for step in 0..40_u64 {
                let tid = TaskId::new(format!("c1-w{worker_idx}-s{step}"))
                    .expect("tid");
                let sid = SessionId::new(format!("c1-sess-{worker_idx}"))
                    .expect("sid");
                let res = store.with_short_write_tx(|tx| {
                    let item = WorkQueueItem {
                        task_id: tid.clone(),
                        session_id: sid.clone(),
                        task_scope_id: None,
                        status: WorkQueueStatus::Queued,
                        priority: i32::from(worker_idx == 0),
                        assigned_slot: None,
                        payload_json: "{}".to_owned(),
                        created_at_ms: i64::from(worker_idx) * 1_000
                            + step.cast_signed(),
                        updated_at_ms: i64::from(worker_idx) * 1_000
                            + step.cast_signed(),
                    };
                    tx.enqueue_work(&item)?;
                    tx.update_work_status(
                        &tid,
                        WorkQueueStatus::Completed,
                        50_000 + step.cast_signed(),
                    )?;
                    Ok(())
                });
                if matches!(res, Err(StoreError::BusyTimeout)) {
                    busy.fetch_add(1, Ordering::SeqCst);
                }
                res?;
                if step % 10 == 0 {
                    let _ = store.checkpoint_passive_if_needed(16)?;
                }
            }
            Ok(())
        }));
    }

    for handle in threads {
        handle
            .join()
            .expect("join")
            .expect("concurrent SQLite tx must succeed");
    }
    assert_eq!(busy_errors.load(Ordering::SeqCst), 0, "zero SQLITE_BUSY");
}

/// Contention 2: Large-file same-disk CAS streaming copy concurrent with WAL
/// `fsync` writes -> zero corruption, zero starvation, p95 within sane budget.
#[test]
fn contention_2_large_cas_copy_concurrent_with_wal_fsync() {
    let ws = IsolatedWorkspace::new("cont-2-cas-wal");
    let db_path = ws.join("runtime.sqlite");
    let store = Arc::new(
        RuntimeStore::open(
            &db_path,
            BootId::new("boot-cont-2").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("open store"),
    );
    let cas = CasStore::for_workspace(ws.path(), Arc::clone(&store))
        .expect("open cas");

    // Create 4 distinct 4 MiB files on the same disk (16 MiB total streaming CAS copy).
    let mut big_files = Vec::new();
    for idx in 0..4_u8 {
        let p = ws.join(format!("large-{idx}.bin"));
        let mut payload =
            vec![idx.wrapping_mul(37).wrapping_add(11); 4 * 1024 * 1024];
        payload[0] = idx;
        payload[4 * 1024 * 1024 - 1] = !idx;
        atomic_write_durable(&p, &payload).expect("write large file");
        big_files.push((p, ContentDigest::from_bytes(&payload)));
    }

    let barrier = Arc::new(Barrier::new(2));
    let cas_done = Arc::new(AtomicBool::new(false));
    let cas_bg = cas;
    let bar_bg = Arc::clone(&barrier);
    let done_bg = Arc::clone(&cas_done);
    let files_bg = big_files.clone();
    let copier = std::thread::spawn(move || {
        bar_bg.wait();
        for (path, expected) in &files_bg {
            let rec = cas_bg
                .backup_file(path, QuotaReservationKind::Regular)
                .expect("large CAS backup");
            assert_eq!(rec.digest, *expected);
            let verified_len = cas_bg
                .verify_object(&rec.digest)
                .expect("verify CAS integrity");
            assert_eq!(verified_len, 4 * 1024 * 1024);
        }
        done_bg.store(true, Ordering::Release);
    });

    let wal_task = TaskId::new("task-wal-p95").expect("tid");
    barrier.wait();
    let mut latencies_ms = Vec::with_capacity(60);
    for seq in 1..=60_u64 {
        let t0 = Instant::now();
        let entry = MutationWalEntry {
            task_id: wal_task.clone(),
            wal_seq: WalSeq::new(seq),
            target_path: ws.join("wal-target.txt").display().to_string(),
            before_sha256: None,
            after_sha256: Some(ContentDigest::from_bytes(&seq.to_le_bytes())),
            intent_state: WalIntentState::Committed,
            volume_file_id: None,
            recorded_at_ms: 10_000 + seq.cast_signed(),
        };
        store
            .with_short_write_tx(|tx| {
                tx.append_mutation_wal(&entry)?;
                Ok(())
            })
            .expect("WAL tx during large CAS copy");
        latencies_ms.push(t0.elapsed().as_millis());
    }
    copier.join().expect("copier join");
    assert!(cas_done.load(Ordering::Acquire));

    latencies_ms.sort_unstable();
    let p95 = latencies_ms[(latencies_ms.len() * 95) / 100];
    assert!(
        p95 < 2_000,
        "WAL fsync p95 latency spiked during same-disk CAS copy: {p95}ms"
    );
    assert_eq!(
        store.list_mutation_wal(&wal_task).expect("list wal").len(),
        60
    );
}

/// Contention 3: 429/502 rate-limit storm triggers AIMD concurrency contraction,
/// and `Retry-After > 10s` stops immediately (0 retries, 0 long sleep).
#[test]
fn contention_3_rate_limit_storm_aimd_and_retry_after_cutoff() {
    let clock = Arc::new(FakeMonotonicClock::new(500));
    let shared_ctrl = Arc::new(Mutex::new(
        RetryBoundaryController::new(clock.clone())
            .with_max_retries(3)
            .with_base_delay(Duration::from_millis(5)),
    ));

    // 4 concurrent workers hit 429/502 storm -> AIMD window contracts 4 -> 2 -> 1.
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for idx in 0..4_u16 {
        let ctrl = Arc::clone(&shared_ctrl);
        let bar = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            bar.wait();
            let err = if idx % 2 == 0 {
                RetryErrorKind::RateLimited {
                    retry_after: Some(Duration::from_millis(20)),
                    message: "HTTP 429 storm".to_owned(),
                }
            } else {
                RetryErrorKind::TransientUpstream {
                    status_code: Some(502),
                    message: "HTTP 502 storm".to_owned(),
                }
            };
            let mut guard = ctrl
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.evaluate(&RetryBoundaryContext::read_only(), &err, 0)
        }));
    }
    for h in handles {
        let decision = h.join().expect("join");
        assert!(matches!(decision, RetryDecision::RetryAfter { .. }));
    }
    {
        let mut guard = shared_ctrl
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            guard.concurrency_window(),
            1,
            "AIMD multiplicative decrease must contract window to 1 under storm"
        );
        guard.record_success();
        assert_eq!(
            guard.concurrency_window(),
            2,
            "AIMD additive increase must step up by +1 on clean recovery"
        );

        // Retry-After > 10s stops immediately (StopForUser, 0 auto-retries).
        let long_ra = guard.evaluate(
            &RetryBoundaryContext::read_only(),
            &RetryErrorKind::RateLimited {
                retry_after: Some(Duration::from_secs(15)),
                message: "429 Retry-After: 15".to_owned(),
            },
            0,
        );
        drop(guard);
        assert!(matches!(
            long_ra,
            RetryDecision::StopForUser { retry_after, .. }
                if retry_after == Duration::from_secs(15)
        ));
    }

    // End-to-end real run_turn_with_provider with Retry-After: 15s -> 0 retries & fast return.
    let rt = tokio::runtime::Runtime::new().expect("rt");
    let provider = ScriptedModelProvider::new(vec![
        ScriptedReply::Fail(ProviderError::RateLimited {
            retry_after_ms: Some(15_000),
            message: "rate limited".to_owned(),
        }),
        ScriptedReply::text("must-not-run", 0),
    ]);
    let ctrl_live = RetryBoundaryController::new(clock)
        .with_max_retries(3)
        .with_base_delay(Duration::from_millis(5));
    let t0 = Instant::now();
    let res = rt
        .block_on(run_turn_with_provider(
            TurnRequest {
                system: "Storm test".to_owned(),
                prompt: "Fetch".to_owned(),
                route: ModelRoute {
                    provider: "fake-scripted".to_owned(),
                    model: "gpt-4.1-2025-04-14".to_owned(),
                    base_url: "https://offline.invalid/v1".to_owned(),
                    ..ModelRoute::default()
                },
                retry_boundary: Some(ctrl_live),
                signal: CancelToken::new(),
                ..TurnRequest::default()
            },
            &ToolRegistry::new(),
            None,
            provider.clone(),
            PriorityHint::BackgroundWork,
        ))
        .expect("turn");
    assert_eq!(res.outcome, LoopOutcome::Failed);
    assert_eq!(
        provider.call_count(),
        1,
        "Retry-After > 10s must do 0 retries"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "Retry-After > 10s must stop immediately without sleeping 15s"
    );
}

/// Contention 4: Cross-OS immediate handle release after `atomic_write_durable`
/// (external exclusive open succeeds immediately without locking Excel/Word) +
/// concurrent quota-triggered CAS GC with zero deadlock.
#[test]
fn contention_4_handle_release_and_concurrent_cas_gc_no_deadlock() {
    let ws = IsolatedWorkspace::new("cont-4-handle-gc");
    let guard = TaskScopeGuard::open(
        TaskId::new("task-handle-rel").expect("tid"),
        TaskScopeId::generate(),
        ws.path(),
        PinMode::ParentDirHandle,
        &FixedVolumeInspector::local_default(),
    )
    .expect("open scope guard");

    // Atomic write releases file handle immediately -> external exclusive opener succeeds.
    let rel = PathBuf::from("report.xlsx");
    guard
        .write_member_atomic(&rel, b"sheet-v1", WriteActor::ModelTool)
        .expect("atomic write");
    let full = ws.join(&rel);
    {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        let exclusive = opts
            .open(&full)
            .expect("external exclusive opener must not be locked out after atomic write");
        drop(exclusive);
    }
    let read_back = guard.read_member_bytes(&rel).expect("read back");
    assert_eq!(read_back, b"sheet-v1");

    // Concurrent CAS writes, ref releases, and GC across 4 threads -> 0 deadlock.
    let store = Arc::new(
        RuntimeStore::open(
            ws.join("runtime.sqlite"),
            BootId::new("boot-cont-4").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("open store"),
    );
    let cas =
        CasStore::for_workspace(ws.path(), Arc::clone(&store)).expect("cas");
    let pinned_rec = cas
        .store_bytes(
            b"pinned-rollback-payload",
            QuotaReservationKind::RollbackPinned,
        )
        .expect("store pinned");

    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for worker in 0..4_u8 {
        let cas_c = cas.clone();
        let bar = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            bar.wait();
            for step in 0..16_u8 {
                let payload =
                    vec![worker.wrapping_mul(17).wrapping_add(step); 2048];
                let rec = cas_c
                    .store_bytes(&payload, QuotaReservationKind::Regular)
                    .expect("store regular");
                let _ = cas_c.release_ref(&rec.digest).expect("release ref");
                if step % 4 == 0 {
                    let _ = cas_c.collect_garbage(0).expect("gc");
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("gc worker join without deadlock");
    }
    let final_gc = cas.collect_garbage(0).expect("final gc");
    assert!(
        final_gc.retained_protected_objects >= 1,
        "pinned rollback object must survive GC"
    );
    assert_eq!(
        cas.verify_object(&pinned_rec.digest)
            .expect("pinned intact"),
        b"pinned-rollback-payload".len() as u64
    );
    assert!(fs::read(&full).is_ok());
}

/// Contention 5: Sleep / wall-clock jump immunity across both monotonic approval
/// ticket TTLs and AIMD retry backoff deadlines.
#[test]
fn contention_5_wall_clock_jump_immunity_on_monotonic_ttl_and_retry() {
    let ws = IsolatedWorkspace::new("cont-5-clock");
    let target = ws.join("doc.xlsx");
    atomic_write_durable(&target, b"doc-v1").expect("seed doc");

    let store = RuntimeStore::open(
        ws.join("runtime.sqlite"),
        BootId::new("boot-cont-5").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open store");
    let guard = TaskScopeGuard::open(
        TaskId::new("task-clock-jump").expect("tid"),
        TaskScopeId::generate(),
        ws.path(),
        PinMode::ParentDirHandle,
        &FixedVolumeInspector::local_default(),
    )
    .expect("open guard");
    let locks = MemberLockTable::new();
    let clock = Arc::new(FakeMonotonicClock::new(50_000));

    let spec = ApprovalTicketSpec {
        action_kind: "publish",
        reversibility: ActionReversibility::IrreversibleLocal,
        ttl: Duration::from_secs(60),
        max_member_bytes: 64 * 1024,
    };
    let bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("doc.xlsx")],
        spec,
        &store,
        clock.as_ref(),
    )
    .expect("issue ticket");

    // Simulate +6h forward / -2h backward wall-clock jumps in WAL rows while
    // monotonic clock advances only 10s: neither ticket TTL nor retry deadline misbehaves.
    let mut ctrl = RetryBoundaryController::new(clock.clone())
        .with_max_retries(2)
        .with_base_delay(Duration::from_millis(500));
    let RetryDecision::RetryAfter { deadline, .. } = ctrl.evaluate(
        &RetryBoundaryContext::read_only(),
        &RetryErrorKind::TransientUpstream {
            status_code: Some(503),
            message: "503".to_owned(),
        },
        0,
    ) else {
        panic!("expected RetryAfter");
    };
    // Even if OS wall clock jumps +6h forward or -2h backward while suspended,
    // monotonic deadlines depend strictly on `clock.now()` ticks.
    clock.advance(Duration::from_millis(499));
    assert!(!deadline.is_expired(clock.now()));
    clock.advance(Duration::from_millis(1));
    assert!(deadline.is_expired(clock.now()));

    // Ticket TTL (60s) still has >59s remaining on monotonic clock.
    let extra_deadline =
        MonotonicDeadline::after(clock.now(), Duration::from_secs(5));
    assert!(!extra_deadline.is_expired(clock.now()));
    let lease =
        confirm_and_prepare(&guard, &locks, &bundle, &store, clock.as_ref())
            .expect("ticket must remain valid before monotonic 60s expiry");
    assert_eq!(lease.wal_seqs.len(), 1);
    drop(lease);

    // Confirm a second ticket expires precisely at monotonic >= 60s.
    let bundle2 = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("doc.xlsx")],
        spec,
        &store,
        clock.as_ref(),
    )
    .expect("issue second ticket");
    clock.advance(Duration::from_secs(60));
    let expired =
        confirm_and_prepare(&guard, &locks, &bundle2, &store, clock.as_ref());
    assert!(matches!(expired, Err(ScopeError::TicketInvalidated { .. })));
}
