//! Unit and hostile tests for the 4-slot homogeneous Work pool, memory pressure
//! throttling, 16-task bounded SQLite `work_queue`, `ScopedBusinessWrite`
//! isolation, and host-only terminal `done` verification gate.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_agent_store::{
    DEFAULT_MAX_QUEUED_WORK, HostImmutableConfig, StoreError, WorkQueueStatus,
};

use super::work_pool::{
    MEMORY_PRESSURE_THRESHOLD_PERCENT, MemoryPressureProbe,
    WORK_POOL_MAX_SLOTS, WorkPoolCoordinator,
    effective_concurrency_for_pressure, evaluate_host_terminal_done,
    parse_linux_meminfo_available_percent,
};

struct FixedMemoryProbe(Option<u8>);

impl MemoryPressureProbe for FixedMemoryProbe {
    fn available_memory_percent(&self) -> Option<u8> {
        self.0
    }
}

fn scratch_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-work-pool-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn memory_pressure_probe_and_linux_meminfo_parser_handle_positive_and_hostile_inputs()
 {
    assert_eq!(WORK_POOL_MAX_SLOTS, 4);
    assert_eq!(MEMORY_PRESSURE_THRESHOLD_PERCENT, 15);

    // Positive: normal / boundary / pressure / severe pressure / clamp checks.
    assert_eq!(effective_concurrency_for_pressure(4, None), 4);
    assert_eq!(effective_concurrency_for_pressure(4, Some(40)), 4);
    assert_eq!(effective_concurrency_for_pressure(4, Some(15)), 4);
    assert_eq!(effective_concurrency_for_pressure(99, Some(60)), 4);
    assert_eq!(effective_concurrency_for_pressure(4, Some(14)), 2);
    assert_eq!(effective_concurrency_for_pressure(4, Some(8)), 2);
    assert_eq!(effective_concurrency_for_pressure(4, Some(7)), 1);
    assert_eq!(effective_concurrency_for_pressure(4, Some(0)), 1);
    assert_eq!(effective_concurrency_for_pressure(1, Some(80)), 1);
    assert_eq!(effective_concurrency_for_pressure(0, Some(80)), 1);

    // Positive /proc/meminfo parsing.
    let valid_low = "MemTotal:       16000000 kB\nMemFree:         500000 kB\nMemAvailable:    2000000 kB\n";
    assert_eq!(parse_linux_meminfo_available_percent(valid_low), Some(12));
    let valid_high =
        "MemTotal:       16000000 kB\nMemAvailable:    8000000 kB\n";
    assert_eq!(parse_linux_meminfo_available_percent(valid_high), Some(50));

    // Hostile /proc/meminfo inputs fail closed to None (never panic or divide by zero).
    assert_eq!(parse_linux_meminfo_available_percent(""), None);
    assert_eq!(
        parse_linux_meminfo_available_percent(
            "MemTotal: 0 kB\nMemAvailable: 100 kB\n"
        ),
        None
    );
    assert_eq!(
        parse_linux_meminfo_available_percent("MemTotal: 16000 kB\n"),
        None
    );
    assert_eq!(
        parse_linux_meminfo_available_percent(
            "MemTotal: nope kB\nMemAvailable: -5 kB\n"
        ),
        None
    );
}

#[test]
fn work_pool_bounds_queue_at_16_reclaims_slots_isolates_business_write_and_gates_done()
 {
    let root = scratch_dir("gate2-unit");
    let ws_a = root.join("ws-a");
    let ws_b = root.join("ws-b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();

    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(root.clone())
            .expect("open in-memory work pool"),
    );

    // Claim all 4 persistent slots (`0..4`) with distinct ScopedBusinessWrite tokens.
    let mut leases = Vec::new();
    for idx in 0..WORK_POOL_MAX_SLOTS {
        let ws = if idx % 2 == 0 { &ws_a } else { &ws_b };
        let lease = pool
            .claim_slot_for_task(
                &format!("run-{idx}"),
                &format!("sess-{idx}"),
                Some(ws),
                true,
                WORK_POOL_MAX_SLOTS,
            )
            .expect("claim slot")
            .expect("slot must be available");
        assert_eq!(usize::from(lease.slot().as_u8()), idx);
        leases.push(lease);
    }
    assert_eq!(pool.active_slot_count(), 4);
    assert_eq!(pool.active_slot_assignments().len(), 4);

    // 5th concurrent claim fails cleanly with Ok(None) while 4 slots are saturated.
    assert!(
        pool.claim_slot_for_task(
            "run-overflow",
            "sess-overflow",
            Some(&ws_a),
            true,
            WORK_POOL_MAX_SLOTS,
        )
        .unwrap()
        .is_none()
    );

    // Hostile cross-directory write check: Slot 0 (ws-a) confines writes strictly
    // to ws-a and rejects ws-b/pwn.md and ../ws-b/pwn.md 100% fail-closed!
    let cap_a = leases[0]
        .business_write()
        .expect("slot 0 mounts ScopedBusinessWrite");
    assert!(crate::handle::guards::confined_to(
        cap_a.workspace_root(),
        &ws_a.join("ok.md").to_string_lossy(),
    ));
    assert!(!crate::handle::guards::confined_to(
        cap_a.workspace_root(),
        &ws_b.join("pwn.md").to_string_lossy(),
    ));
    assert!(!crate::handle::guards::confined_to(
        cap_a.workspace_root(),
        &ws_a
            .join("..")
            .join("ws-b")
            .join("pwn.md")
            .to_string_lossy(),
    ));

    // Enqueue 16 overflow tasks into SQLite `work_queue`; 17th queued (21st total)
    // deterministically returns `StoreError::QueueFull { limit: 16 }`.
    for i in 1..=DEFAULT_MAX_QUEUED_WORK {
        pool.ensure_queue_capacity().unwrap();
        pool.enqueue_task(
            &format!("queued-{i}"),
            &format!("sess-q-{i}"),
            Some(&ws_a),
            "{}".to_owned(),
        )
        .unwrap();
    }
    assert_eq!(pool.pending_queued_count(), DEFAULT_MAX_QUEUED_WORK);
    assert!(matches!(
        pool.ensure_queue_capacity(),
        Err(StoreError::QueueFull {
            limit: DEFAULT_MAX_QUEUED_WORK
        })
    ));
    assert!(matches!(
        pool.enqueue_task(
            "queued-17",
            "sess-q-17",
            Some(&ws_a),
            "{}".to_owned()
        ),
        Err(StoreError::QueueFull {
            limit: DEFAULT_MAX_QUEUED_WORK
        })
    ));

    // Dynamic memory pressure probe (< 15%) narrows effective concurrency from 4 to 2.
    pool.set_memory_probe(Arc::new(FixedMemoryProbe(Some(12))));
    assert_eq!(pool.effective_concurrency_limit(4), 2);
    pool.set_memory_probe(Arc::new(FixedMemoryProbe(Some(5))));
    assert_eq!(pool.effective_concurrency_limit(4), 1);
    pool.set_memory_probe(Arc::new(FixedMemoryProbe(Some(45))));
    assert_eq!(pool.effective_concurrency_limit(4), 4);

    // Tier 2 settle drops ScopedBusinessWrite immediately and frees the slot.
    let mut lease0 = leases.remove(0);
    lease0.mark_started();
    lease0.settle(WorkQueueStatus::Completed);
    assert!(lease0.business_write().is_none());
    assert_eq!(pool.active_slot_count(), 3);
    drop(leases);
    assert_eq!(pool.active_slot_count(), 0);

    // Host-only terminal `done` gate (unified `HostDoneVerdict`): model self-report
    // NEVER marks mutated files done; Office mutations require fresh verification.
    let policy = *HostImmutableConfig::default().verification();
    assert_eq!(
        evaluate_host_terminal_done(&[], None, false, false, policy),
        crate::delivery::HostDoneVerdict::DoneExempt {
            reason:
                crate::verify::four_state_engine::EXEMPT_NO_BUSINESS_MUTATIONS,
        }
    );
    assert_eq!(
        evaluate_host_terminal_done(
            &[ws_a.join("deliverable.xlsx")],
            None,
            false,
            true,
            policy,
        ),
        crate::delivery::HostDoneVerdict::Blocked {
            reason: crate::delivery::BlockReason::MissingReport,
            report: None,
        }
    );
    assert_eq!(
        evaluate_host_terminal_done(
            &[ws_a.join("deliverable.md")],
            None,
            true,
            false,
            policy,
        ),
        crate::delivery::HostDoneVerdict::DoneExempt {
            reason: crate::delivery::EXEMPT_NO_VERIFIER_V0,
        }
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn out_of_order_claim_behind_locked_head_preserves_head_and_allows_16_queued() {
    let root = scratch_dir("ooo-claim");
    let ws_a = root.join("ws-a");
    let ws_b = root.join("ws-b");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();

    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(root.clone())
            .expect("open in-memory work pool"),
    );

    // Enqueue head task (on locked ws-a) followed by free task (on ws-b).
    pool.enqueue_task("t-head", "sess-head", Some(&ws_a), "{}".to_owned())
        .unwrap();
    pool.enqueue_task("t-free", "sess-free", Some(&ws_b), "{}".to_owned())
        .unwrap();
    assert_eq!(pool.pending_queued_count(), 2);

    // Claim `t-free` out of order behind `t-head`: SQLite MUST mark `t-free`
    // Running while keeping `t-head` Queued so `pending_queued_count` drops to 1.
    let mut lease_free = pool
        .claim_slot_for_task(
            "t-free",
            "sess-free",
            Some(&ws_b),
            true,
            WORK_POOL_MAX_SLOTS,
        )
        .unwrap()
        .expect("slot 0 claimed for t-free");
    start_test_slot(&mut lease_free, "sess-free");
    assert_eq!(
        pool.task_status_for_test("t-free"),
        Some(WorkQueueStatus::Running)
    );
    assert_eq!(
        pool.task_status_for_test("t-head"),
        Some(WorkQueueStatus::Queued)
    );
    assert_eq!(pool.pending_queued_count(), 1);

    // 15 more queued tasks must fit cleanly (total 16 truly queued), and 16th fails.
    for i in 1..DEFAULT_MAX_QUEUED_WORK {
        pool.ensure_queue_capacity().unwrap();
        pool.enqueue_task(
            &format!("t-extra-{i}"),
            &format!("sess-extra-{i}"),
            Some(&ws_a),
            "{}".to_owned(),
        )
        .unwrap();
    }
    assert_eq!(pool.pending_queued_count(), DEFAULT_MAX_QUEUED_WORK);
    assert!(matches!(
        pool.ensure_queue_capacity(),
        Err(StoreError::QueueFull {
            limit: DEFAULT_MAX_QUEUED_WORK
        })
    ));

    lease_free.settle(WorkQueueStatus::Completed);
    assert_eq!(
        pool.task_status_for_test("t-free"),
        Some(WorkQueueStatus::Completed)
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn requeue_at_16_of_16_releases_running_slot_without_sqlite_slot_poisoning() {
    let root = scratch_dir("requeue-16-of-16");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(root.clone())
            .expect("open in-memory work pool"),
    );

    // Enqueue and claim `t-run` onto Slot 0 in SQLite.
    pool.enqueue_task("t-run", "sess-run", Some(&ws), "{}".to_owned())
        .unwrap();
    let mut lease_run = pool
        .claim_slot_for_task(
            "t-run",
            "sess-run",
            Some(&ws),
            true,
            WORK_POOL_MAX_SLOTS,
        )
        .unwrap()
        .expect("slot 0 claimed");
    start_test_slot(&mut lease_run, "sess-run");
    assert_eq!(lease_run.slot().as_u8(), 0);
    assert_eq!(
        pool.task_status_for_test("t-run"),
        Some(WorkQueueStatus::Running)
    );

    // Saturate all 16 queued slots in SQLite.
    for i in 1..=DEFAULT_MAX_QUEUED_WORK {
        pool.enqueue_task(
            &format!("q-{i}"),
            &format!("sess-q-{i}"),
            Some(&ws),
            "{}".to_owned(),
        )
        .unwrap();
    }
    assert_eq!(pool.pending_queued_count(), DEFAULT_MAX_QUEUED_WORK);

    // Retry/restart tries to settle `t-run` back to `Queued` while queue is 16/16:
    // MUST transition `t-run` out of `Running` (to `Failed`) so Slot 0 is NOT poisoned!
    lease_run.settle(WorkQueueStatus::Queued);
    assert_eq!(
        pool.task_status_for_test("t-run"),
        Some(WorkQueueStatus::Failed)
    );

    // Next queued item `q-1` MUST immediately claim Slot 0 cleanly in SQLite!
    let mut lease_next = pool
        .claim_slot_for_task(
            "q-1",
            "sess-q-1",
            Some(&ws),
            true,
            WORK_POOL_MAX_SLOTS,
        )
        .unwrap()
        .expect("slot 0 must be reusable without poisoning");
    start_test_slot(&mut lease_next, "sess-q-1");
    assert_eq!(lease_next.slot().as_u8(), 0);
    assert_eq!(
        pool.task_status_for_test("q-1"),
        Some(WorkQueueStatus::Running)
    );
    assert_eq!(pool.pending_queued_count(), DEFAULT_MAX_QUEUED_WORK - 1);

    lease_next.settle(WorkQueueStatus::Completed);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reconcile_non_terminal_never_overwrites_terminal_failed_back_to_completed() {
    let root = scratch_dir("reconcile-terminal");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(root.clone())
            .expect("open in-memory work pool"),
    );

    pool.enqueue_task("t-failed", "sess-f", Some(&ws), "{}".to_owned())
        .unwrap();
    pool.enqueue_task("t-stuck", "sess-s", Some(&ws), "{}".to_owned())
        .unwrap();

    // Terminal `Failed` (from host verification gate) must NOT be clobbered to `Completed`.
    pool.settle_task_status("t-failed", WorkQueueStatus::Failed);
    pool.reconcile_non_terminal_task_status(
        "t-failed",
        WorkQueueStatus::Completed,
    );
    assert_eq!(
        pool.task_status_for_test("t-failed"),
        Some(WorkQueueStatus::Failed)
    );

    // Non-terminal `Queued` (from crash recovery) IS reconciled cleanly to `Completed`.
    pool.reconcile_non_terminal_task_status(
        "t-stuck",
        WorkQueueStatus::Completed,
    );
    assert_eq!(
        pool.task_status_for_test("t-stuck"),
        Some(WorkQueueStatus::Completed)
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn broken_home_sessions_storage_returns_session_storage_failed_not_project_folder_unavailable()
 {
    use crate::handle::submit::map_capability_workspace_err;
    use flowy_agent_core::SessionOrigin;

    // Directly exercise the cross-OS error mapping branch (hit on Linux ENOTDIR
    // when `<root>/sessions` is a regular file).
    assert_eq!(
        map_capability_workspace_err(
            &SessionOrigin::Unknown,
            false,
            "project.folder_unavailable"
        ),
        "notice.session_storage_failed"
    );
    assert_eq!(
        map_capability_workspace_err(
            &SessionOrigin::Home,
            false,
            "project.folder_unavailable"
        ),
        "notice.session_storage_failed"
    );
    assert_eq!(
        map_capability_workspace_err(
            &SessionOrigin::Home,
            true,
            "project.folder_unavailable"
        ),
        "notice.session_storage_failed"
    );
    assert_eq!(
        map_capability_workspace_err(
            &SessionOrigin::Project { project_id: None },
            false,
            "project.folder_unavailable"
        ),
        "project.folder_unavailable"
    );
    assert_eq!(
        map_capability_workspace_err(
            &SessionOrigin::Unknown,
            true,
            "project.folder_unavailable"
        ),
        "project.folder_unavailable"
    );

    let root = scratch_dir("home-enotdir");
    let handle = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let _active = handle.create_session().unwrap();
    let sessions_dir = root.join("sessions");
    std::fs::remove_dir_all(&sessions_dir).unwrap();
    std::fs::write(&sessions_dir, b"not a directory").unwrap();

    // Even when `sessions` is a regular file (triggering ENOTDIR on Linux
    // during ScopedBusinessWrite ancestor checks), unbound default/Home sessions
    // MUST report `notice.session_storage_failed`, never `project.folder_unavailable`.
    assert_eq!(
        handle.send("cannot submit under broken sessions dir"),
        Err("notice.session_storage_failed")
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ensure_store_serializes_cold_open_to_single_boot_id() {
    let root = scratch_dir("ensure-store-single-boot");
    let pool = Arc::new(WorkPoolCoordinator::new(root.clone()));
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let p = Arc::clone(&pool);
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            p.ensure_store().expect("concurrent ensure_store")
        }));
    }
    let stores: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join thread"))
        .collect();
    for s in &stores[1..] {
        assert!(
            Arc::ptr_eq(&stores[0], s),
            "every thread must share the exact same RuntimeStore instance"
        );
        assert_eq!(stores[0].boot_id(), s.boot_id());
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_reconciles_orphaned_sqlite_running_rows_and_frees_slots() {
    use flowy_agent_core::AcceptanceQueue;
    use flowy_agent_store::{
        BootId, RuntimeStore, SessionId, TaskId, WorkQueueItem, WorkSlotId,
    };

    let root = scratch_dir("orphan-sqlite-running");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    // Seed a live AcceptanceQueue receipt (`t-queued`) plus a crashed orphan (`t-orphan`),
    // and mark BOTH `status = 'running'` on slots 0 and 1 in `runtime.sqlite`.
    let q = AcceptanceQueue::new(&root);
    let live_receipt = q
        .accept_strict_with_origin(
            "sess-live",
            "still queued after crash",
            Some("req-orphan-sqlite-running"),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some("sess-live".into()),
                ..Default::default()
            },
            10,
        )
        .unwrap();
    {
        let store = RuntimeStore::open(
            root.join("runtime.sqlite"),
            BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("open seed runtime.sqlite");
        store
            .with_short_write_tx(|tx| {
                for (id, sid) in [
                    (live_receipt.id.as_str(), "sess-live"),
                    ("t-orphan-crashed", "sess-orphan"),
                ] {
                    tx.enqueue_work(&WorkQueueItem {
                        task_id: TaskId::new(id)?,
                        session_id: SessionId::new(sid)?,
                        task_scope_id: None,
                        status: WorkQueueStatus::Queued,
                        priority: 0,
                        assigned_slot: None,
                        payload_json: "{}".to_owned(),
                        created_at_ms: 1,
                        updated_at_ms: 1,
                    })?;
                }
                let _ = tx.claim_next_queued_work(WorkSlotId::new(0)?, 2)?;
                let _ = tx.claim_next_queued_work(WorkSlotId::new(1)?, 3)?;
                Ok(())
            })
            .expect("seed running rows");
    }

    // Boot AgentHandle: boot reconciliation must move `live_receipt` -> Queued
    // and `t-orphan-crashed` -> Failed, freeing BOTH slots 0 and 1!
    let handle = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let pool = &handle.inner.state.work_pool;
    assert_eq!(
        pool.task_status_for_test(&live_receipt.id),
        Some(WorkQueueStatus::Queued),
        "live receipt orphaned as running must be returned to Queued"
    );
    assert_eq!(
        pool.task_status_for_test("t-orphan-crashed"),
        Some(WorkQueueStatus::Failed),
        "unbacked orphaned running row must transition to Failed"
    );

    // Enqueue a fresh task and verify Slot 0 is immediately claimable without poisoning.
    pool.enqueue_task("t-fresh", "sess-fresh", Some(&ws), "{}".to_owned())
        .unwrap();
    let mut lease = pool
        .claim_slot_for_task(
            "t-fresh",
            "sess-fresh",
            Some(&ws),
            true,
            WORK_POOL_MAX_SLOTS,
        )
        .unwrap()
        .expect("slot 0 must be claimable after orphan recovery");
    start_test_slot(&mut lease, "sess-fresh");
    assert_eq!(lease.slot().as_u8(), 0);
    assert_eq!(
        pool.task_status_for_test("t-fresh"),
        Some(WorkQueueStatus::Running)
    );
    lease.settle(WorkQueueStatus::Completed);
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

fn test_scope() -> flowy_agent_store::RouterTaskScope {
    flowy_agent_store::RouterTaskScope {
        root_session_id: "test-root".into(),
        scope_key: "home".into(),
    }
}

fn start_test_slot(lease: &mut super::WorkSlotLease, session_id: &str) {
    lease
        .claim_work(&test_scope(), session_id, "sub-test", None, 30000)
        .unwrap();
    lease.bind_execution().unwrap();
}

#[test]
fn claim_target_work_in_tx_returns_false_when_sqlite_slot_is_busy() {
    use flowy_agent_store::{
        IntakeClaimOutcome, IntakeClaimRequest, ReceiptId, SessionId,
        WorkSlotId,
    };
    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(scratch_dir("slot-busy")).unwrap(),
    );
    for id in ["t-occupant", "t-contender"] {
        pool.enqueue_task(id, "sess-slot", None, "{}".to_owned())
            .unwrap();
    }
    let mut slot = pool
        .claim_slot_for_task("t-occupant", "sess-slot", None, false, 4)
        .unwrap()
        .unwrap();
    start_test_slot(&mut slot, "sess-slot");
    let now = i64::try_from(crate::handle::now_ms()).unwrap();
    let outcome = pool
        .with_execution_lease(|store, lease| {
            store.claim_intake(
                lease,
                &IntakeClaimRequest {
                    receipt_id: ReceiptId::new("t-contender")?,
                    slot: Some(WorkSlotId::new(0)?),
                    session_id: Some(SessionId::new("sess-slot")?),
                    submission_id: Some("contender".into()),
                    now_ms: now,
                    lease_until_ms: now + 30000,
                },
            )
        })
        .unwrap();
    assert!(matches!(
        outcome,
        IntakeClaimOutcome::NotClaimable {
            reason: "slot_busy"
        }
    ));
    assert_eq!(
        pool.task_status_for_test("t-contender"),
        Some(WorkQueueStatus::Queued)
    );
}

#[test]
fn r10_control_four_slots_freeze_without_waiting_for_sqlite() {
    use std::sync::mpsc::channel;
    use std::time::Duration;
    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(scratch_dir("freeze-four")).unwrap(),
    );
    let mut slots = Vec::new();
    let mut guards = Vec::new();
    for n in 0..4 {
        let task = format!("freeze-{n}");
        let worker = format!("worker-{n}");
        pool.enqueue_task(&task, &worker, None, "{}".to_owned())
            .unwrap();
        let mut lease = pool
            .claim_slot_for_task(&task, &worker, None, false, 4)
            .unwrap()
            .unwrap();
        start_test_slot(&mut lease, &worker);
        lease.mark_started();
        let guard = lease.attempt_guard().unwrap();
        assert!(guard());
        guards.push(guard);
        slots.push(lease);
    }
    assert_eq!(pool.active_slot_count(), 4);
    pool.revoke_slots(Some("other-root"), Some("worker-2"), None);
    assert!(guards[2]());
    pool.revoke_slots(None, Some("worker-1"), None);
    assert!(guards[0]() && !guards[1]() && guards[2]() && guards[3]());
    let (locked, wait) = channel();
    let (done, release) = channel();
    std::thread::scope(|threads| {
        let held = Arc::clone(&pool);
        threads.spawn(move || {
            held.with_execution_lease(|store, _| {
                store.with_short_write_tx(|_| {
                    locked.send(()).unwrap();
                    release.recv_timeout(Duration::from_secs(3)).unwrap();
                    Ok(())
                })
            })
            .unwrap();
        });
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        let (generation, frozen) = pool.freeze_root("test-root");
        assert_eq!(frozen.len(), 4);
        assert!(guards.iter().all(|guard| !guard()));
        assert!(!pool.can_mark_clean_exit());
        let (newer, _) = pool.freeze_root("test-root");
        pool.thaw_root("test-root", generation);
        assert!(pool.root_frozen("test-root"));
        done.send(()).unwrap();
        pool.thaw_root("test-root", newer);
    });
    assert!(guards.iter().all(|guard| !guard()));
    assert_eq!(pool.active_slot_count(), 4);
    for mut slot in slots {
        assert!(slot.settle(WorkQueueStatus::Cancelled));
    }
    assert!(pool.can_mark_clean_exit());
}

#[test]
fn stale_thaw_cannot_clear_new_freeze_after_prior_generation_removed() {
    let root = scratch_dir("freeze-stale-thaw-aba");
    let pool = WorkPoolCoordinator::new_in_memory(root.clone())
        .expect("open in-memory work pool");

    let (gen_a, _) = pool.freeze_root("test-root");
    assert!(pool.root_frozen("test-root"));

    let (gen_b, _) = pool.freeze_root("test-root");
    pool.thaw_root("test-root", gen_b);
    assert!(
        !pool.root_frozen("test-root"),
        "B thaw must clear freeze on test-root"
    );

    // C freezes the same root and keeps it frozen (e.g. persistence failed).
    let (gen_c, _) = pool.freeze_root("test-root");
    assert!(
        pool.root_frozen("test-root"),
        "C freeze must hold test-root frozen"
    );

    // A's delayed thaw must not clear C's newer freeze generation.
    pool.thaw_root("test-root", gen_a);
    assert!(
        pool.root_frozen("test-root"),
        "stale thaw from A must not clear C's newer freeze"
    );

    pool.thaw_root("test-root", gen_c);
    assert!(
        !pool.root_frozen("test-root"),
        "C thaw must clear freeze on test-root"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn r10_claim_r13_duplicate_and_missing_receipts_never_start() {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(scratch_dir("claim-race")).unwrap(),
    );
    pool.enqueue_task("same", "worker", None, "{}".to_owned())
        .unwrap();
    let barrier = Barrier::new(2);
    let starts = AtomicUsize::new(0);
    std::thread::scope(|threads| {
        for _ in 0..2 {
            threads.spawn(|| {
                let mut slot = pool
                    .claim_slot_for_task("same", "worker", None, false, 4)
                    .unwrap()
                    .unwrap();
                barrier.wait();
                if slot
                    .claim_work(
                        &test_scope(),
                        "worker",
                        "submission",
                        None,
                        30000,
                    )
                    .is_ok()
                {
                    slot.bind_execution().unwrap();
                    slot.mark_started();
                    starts.fetch_add(1, Ordering::SeqCst);
                    assert!(slot.settle(WorkQueueStatus::Completed));
                }
            });
        }
    });
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        pool.task_status_for_test("same"),
        Some(WorkQueueStatus::Completed)
    );
    let mut missing = pool
        .claim_slot_for_task("missing", "worker", None, false, 4)
        .unwrap()
        .unwrap();
    assert!(
        missing
            .claim_work(&test_scope(), "worker", "submission", None, 30000)
            .is_err()
    );
    assert!(missing.bind_execution().is_err());
    drop(missing);
    assert_eq!(pool.active_slot_count(), 0);
}

#[test]
fn r10_claim_rollback_reissues_attempt_and_rejects_cross_scope() {
    let pool = Arc::new(
        WorkPoolCoordinator::new_in_memory(scratch_dir("claim-rollback"))
            .unwrap(),
    );
    pool.enqueue_task("retry", "worker", None, "{}".to_owned())
        .unwrap();
    let reserve = || {
        pool.claim_slot_for_task("retry", "worker", None, false, 4)
            .unwrap()
            .unwrap()
    };
    let mut first = reserve();
    let mut other = test_scope();
    other.scope_key = "elsewhere".into();
    assert!(
        first
            .claim_work(&other, "worker", "sub", None, 30000)
            .is_err()
    );
    let old = first
        .claim_work(&test_scope(), "worker", "sub", None, 30000)
        .unwrap();
    let first_guard = first.attempt_guard().unwrap();
    assert!(!first_guard());
    first.bind_execution().unwrap();
    assert!(first_guard());
    drop(first);
    assert_eq!(
        pool.task_status_for_test("retry"),
        Some(WorkQueueStatus::Queued)
    );
    let mut second = reserve();
    let fresh = second
        .claim_work(&test_scope(), "worker", "sub2", None, 30000)
        .unwrap();
    assert_ne!(old.attempt_id, fresh.attempt_id);
    second.bind_execution().unwrap();
    second.mark_started();
    assert!(!first_guard());
    let second_guard = second.attempt_guard().unwrap();
    assert!(second_guard());
    pool.cancel_tasks(["retry"]).unwrap();
    assert!(!second_guard());
    assert!(second.settle(WorkQueueStatus::Completed));
    assert_eq!(
        pool.task_status_for_test("retry"),
        Some(WorkQueueStatus::Cancelled)
    );
}

#[test]
fn boot_archive_gc_prunes_expired_archive_without_zombie_resurrection() {
    use std::time::Duration;

    let root = scratch_dir("archive-gc-no-zombie");
    let (expired_id, fresh_archived_id, active_id) = {
        let handle = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let s_exp = handle.create_session().unwrap();
        let s_fresh = handle.create_session().unwrap();
        let s_act = handle.create_session().unwrap();
        handle.set_session_archived(&s_exp, true).unwrap();
        handle.set_session_archived(&s_fresh, true).unwrap();
        (s_exp, s_fresh, s_act)
    };

    let expired_log = flowy_agent_core::SessionIndex::archived_session_log_path(
        &root,
        &expired_id,
    );
    let fresh_log = flowy_agent_core::SessionIndex::archived_session_log_path(
        &root,
        &fresh_archived_id,
    );
    assert!(flowy_core::fs::is_file(&expired_log));
    assert!(flowy_core::fs::is_file(&fresh_log));

    // Backdate only `expired_id`'s archived JSONL mtime to 31 days (744 hours) ago.
    let old_mtime = SystemTime::now() - Duration::from_hours(31 * 24);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&expired_log)
        .unwrap()
        .set_modified(old_mtime)
        .unwrap();

    // Reopen AgentHandle: expired archive must be pruned from disk AND sessions/index.json.
    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    assert!(
        !flowy_core::fs::exists(&expired_log).unwrap_or(false),
        "expired archived JSONL must be removed"
    );
    assert!(
        !flowy_core::fs::exists(
            flowy_agent_core::SessionIndex::session_log_path(
                &root,
                &expired_id
            )
        )
        .unwrap_or(false),
        "expired archived session must not be resurrected as active JSONL"
    );
    let live_ids: Vec<String> =
        reopened.list_sessions().into_iter().map(|s| s.id).collect();
    assert!(
        !live_ids.contains(&expired_id),
        "expired archived session must not remain in live sessions: {live_ids:?}"
    );
    assert!(
        live_ids.contains(&fresh_archived_id),
        "non-expired archived session must be preserved"
    );
    assert!(
        live_ids.contains(&active_id),
        "active session must be preserved"
    );
    let persisted_index =
        std::fs::read_to_string(root.join("sessions/index.json")).unwrap();
    assert!(
        !persisted_index.contains(&expired_id),
        "pruned archived session must be removed from sessions/index.json"
    );
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn revise_work_rolls_back_registered_correction_on_phase2_queue_full_and_boot_syncs_recovery()
 {
    let root = scratch_dir("revise-phase2-full");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    // Case A: Phase 2 hits WORK_QUEUE_FULL after register_work_correction ->
    // Registered correction MUST be cancelled so restart NEVER resurrects it!
    {
        let handle = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let router_id = handle.create_router_session().unwrap();
        let dispatched = handle
            .inner
            .dispatch_work_from_router(
                &router_id,
                crate::handle::router::DispatchWorkRequest {
                    brief: "initial work".to_owned(),
                    expected_files: vec!["A.txt".into()],
                    requested_mode: Some(
                        flowy_agent_core::WorkAccessMode::ReadWrite,
                    ),
                    request_id: Some("req-init-1".to_owned()),
                    ..Default::default()
                },
            )
            .expect("dispatch worker");
        let worker_id = dispatched.work_id;
        // Clear the initial queued task so Phase 1 pre-check passes, then saturate
        // all 16 SQLite slots right before Phase 2 via the test hook.
        handle.inner.state.work_pool.settle_task_status(
            &dispatched.receipt_id,
            WorkQueueStatus::Completed,
        );
        let pool_for_hook = Arc::clone(&handle.inner.state.work_pool);
        let ws_for_hook = ws;
        let fence = flowy_agent_core::tools::WriteFence::default();
        crate::handle::lock(&handle.inner.state.write_fences)
            .insert(worker_id.clone(), (1, fence.clone()));
        handle.set_before_revise_enqueue_hook(Some(Arc::new(move |_, _| {
            for i in 1..=DEFAULT_MAX_QUEUED_WORK {
                pool_for_hook
                    .enqueue_task(
                        &format!("filler-{i}"),
                        &format!("sess-filler-{i}"),
                        Some(&ws_for_hook),
                        "{}".to_owned(),
                    )
                    .unwrap();
            }
            Ok(())
        })));
        let err = handle
            .revise_work(
                &router_id,
                &worker_id,
                "只读 A.txt，另存并只交付 B.txt",
                "req-full-phase2",
            )
            .expect_err("phase 2 queue full must reject");
        assert_eq!(err, "WORK_QUEUE_FULL");
        assert!(
            fence.is_revoked(),
            "queue failure must never restore a revoked attempt"
        );
        handle.set_before_revise_enqueue_hook(None);
        drop(handle);

        // Reboot host and verify the rejected revision was NOT resurrected into AcceptanceQueue!
        let reopened = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let all_receipts =
            flowy_agent_core::AcceptanceQueue::new(&root).all().unwrap();
        assert!(
            !all_receipts
                .iter()
                .any(|r| r.text == "只读 A.txt，另存并只交付 B.txt"),
            "rejected WORK_QUEUE_FULL revision must never resurrect on reboot: {all_receipts:?}"
        );
        reopened.set_autonomous_drain(false);
        reopened
            .inner
            .state
            .work_pool
            .settle_task_status("filler-1", WorkQueueStatus::Completed);
        let format = reopened
            .revise_work(
                &router_id,
                &worker_id,
                "只改格式",
                "format-after-full",
            )
            .unwrap();
        let next = reopened.receipt_by_id(&format.receipt_id).unwrap();
        assert_eq!(next.expected_write_paths.len(), 0);
        assert_eq!(
            next.expected_deliverables
                .iter()
                .map(flowy_agent_core::RequiredDeliverable::label)
                .collect::<Vec<_>>(),
            ["A.txt"]
        );
        drop(reopened);
    }

    // Case B: Genuine crash between register_work_correction and enqueue ->
    // boot recovery creates AcceptanceQueue receipt AND syncs it into SQLite work_pool!
    let root_b = scratch_dir("revise-crash-sync-pool");
    {
        let handle = crate::AgentHandle::with_config(
            root_b.clone(),
            crate::LlmConfig::default(),
        );
        let router_id = handle.create_router_session().unwrap();
        let dispatched = handle
            .inner
            .dispatch_work_from_router(
                &router_id,
                crate::handle::router::DispatchWorkRequest {
                    brief: "initial work b".to_owned(),
                    requested_mode: Some(
                        flowy_agent_core::WorkAccessMode::ReadWrite,
                    ),
                    request_id: Some("req-init-b".to_owned()),
                    ..Default::default()
                },
            )
            .expect("dispatch worker b");
        let worker_id = dispatched.work_id;
        handle.set_before_revise_enqueue_hook(Some(Arc::new(|_, _| {
            Err("SIMULATED_CRASH")
        })));
        assert_eq!(
            handle.revise_work(
                &router_id,
                &worker_id,
                "只读 A.txt，另存并只交付 B.txt",
                "req-crash-b",
            ),
            Err("SIMULATED_CRASH")
        );
        handle.set_before_revise_enqueue_hook(None);
        drop(handle);

        let reopened = crate::AgentHandle::with_config(
            root_b.clone(),
            crate::LlmConfig::default(),
        );
        let recovered = flowy_agent_core::AcceptanceQueue::new(&root_b)
            .all()
            .unwrap()
            .into_iter()
            .find(|r| r.text == "只读 A.txt，另存并只交付 B.txt")
            .expect(
                "crash-interrupted revision must recover into AcceptanceQueue",
            );
        assert_eq!(recovered.expected_write_paths, ["B.txt"]);
        assert_eq!(recovered.expected_deliverables[0].label(), "B.txt");
        assert_eq!(
            reopened
                .inner
                .state
                .work_pool
                .task_status_for_test(&recovered.id),
            Some(WorkQueueStatus::Queued),
            "boot revision recovery must also enqueue task into SQLite work_pool"
        );
        drop(reopened);
    }

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&root_b);
}

#[test]
fn reconcile_running_only_frees_running_rows_and_finish_accepted_reports_unsettled()
 {
    let root = scratch_dir("reconcile-running-and-unsettled");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let handle = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let pool = Arc::clone(&handle.inner.state.work_pool);

    // 1. `finish_accepted_if_owned` returns `sqlite_settled == false` when no
    //    owned claim exists, ensuring `submit.rs` runs its running-only fallback.
    let no_claim = handle
        .inner
        .finish_accepted_if_owned(
            "s-missing",
            Some("sub-missing"),
            true,
            None,
            None,
        )
        .expect("missing claim returns Ok");
    assert!(!no_claim.sqlite_settled);
    assert!(!no_claim.gave_up);

    // 2. `reconcile_running_task_status` settles a stuck `Running` row to free
    //    the slot, while preserving already-`Cancelled` and `Queued` rows intact.
    pool.enqueue_task("t-stuck-run", "sess-1", Some(&ws), "{}".to_owned())
        .unwrap();
    pool.enqueue_task("t-cancelled", "sess-2", Some(&ws), "{}".to_owned())
        .unwrap();
    pool.enqueue_task("t-still-queued", "sess-3", Some(&ws), "{}".to_owned())
        .unwrap();
    let mut lease = pool
        .claim_slot_for_task(
            "t-stuck-run",
            "sess-1",
            Some(&ws),
            true,
            WORK_POOL_MAX_SLOTS,
        )
        .unwrap()
        .expect("claim slot 0");
    start_test_slot(&mut lease, "sess-1");
    pool.settle_task_status("t-cancelled", WorkQueueStatus::Cancelled);

    assert!(lease.settle(WorkQueueStatus::Completed));
    assert_eq!(
        pool.task_status_for_test("t-stuck-run"),
        Some(WorkQueueStatus::Completed)
    );
    assert_eq!(
        pool.task_status_for_test("t-cancelled"),
        Some(WorkQueueStatus::Cancelled),
        "running-only reconciliation must not clobber Cancelled"
    );
    assert_eq!(
        pool.task_status_for_test("t-still-queued"),
        Some(WorkQueueStatus::Queued),
        "running-only reconciliation must not clobber Queued"
    );
    assert_eq!(pool.active_slot_count(), 0);
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_skips_rehydrating_archived_record_already_pruned_before_index_crash() {
    let root = scratch_dir("archive-gc-midboot-crash");
    let (pruned_id, active_id) = {
        let handle = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let s_arch = handle.create_session().unwrap();
        let s_act = handle.create_session().unwrap();
        handle.set_session_archived(&s_arch, true).unwrap();
        (s_arch, s_act)
    };

    // Simulate a crash AFTER Engine::open deleted `sessions/archive/<id>.jsonl`
    // and BEFORE `persist_index` removed `<id>` from `sessions/index.json`.
    let archived_log =
        flowy_agent_core::SessionIndex::archived_session_log_path(
            &root, &pruned_id,
        );
    std::fs::remove_file(&archived_log).unwrap();
    assert!(flowy_core::fs::is_file(
        flowy_agent_core::SessionIndex::path(&root)
    ));
    assert!(
        std::fs::read_to_string(root.join("sessions/index.json"))
            .unwrap()
            .contains(&pruned_id)
    );

    // Next boot sees empty `pruned_archived_ids`, yet must STILL skip rehydrating
    // the missing archived session while keeping the active session intact.
    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let live_ids: Vec<String> =
        reopened.list_sessions().into_iter().map(|s| s.id).collect();
    assert!(!live_ids.contains(&pruned_id));
    assert!(live_ids.contains(&active_id));
    assert!(
        !flowy_core::fs::exists(
            flowy_agent_core::SessionIndex::archived_session_log_path(
                &root, &pruned_id
            )
        )
        .unwrap_or(false)
    );
    assert!(
        !flowy_core::fs::exists(
            flowy_agent_core::SessionIndex::session_log_path(&root, &pruned_id)
        )
        .unwrap_or(false)
    );
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[test]
fn host_memory_pressure_probe_returns_real_os_percentage() {
    let pct =
        super::memory_probe::HostMemoryPressureProbe.available_memory_percent();
    assert!(
        pct.is_some_and(|value| value <= 100),
        "native OS memory probe must return Some(0..=100), got {pct:?}"
    );
}

#[test]
fn pre_write_hook_records_real_os_file_identity_surviving_rename_and_none_for_new_files()
 {
    let root = scratch_dir("file-identity-wal");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let existing = ws.join("existing.md");
    std::fs::write(&existing, b"v0-original").unwrap();

    let before_rename =
        flowy_agent_store::probe_regular_file_identity(&existing)
            .expect("probe existing file identity")
            .expect("existing file must have real OS identity");

    let store = Arc::new(
        flowy_agent_store::RuntimeStore::open(
            root.join("runtime.sqlite"),
            flowy_agent_store::BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("open runtime store"),
    );
    let task_id = "task-file-id-1";
    let (pre_hook, post_hook) = super::mutation_guard::build_live_write_hooks(
        Arc::clone(&store),
        task_id.into(),
        ws.clone(),
    );

    // 1. Mutating an existing file records non-NULL volume_id & file_id_hex.
    pre_hook(&existing).expect("pre_hook existing");
    std::fs::write(&existing, b"v1-updated").unwrap();
    post_hook(&existing, Ok(b"v1-updated")).expect("post_hook existing");

    // 2. Creating a brand-new file cleanly records None without error.
    let brand_new = ws.join("brand_new.md");
    pre_hook(&brand_new).expect("pre_hook brand_new");
    std::fs::write(&brand_new, b"new-file").unwrap();
    post_hook(&brand_new, Ok(b"new-file")).expect("post_hook brand_new");

    let tid = flowy_agent_store::TaskId::new(task_id).expect("task id");
    let wal = store.list_mutation_wal(&tid).expect("list wal");
    assert_eq!(wal.len(), 2);
    assert_eq!(
        wal[0].volume_file_id,
        Some(before_rename),
        "existing file WAL row must persist real OS volume_id and file_id_hex"
    );
    assert_eq!(
        wal[1].volume_file_id, None,
        "brand-new file WAL row must persist None volume_file_id"
    );

    // 3. Renaming the file preserves its real OS volume_id + file_id (NOT a path hash!).
    let renamed = ws.join("renamed_same_inode.md");
    std::fs::rename(&existing, &renamed).expect("rename file");
    let after_rename = flowy_agent_store::probe_regular_file_identity(&renamed)
        .expect("probe renamed file identity")
        .expect("renamed file must have identity");
    assert_eq!(
        after_rename, before_rename,
        "renaming a file must preserve real OS volume_id + file_id"
    );

    // 4. Hostile: symlink target fails closed.
    let link = ws.join("link.md");
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&renamed, &link);
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_file(&renamed, &link);
    if link_res.is_ok() {
        assert!(
            flowy_agent_store::probe_regular_file_identity(&link).is_err(),
            "symlink must be rejected fail-closed by probe_regular_file_identity"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn agent_handle_boot_resumes_incomplete_rollback_plan_and_collects_cas_garbage()
{
    let root = scratch_dir("boot-rollback-and-gc");
    let ws = root.join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let target = ws.join("contract.md");
    std::fs::write(&target, b"v0-before-crash").unwrap();

    // Seed a session bound to `ws`, a mutated file with an INCOMPLETE rollback
    // plan (simulating mid-rollback crash), one unreferenced CAS blob (`ref_count == 0`),
    // and one still-referenced CAS blob (`ref_count == 1`).
    let (plan_id, unref_digest, live_digest) = {
        let initial = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let sid = initial
            .create_router_project_session(crate::AgentWorkspace {
                project_id: "proj-boot-maint".into(),
                root: ws.clone(),
            })
            .expect("create project session");
        initial.select_session(&sid).unwrap();
        let rt_store = initial
            .work_pool()
            .runtime_store()
            .expect("open shared runtime store");
        let task_id = "task-boot-resume-1";
        let (pre_hook, post_hook) =
            super::mutation_guard::build_live_write_hooks(
                Arc::clone(&rt_store),
                task_id.into(),
                ws.clone(),
            );
        pre_hook(&target).expect("pre_hook");
        std::fs::write(&target, b"v1-mutated-before-crash").unwrap();
        post_hook(&target, Ok(b"v1-mutated-before-crash")).expect("post_hook");

        let cas = flowy_agent_store::CasStore::for_workspace(
            &ws,
            Arc::clone(&rt_store),
        )
        .expect("open cas");
        let executor = flowy_agent_store::RollbackExecutor::new(cas.clone());
        let tid = flowy_agent_store::TaskId::new(task_id).expect("tid");
        let plan = executor
            .plan_rollback(&tid, flowy_agent_store::WalSeq::ZERO)
            .expect("seed incomplete rollback plan");
        assert_eq!(plan.state, flowy_agent_store::RollbackPlanState::Planned);

        let unref = cas
            .store_bytes(
                b"expired-regular-blob-payload",
                flowy_agent_store::QuotaReservationKind::Regular,
            )
            .expect("store unref blob");
        assert_eq!(cas.release_ref(&unref.digest).expect("release ref"), 0);
        assert!(
            flowy_core::fs::exists(cas.object_path(&unref.digest))
                .unwrap_or(false)
        );

        let live = cas
            .store_bytes(
                b"still-referenced-blob-payload",
                flowy_agent_store::QuotaReservationKind::Regular,
            )
            .expect("store live blob");
        assert!(
            flowy_core::fs::exists(cas.object_path(&live.digest))
                .unwrap_or(false)
        );

        (plan.plan_id, unref.digest, live.digest)
    };

    // Reopen `AgentHandle` (production startup path) -> must automatically resume
    // the incomplete rollback plan AND reclaim the unreferenced CAS blob while
    // preserving the still-referenced blob.
    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    assert_eq!(
        std::fs::read(&target).expect("read restored file"),
        b"v0-before-crash",
        "boot recovery must deterministically restore pre-image from incomplete rollback plan"
    );
    let rt_store = reopened
        .work_pool()
        .existing_runtime_store()
        .expect("probe runtime store")
        .expect("runtime store exists");
    let cas =
        flowy_agent_store::CasStore::for_workspace(&ws, Arc::clone(&rt_store))
            .expect("reopen cas");
    let executor = flowy_agent_store::RollbackExecutor::new(cas.clone());
    let plan = executor
        .get_plan(&plan_id)
        .expect("get plan")
        .expect("plan exists");
    assert_eq!(
        plan.state,
        flowy_agent_store::RollbackPlanState::Completed,
        "incomplete rollback plan must settle to Completed on boot"
    );
    assert!(
        cas.get_object(&unref_digest)
            .expect("query unref")
            .is_none()
            && !flowy_core::fs::exists(cas.object_path(&unref_digest))
                .unwrap_or(false),
        "boot housekeeping must reclaim ref_count=0 CAS blobs from SQLite and disk"
    );
    assert!(
        cas.get_object(&live_digest).expect("query live").is_some()
            && flowy_core::fs::exists(cas.object_path(&live_digest))
                .unwrap_or(false),
        "boot housekeeping must never evict still-referenced CAS blobs"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_recovery_isolates_tampered_plan_skips_deleted_and_symlink_roots_and_gcs_two_workspaces()
 {
    let root = scratch_dir("boot-isolation-multi-ws");
    let ws_a = root.join("ws_a");
    let ws_b = root.join("ws_b");
    let ws_deleted = root.join("ws_deleted");
    std::fs::create_dir_all(&ws_a).unwrap();
    std::fs::create_dir_all(&ws_b).unwrap();
    std::fs::create_dir_all(&ws_deleted).unwrap();

    let tampered_file = ws_a.join("tampered.md");
    let healthy_file = ws_a.join("healthy.pptx");
    let deleted_file = ws_deleted.join("gone.md");
    std::fs::write(&tampered_file, b"tampered-v0").unwrap();
    std::fs::write(&healthy_file, b"PK\x03\x04healthy-v0").unwrap();
    std::fs::write(&deleted_file, b"deleted-v0").unwrap();

    let (
        tampered_plan_id,
        healthy_plan_id,
        run_healthy_1,
        run_healthy_2,
        unref_a_digest,
        unref_b_digest,
        live_b_digest,
    ) = {
        let initial = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let sid_a = initial
            .create_router_project_session(crate::AgentWorkspace {
                project_id: "proj-a".into(),
                root: ws_a.clone(),
            })
            .expect("create ws_a session");
        let _sid_b = initial
            .create_router_project_session(crate::AgentWorkspace {
                project_id: "proj-b".into(),
                root: ws_b.clone(),
            })
            .expect("create ws_b session");
        let _sid_del = initial
            .create_router_project_session(crate::AgentWorkspace {
                project_id: "proj-del".into(),
                root: ws_deleted.clone(),
            })
            .expect("create ws_deleted session");
        initial.select_session(&sid_a).unwrap();

        let rt_store = initial
            .work_pool()
            .runtime_store()
            .expect("open runtime store");

        // Task 1 (ws_a): externally tampered before boot -> must fail closed WITHOUT aborting Task 2.
        let t_bad = "task-boot-tampered";
        let (pre_bad, post_bad) = super::mutation_guard::build_live_write_hooks(
            Arc::clone(&rt_store),
            t_bad.into(),
            ws_a.clone(),
        );
        pre_bad(&tampered_file).expect("pre bad");
        std::fs::write(&tampered_file, b"tampered-v1").unwrap();
        post_bad(&tampered_file, Ok(b"tampered-v1")).expect("post bad");
        std::fs::write(&tampered_file, b"user-external-edit").unwrap();

        // Task 2 (ws_a): healthy sibling plan with 2 verify reports -> MUST resume & stale BOTH!
        let t_good = "task-boot-healthy";
        let (pre_good, post_good) =
            super::mutation_guard::build_live_write_hooks(
                Arc::clone(&rt_store),
                t_good.into(),
                ws_a.clone(),
            );
        pre_good(&healthy_file).expect("pre good");
        std::fs::write(&healthy_file, b"PK\x03\x04healthy-v1").unwrap();
        post_good(&healthy_file, Ok(b"PK\x03\x04healthy-v1"))
            .expect("post good");

        let tid_good = flowy_agent_store::TaskId::new(t_good).expect("tid");
        let run1 = flowy_agent_store::RunId::new("run-boot-h1").expect("r1");
        let run2 = flowy_agent_store::RunId::new("run-boot-h2").expect("r2");
        for (idx, run_id) in [&run1, &run2].into_iter().enumerate() {
            crate::verify::report_binding::persist_live_verify_report(
                &rt_store,
                &ws_a,
                &healthy_file,
                run_id,
                &tid_good,
                vec![flowy_agent_store::NamedCheckOutcome {
                    check_name: format!("check_{idx}"),
                    outcome: flowy_agent_store::CheckOutcome::Pass,
                }],
                1_000 + i64::try_from(idx).unwrap_or(0),
            )
            .expect("persist healthy verify report");
        }

        let cas_a = flowy_agent_store::CasStore::for_workspace(
            &ws_a,
            Arc::clone(&rt_store),
        )
        .expect("cas_a");
        let exec_a = flowy_agent_store::RollbackExecutor::new(cas_a.clone());
        let plan_bad = exec_a
            .plan_rollback(
                &flowy_agent_store::TaskId::new(t_bad).expect("tid bad"),
                flowy_agent_store::WalSeq::ZERO,
            )
            .expect("plan bad");
        let plan_good = exec_a
            .plan_rollback(&tid_good, flowy_agent_store::WalSeq::ZERO)
            .expect("plan good");

        // Task 3 (ws_deleted): seed incomplete plan, then DELETE `ws_deleted` before reboot!
        let t_del = "task-boot-deleted";
        let (pre_del, post_del) = super::mutation_guard::build_live_write_hooks(
            Arc::clone(&rt_store),
            t_del.into(),
            ws_deleted.clone(),
        );
        pre_del(&deleted_file).expect("pre del");
        std::fs::write(&deleted_file, b"deleted-v1").unwrap();
        post_del(&deleted_file, Ok(b"deleted-v1")).expect("post del");
        let cas_del = flowy_agent_store::CasStore::for_workspace(
            &ws_deleted,
            Arc::clone(&rt_store),
        )
        .expect("cas_del");
        let exec_del = flowy_agent_store::RollbackExecutor::new(cas_del);
        let _ = exec_del
            .plan_rollback(
                &flowy_agent_store::TaskId::new(t_del).expect("tid del"),
                flowy_agent_store::WalSeq::ZERO,
            )
            .expect("plan del");

        // Seed unreferenced CAS blobs in BOTH ws_a and ws_b + live blob in ws_b.
        let unref_a = cas_a
            .store_bytes(
                b"boot-multi-ws-a-unref",
                flowy_agent_store::QuotaReservationKind::Regular,
            )
            .expect("unref_a");
        assert_eq!(cas_a.release_ref(&unref_a.digest).expect("rel a"), 0);

        let cas_b = flowy_agent_store::CasStore::for_workspace(
            &ws_b,
            Arc::clone(&rt_store),
        )
        .expect("cas_b");
        let unref_b = cas_b
            .store_bytes(
                b"boot-multi-ws-b-unref",
                flowy_agent_store::QuotaReservationKind::Regular,
            )
            .expect("unref_b");
        assert_eq!(cas_b.release_ref(&unref_b.digest).expect("rel b"), 0);
        let live_b = cas_b
            .store_bytes(
                b"boot-multi-ws-b-live",
                flowy_agent_store::QuotaReservationKind::Regular,
            )
            .expect("live_b");

        (
            plan_bad.plan_id,
            plan_good.plan_id,
            run1,
            run2,
            unref_a.digest,
            unref_b.digest,
            live_b.digest,
        )
    };

    // Delete `ws_deleted` completely before reboot -> boot must NEVER resurrect it!
    std::fs::remove_dir_all(&ws_deleted).expect("remove ws_deleted");
    assert!(!flowy_core::fs::exists(&ws_deleted).unwrap_or(false));

    // Also test a symlinked/junctioned workspace root pointing outside -> boot
    // recovery must reject it fail-closed without touching the outside target!
    let ws_outside = root.join("ws_outside");
    std::fs::create_dir_all(&ws_outside).unwrap();
    let outside_sentinel = ws_outside.join("outside_secret.md");
    std::fs::write(&outside_sentinel, b"must-stay-untouched").unwrap();
    // Seed an incomplete rollback plan on a legitimate `ws_link` directory first,
    // then replace `ws_link` with a junction/symlink to `ws_outside` before reboot.
    let ws_link = root.join("ws_link");
    std::fs::create_dir_all(&ws_link).expect("create real ws_link before swap");
    {
        let link_store = flowy_agent_store::RuntimeStore::open(
            root.join("runtime.sqlite"),
            flowy_agent_store::BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("open runtime store to seed symlink workspace scope");
        let link_task =
            flowy_agent_store::TaskId::new("task-boot-link").expect("tid");
        let link_scope = flowy_agent_store::TaskScopeId::new("scope-boot-link")
            .expect("sid");
        let link_target = ws_link.join("outside_secret.md");
        link_store
            .with_short_write_tx(|tx| {
                tx.register_task_scope(&flowy_agent_store::TaskScopeRecord {
                    scope_id: link_scope.clone(),
                    task_id: link_task.clone(),
                    resource_kind: flowy_agent_store::TaskResourceKind::Fs,
                    root_locator: ws_link.display().to_string(),
                    members_json: "[]".to_owned(),
                    created_at_ms: 500,
                })?;
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: link_task.clone(),
                    session_id: flowy_agent_store::SessionId::new("sess-link")
                        .expect("sess"),
                    task_scope_id: Some(link_scope),
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 500,
                    updated_at_ms: 500,
                })?;
                tx.append_mutation_wal(&flowy_agent_store::MutationWalEntry {
                    task_id: link_task.clone(),
                    wal_seq: flowy_agent_store::WalSeq::new(1),
                    target_path: link_target.display().to_string(),
                    before_sha256: None,
                    after_sha256: Some(
                        flowy_agent_store::ContentDigest::from_bytes(
                            b"must-stay-untouched",
                        ),
                    ),
                    intent_state: flowy_agent_store::WalIntentState::Committed,
                    volume_file_id: None,
                    recorded_at_ms: 501,
                })?;
                Ok(())
            })
            .expect("seed symlink workspace WAL");
        let cas_link = flowy_agent_store::CasStore::for_workspace(
            &ws_link,
            Arc::new(link_store),
        )
        .expect("cas for ws_link plan");
        let exec_link = flowy_agent_store::RollbackExecutor::new(cas_link);
        let _ = exec_link
            .plan_rollback(&link_task, flowy_agent_store::WalSeq::ZERO)
            .expect("seed link rollback plan before symlink swap");
    }
    std::fs::remove_dir_all(&ws_link)
        .expect("remove real ws_link before replacing with symlink/junction");
    #[cfg(windows)]
    let link_created = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &ws_link.to_string_lossy(),
            &ws_outside.to_string_lossy(),
        ])
        .output()
        .is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let link_created =
        std::os::unix::fs::symlink(&ws_outside, &ws_link).is_ok();
    #[cfg(not(any(windows, unix)))]
    let link_created = false;

    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    assert!(
        !flowy_core::fs::exists(&ws_deleted).unwrap_or(false),
        "boot recovery must skip deleted workspace without resurrecting it via create_dir_all"
    );
    if link_created {
        assert_eq!(
            std::fs::read(&outside_sentinel).expect("read outside sentinel"),
            b"must-stay-untouched",
            "boot recovery must never follow a symlink/junction workspace root"
        );
        assert!(
            !flowy_core::fs::exists(ws_outside.join(".flowy")).unwrap_or(false),
            "boot recovery must never create .flowy inside a symlink/junction target"
        );
    }
    assert_eq!(
        std::fs::read(&tampered_file).expect("read tampered"),
        b"user-external-edit",
        "tampered file must never be overwritten"
    );
    assert_eq!(
        std::fs::read(&healthy_file).expect("read healthy"),
        b"PK\x03\x04healthy-v0",
        "healthy sibling plan must STILL resume despite tampered sibling plan"
    );

    let rt_store = reopened
        .work_pool()
        .existing_runtime_store()
        .expect("probe runtime store")
        .expect("runtime store");
    let cas_a = flowy_agent_store::CasStore::for_workspace(
        &ws_a,
        Arc::clone(&rt_store),
    )
    .expect("reopen cas_a");
    let cas_b = flowy_agent_store::CasStore::for_workspace(
        &ws_b,
        Arc::clone(&rt_store),
    )
    .expect("reopen cas_b");
    let exec_a = flowy_agent_store::RollbackExecutor::new(cas_a.clone());
    assert_eq!(
        exec_a
            .get_plan(&tampered_plan_id)
            .expect("q bad")
            .expect("exists")
            .state,
        flowy_agent_store::RollbackPlanState::Failed
    );
    assert_eq!(
        exec_a
            .get_plan(&healthy_plan_id)
            .expect("q good")
            .expect("exists")
            .state,
        flowy_agent_store::RollbackPlanState::Completed
    );

    // Both verify reports for the resumed task must be refreshed to Stale!
    for run_id in [&run_healthy_1, &run_healthy_2] {
        let rec = rt_store
            .get_verify_report(run_id)
            .expect("query report")
            .expect("report exists");
        assert!(
            rec.is_stale(),
            "all verify reports for resumed rollback task must be marked stale: {rec:?}"
        );
    }

    // Both workspaces' unreferenced CAS blobs must be reclaimed while live survives.
    assert!(
        cas_a.get_object(&unref_a_digest).expect("q").is_none()
            && !flowy_core::fs::exists(cas_a.object_path(&unref_a_digest))
                .unwrap_or(false)
    );
    assert!(
        cas_b.get_object(&unref_b_digest).expect("q").is_none()
            && !flowy_core::fs::exists(cas_b.object_path(&unref_b_digest))
                .unwrap_or(false)
    );
    assert!(
        cas_b.get_object(&live_b_digest).expect("q").is_some()
            && flowy_core::fs::exists(cas_b.object_path(&live_b_digest))
                .unwrap_or(false)
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn partial_multistep_rollback_failure_still_stales_rolled_back_step_verify_report()
 {
    let raw_root = scratch_dir("partial-rb-stale-sync");
    let root = crate::local_path::strip_verbatim_prefix(
        &std::fs::canonicalize(&raw_root).unwrap_or(raw_root),
    );
    let ws_boot = root.join("ws_boot");
    let ws_live = root.join("ws_live");
    std::fs::create_dir_all(&ws_boot).expect("create ws_boot");
    std::fs::create_dir_all(&ws_live).expect("create ws_live");

    let alpha = ws_boot.join("alpha.txt");
    let beta = ws_boot.join("beta.pptx");
    std::fs::write(&alpha, b"alpha-v0").expect("seed alpha");
    std::fs::write(&beta, b"PK\x03\x04beta-v0").expect("seed beta");

    let gamma = ws_live.join("gamma.txt");
    let delta = ws_live.join("delta.pptx");
    std::fs::write(&gamma, b"gamma-v0").expect("seed gamma");
    std::fs::write(&delta, b"PK\x03\x04delta-v0").expect("seed delta");

    let tid_boot =
        flowy_agent_store::TaskId::new("task-partial-boot").expect("tid boot");
    let run_boot_beta =
        flowy_agent_store::RunId::new("run-partial-boot-beta").expect("run");

    // 1. Seed a 2-step incomplete rollback plan for `ws_boot` where seq 2
    //    (`beta.pptx`) has a Fresh verify report and seq 1 (`alpha.txt`) is
    //    externally tampered before boot recovery runs.
    let boot_plan_id = {
        let initial = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let sid_boot = initial
            .create_router_project_session(crate::AgentWorkspace {
                project_id: "proj-partial-boot".into(),
                root: ws_boot.clone(),
            })
            .expect("create ws_boot session");
        initial.select_session(&sid_boot).expect("select boot");

        let rt_store = initial
            .work_pool()
            .runtime_store()
            .expect("open runtime store");
        let (pre_boot, post_boot) =
            super::mutation_guard::build_live_write_hooks(
                Arc::clone(&rt_store),
                tid_boot.as_str().to_owned(),
                ws_boot.clone(),
            );
        pre_boot(&alpha).expect("pre alpha");
        std::fs::write(&alpha, b"alpha-v1").expect("write alpha v1");
        post_boot(&alpha, Ok(b"alpha-v1")).expect("commit alpha");

        pre_boot(&beta).expect("pre beta");
        std::fs::write(&beta, b"PK\x03\x04beta-v1").expect("write beta v1");
        post_boot(&beta, Ok(b"PK\x03\x04beta-v1")).expect("commit beta");

        let (persisted_boot, _) =
            crate::verify::report_binding::persist_live_verify_report(
                &rt_store,
                &ws_boot,
                &beta,
                &run_boot_beta,
                &tid_boot,
                vec![flowy_agent_store::NamedCheckOutcome {
                    check_name: "ooxml_zip".to_owned(),
                    outcome: flowy_agent_store::CheckOutcome::Pass,
                }],
                1_000,
            )
            .expect("persist boot beta verify report");
        assert_eq!(persisted_boot.wal_seq, flowy_agent_store::WalSeq::new(2));
        assert!(persisted_boot.stale_reason.is_none());

        // Externally tamper seq 1 (`alpha.txt`) so rollback fails closed at seq 1
        // AFTER rolling back seq 2 (`beta.pptx`).
        std::fs::write(&alpha, b"user-tampered-alpha").expect("tamper alpha");

        let cas_boot = flowy_agent_store::CasStore::for_workspace(
            &ws_boot,
            Arc::clone(&rt_store),
        )
        .expect("cas_boot");
        let exec_boot = flowy_agent_store::RollbackExecutor::new(cas_boot);
        exec_boot
            .plan_rollback(&tid_boot, flowy_agent_store::WalSeq::ZERO)
            .expect("plan boot rollback")
            .plan_id
    };

    // Reopen -> boot recovery rolls back seq 2 (`beta.pptx`), fails closed on
    // seq 1 (`alpha.txt`), and MUST still mark `run_boot_beta` stale in SQLite.
    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    assert_eq!(
        std::fs::read(&beta).expect("read beta after boot"),
        b"PK\x03\x04beta-v0"
    );
    assert_eq!(
        std::fs::read(&alpha).expect("read alpha after boot"),
        b"user-tampered-alpha"
    );

    let rt_store = reopened
        .work_pool()
        .existing_runtime_store()
        .expect("probe runtime store")
        .expect("runtime store");
    let cas_boot = flowy_agent_store::CasStore::for_workspace(
        &ws_boot,
        Arc::clone(&rt_store),
    )
    .expect("reopen cas_boot");
    let exec_boot = flowy_agent_store::RollbackExecutor::new(cas_boot);
    assert_eq!(
        exec_boot
            .get_plan(&boot_plan_id)
            .expect("query boot plan")
            .expect("boot plan exists")
            .state,
        flowy_agent_store::RollbackPlanState::Failed
    );
    let boot_wal = rt_store.list_mutation_wal(&tid_boot).expect("boot wal");
    assert_eq!(boot_wal.len(), 2);
    assert_eq!(
        boot_wal[0].intent_state,
        flowy_agent_store::WalIntentState::Committed
    );
    assert_eq!(
        boot_wal[1].intent_state,
        flowy_agent_store::WalIntentState::RolledBack
    );
    let boot_report = rt_store
        .get_verify_report(&run_boot_beta)
        .expect("query boot report")
        .expect("boot report exists");
    assert!(
        boot_report.stale_reason.is_some(),
        "boot recovery partial rollback failure must still mark rolled-back seq 2 report stale in SQLite: {boot_report:?}"
    );

    // 2. Live `AgentHandle::undo_verified_mutation` path: same 2-step partial
    //    rollback failure must ALSO mark seq 2's verify report stale in SQLite.
    let sid_live = reopened
        .create_router_project_session(crate::AgentWorkspace {
            project_id: "proj-partial-live".into(),
            root: ws_live.clone(),
        })
        .expect("create ws_live session");
    reopened.select_session(&sid_live).expect("select live");

    let tid_live =
        flowy_agent_store::TaskId::new("task-partial-live").expect("tid live");
    let run_live_delta =
        flowy_agent_store::RunId::new("run-partial-live-delta").expect("run");
    rt_store
        .with_short_write_tx(|tx| {
            tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                task_id: tid_live.clone(),
                session_id: flowy_agent_store::SessionId::new(&sid_live)
                    .expect("session id"),
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: 0,
                assigned_slot: None,
                payload_json: "{}".to_owned(),
                created_at_ms: 2_000,
                updated_at_ms: 2_000,
            })
        })
        .expect("enqueue live task");

    let (pre_live, post_live) = super::mutation_guard::build_live_write_hooks(
        Arc::clone(&rt_store),
        tid_live.as_str().to_owned(),
        ws_live.clone(),
    );
    pre_live(&gamma).expect("pre gamma");
    std::fs::write(&gamma, b"gamma-v1").expect("write gamma v1");
    post_live(&gamma, Ok(b"gamma-v1")).expect("commit gamma");

    pre_live(&delta).expect("pre delta");
    std::fs::write(&delta, b"PK\x03\x04delta-v1").expect("write delta v1");
    post_live(&delta, Ok(b"PK\x03\x04delta-v1")).expect("commit delta");

    let (persisted_live, _) =
        crate::verify::report_binding::persist_live_verify_report(
            &rt_store,
            &ws_live,
            &delta,
            &run_live_delta,
            &tid_live,
            vec![flowy_agent_store::NamedCheckOutcome {
                check_name: "ooxml_zip".to_owned(),
                outcome: flowy_agent_store::CheckOutcome::Pass,
            }],
            2_010,
        )
        .expect("persist live delta verify report");
    assert_eq!(persisted_live.wal_seq, flowy_agent_store::WalSeq::new(2));
    assert!(persisted_live.stale_reason.is_none());

    std::fs::write(&gamma, b"user-tampered-gamma").expect("tamper gamma");

    let undo_err = reopened
        .undo_verified_mutation(&sid_live, tid_live.as_str(), 0)
        .expect_err("externally tampered seq 1 must fail closed");
    assert!(
        undo_err.contains("modified"),
        "expected external modification error, got: {undo_err}"
    );
    assert_eq!(
        std::fs::read(&delta).expect("read delta after undo"),
        b"PK\x03\x04delta-v0"
    );
    assert_eq!(
        std::fs::read(&gamma).expect("read gamma after undo"),
        b"user-tampered-gamma"
    );
    let live_wal = rt_store.list_mutation_wal(&tid_live).expect("live wal");
    assert_eq!(live_wal.len(), 2);
    assert_eq!(
        live_wal[0].intent_state,
        flowy_agent_store::WalIntentState::Committed
    );
    assert_eq!(
        live_wal[1].intent_state,
        flowy_agent_store::WalIntentState::RolledBack
    );
    let live_report = rt_store
        .get_verify_report(&run_live_delta)
        .expect("query live report")
        .expect("live report exists");
    assert!(
        live_report.stale_reason.is_some(),
        "undo_verified_mutation partial rollback failure must still mark rolled-back seq 2 report stale in SQLite: {live_report:?}"
    );

    drop(exec_boot);
    drop(rt_store);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn latest_verify_summary_and_undo_targets_matches_split_queries_in_single_pass()
{
    let raw_root = scratch_dir("single-pass-summary-undo");
    let root = crate::local_path::strip_verbatim_prefix(
        &std::fs::canonicalize(&raw_root).unwrap_or(raw_root),
    );
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("create ws");

    let deck = ws.join("pitch.pptx");
    let notes = ws.join("notes.md");
    std::fs::write(&deck, b"PK\x03\x04deck-v0").expect("seed deck");
    std::fs::write(&notes, b"# v0\n").expect("seed notes");

    let handle = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let (empty_summary, empty_undo) =
        handle.latest_verify_summary_and_undo_targets("nonexistent-session");
    assert!(empty_summary.is_none());
    assert_eq!(empty_undo, Vec::new());

    let sid = handle
        .create_router_project_session(crate::AgentWorkspace {
            project_id: "proj-single-pass".into(),
            root: ws.clone(),
        })
        .expect("create session");
    handle.select_session(&sid).expect("select session");

    let rt_store = handle.work_pool().runtime_store().expect("runtime store");
    let tid_deck =
        flowy_agent_store::TaskId::new("task-sp-deck").expect("tid deck");
    let tid_notes =
        flowy_agent_store::TaskId::new("task-sp-notes").expect("tid notes");
    let sess_id = flowy_agent_store::SessionId::new(&sid).expect("sess id");
    rt_store
        .with_short_write_tx(|tx| {
            for (idx, tid) in [&tid_deck, &tid_notes].into_iter().enumerate() {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: tid.clone(),
                    session_id: sess_id.clone(),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 1_000 + i64::try_from(idx).unwrap_or(0),
                    updated_at_ms: 1_000 + i64::try_from(idx).unwrap_or(0),
                })?;
            }
            Ok(())
        })
        .expect("enqueue tasks");

    let (pre_deck, post_deck) = super::mutation_guard::build_live_write_hooks(
        Arc::clone(&rt_store),
        tid_deck.as_str().to_owned(),
        ws.clone(),
    );
    pre_deck(&deck).expect("pre deck");
    std::fs::write(&deck, b"PK\x03\x04deck-v1").expect("write deck");
    post_deck(&deck, Ok(b"PK\x03\x04deck-v1")).expect("commit deck");

    let run_deck =
        flowy_agent_store::RunId::new("run-sp-deck").expect("run deck");
    crate::verify::report_binding::persist_live_verify_report(
        &rt_store,
        &ws,
        &deck,
        &run_deck,
        &tid_deck,
        vec![flowy_agent_store::NamedCheckOutcome {
            check_name: "ooxml_zip".to_owned(),
            outcome: flowy_agent_store::CheckOutcome::Pass,
        }],
        1_010,
    )
    .expect("persist deck report");

    let (pre_notes, post_notes) = super::mutation_guard::build_live_write_hooks(
        Arc::clone(&rt_store),
        tid_notes.as_str().to_owned(),
        ws,
    );
    pre_notes(&notes).expect("pre notes");
    std::fs::write(&notes, b"# v1\n").expect("write notes");
    post_notes(&notes, Ok(b"# v1\n")).expect("commit notes");

    let (combined_summary, combined_undo) =
        handle.latest_verify_summary_and_undo_targets(&sid);
    let split_summary = handle.latest_verify_summary_context(&sid);
    let split_undo = handle.latest_session_undo_targets(&sid);

    assert_eq!(combined_summary, split_summary);
    assert_eq!(combined_undo, split_undo);
    let summary = combined_summary.expect("expected verify summary");
    assert_eq!(summary.report.run_id, run_deck);
    assert_eq!(summary.undo_targets.len(), 1);
    assert_eq!(combined_undo.len(), 2);

    drop(rt_store);
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_recovery_isolates_damaged_owned_in_progress_plan_and_stales_rolled_back_verify_report()
 {
    let raw_root = scratch_dir("boot-damaged-inprog-stale");
    let root = crate::local_path::strip_verbatim_prefix(
        &std::fs::canonicalize(&raw_root).unwrap_or(raw_root),
    );
    let ws = root.join("ws_boot");
    let sub = ws.join("sub");
    std::fs::create_dir_all(&sub).expect("create sub");

    let alpha = sub.join("alpha.txt");
    let beta = ws.join("beta.pptx");
    std::fs::write(&alpha, b"alpha-v0").expect("seed alpha");
    std::fs::write(&beta, b"PK\x03\x04beta-v0").expect("seed beta");

    let tid = flowy_agent_store::TaskId::new("task-damaged-boot").expect("tid");
    let run_beta =
        flowy_agent_store::RunId::new("run-damaged-boot-beta").expect("run");

    let plan_id = {
        let initial = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let sid = initial
            .create_router_project_session(crate::AgentWorkspace {
                project_id: "proj-damaged-boot".into(),
                root: ws.clone(),
            })
            .expect("create ws session");
        initial.select_session(&sid).expect("select");

        let rt_store = initial
            .work_pool()
            .runtime_store()
            .expect("open runtime store");
        let (pre_hook, post_hook) =
            super::mutation_guard::build_live_write_hooks(
                Arc::clone(&rt_store),
                tid.as_str().to_owned(),
                ws.clone(),
            );
        pre_hook(&alpha).expect("pre alpha");
        std::fs::write(&alpha, b"alpha-v1").expect("write alpha");
        post_hook(&alpha, Ok(b"alpha-v1")).expect("commit alpha");

        pre_hook(&beta).expect("pre beta");
        std::fs::write(&beta, b"PK\x03\x04beta-v1").expect("write beta");
        post_hook(&beta, Ok(b"PK\x03\x04beta-v1")).expect("commit beta");

        let (persisted, _) =
            crate::verify::report_binding::persist_live_verify_report(
                &rt_store,
                &ws,
                &beta,
                &run_beta,
                &tid,
                vec![flowy_agent_store::NamedCheckOutcome {
                    check_name: "ooxml_zip".to_owned(),
                    outcome: flowy_agent_store::CheckOutcome::Pass,
                }],
                1_000,
            )
            .expect("persist beta verify report");
        assert!(persisted.stale_reason.is_none());

        let cas = flowy_agent_store::CasStore::for_workspace(
            &ws,
            Arc::clone(&rt_store),
        )
        .expect("cas");
        let exec = flowy_agent_store::RollbackExecutor::new(cas);
        let plan = exec
            .plan_rollback(&tid, flowy_agent_store::WalSeq::ZERO)
            .expect("plan rollback");
        // Roll back step 2 (`beta.pptx`) then simulate crash at seq 1 (`InProgress`).
        exec.execute_next_step(&plan.plan_id)
            .expect("step 2 beta rollback");
        assert_eq!(
            std::fs::read(&beta).expect("beta v0"),
            b"PK\x03\x04beta-v0"
        );

        // Before reboot, inner `.flowy` appears under `ws/sub/`, damaging step 1 ownership.
        std::fs::create_dir_all(sub.join(".flowy")).expect("seed inner .flowy");
        plan.plan_id
    };

    // Reopen -> boot recovery MUST isolate damaged owned plan to `Failed` and mark `beta` Stale.
    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let rt_store = reopened
        .work_pool()
        .existing_runtime_store()
        .expect("probe runtime store")
        .expect("runtime store");
    let cas =
        flowy_agent_store::CasStore::for_workspace(&ws, Arc::clone(&rt_store))
            .expect("reopen cas");
    let exec = flowy_agent_store::RollbackExecutor::new(cas);
    assert_eq!(
        exec.get_plan(&plan_id)
            .expect("query plan")
            .expect("plan exists")
            .state,
        flowy_agent_store::RollbackPlanState::Failed
    );
    let report = rt_store
        .get_verify_report(&run_beta)
        .expect("query report")
        .expect("report exists");
    assert!(
        report.stale_reason.is_some() && !report.is_fully_passed(),
        "boot recovery must mark rolled-back beta report stale even when remaining step ownership is damaged: {report:?}"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn prepared_undo_preserves_external_changes_and_deletion() {
    // Covers Codex P0 scenarios: committed + prepared-existing + prepared-new + prepared-existing-deleted.
    for (case, existing, committed, delete_external) in [
        ("committed", true, true, false),
        ("prepared-existing", true, false, false),
        ("prepared-new", false, false, false),
        ("prepared-existing-deleted", true, false, true),
    ] {
        let raw = scratch_dir(&format!("p0-prepared-ext-{case}"));
        let root = crate::local_path::strip_verbatim_prefix(
            &std::fs::canonicalize(&raw).unwrap_or(raw),
        );
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let path = ws.join("note.txt");
        if existing {
            std::fs::write(&path, b"base").expect("seed base");
        }

        crate::handle::tests::prepare_installed_bundles(&root);
        let handle = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let sid = handle
            .create_router_project_session(crate::AgentWorkspace {
                project_id: format!("p-ext-{case}"),
                root: ws.clone(),
            })
            .expect("create project session");
        handle.select_session(&sid).expect("select session");

        let store = handle
            .work_pool()
            .runtime_store()
            .expect("open runtime store");
        let tid = flowy_agent_store::TaskId::new(format!("task-ext-{case}"))
            .expect("tid");
        store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: tid.clone(),
                    session_id: flowy_agent_store::SessionId::new(&sid)
                        .expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 1_000,
                    updated_at_ms: 1_000,
                })
            })
            .expect("enqueue work");

        let (pre, post) = super::mutation_guard::build_live_write_hooks(
            Arc::clone(&store),
            tid.as_str().to_owned(),
            ws.clone(),
        );
        pre(&path).expect("pre write");
        std::fs::write(&path, b"tool bytes").expect("tool write");
        if committed {
            post(&path, Ok(b"tool bytes")).expect("commit write");
        } else {
            assert!(
                post(&path, Err("reported write failure")).is_err(),
                "[{case}] abort after disk change must fail closed"
            );
        }

        if delete_external {
            std::fs::remove_file(&path).expect("user deletes file");
        } else {
            std::fs::write(&path, b"new human work").expect("user edits file");
        }

        let cas =
            flowy_agent_store::CasStore::for_workspace(&ws, Arc::clone(&store))
                .expect("cas");
        let quota_before = cas
            .quota_snapshot()
            .expect("quota before")
            .used_rollback_bytes;
        let expected_before_digest = existing
            .then(|| flowy_agent_store::ContentDigest::from_bytes(b"base"));

        let targets = handle.latest_session_undo_targets(&sid);
        assert_eq!(targets.len(), 1, "[{case}] expected 1 undo anchor");
        let anchor = &targets[0];

        for attempt in 1..=2 {
            let undo_res = handle.undo_verified_mutation(
                &sid,
                &anchor.task_id,
                anchor.target_wal_seq,
            );
            assert!(
                undo_res.is_err(),
                "[{case} attempt {attempt}] ordinary undo must reject external edit/deletion, got {undo_res:?}"
            );
            if delete_external {
                assert!(
                    !flowy_core::fs::exists(&path).expect("exists check"),
                    "[{case} attempt {attempt}] ordinary undo must NOT resurrect user-deleted file"
                );
            } else {
                assert_eq!(
                    std::fs::read_to_string(&path).ok().as_deref(),
                    Some("new human work"),
                    "[{case} attempt {attempt}] ordinary undo must preserve user content"
                );
            }
            let expected_state = if committed {
                flowy_agent_store::WalIntentState::Committed
            } else {
                flowy_agent_store::WalIntentState::Prepared
            };
            let wal = store.list_mutation_wal(&tid).expect("list wal");
            assert_eq!(
                wal[0].intent_state, expected_state,
                "[{case} attempt {attempt}] WAL state must remain {expected_state:?}"
            );
            assert_eq!(
                cas.quota_snapshot()
                    .expect("quota after")
                    .used_rollback_bytes,
                quota_before,
                "[{case} attempt {attempt}] rollback quota must remain intact"
            );
            if let Some(before_digest) = expected_before_digest {
                cas.verify_object(&before_digest).expect("backup preserved");
            }
        }

        drop((pre, post, cas, store, handle));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn prepared_undo_supports_conflict_preserving_recovery_retry_and_reopen() {
    // 1. Explicit conflict-preserving recovery via AgentHandle preserves user edits
    //    for both prepared-existing and prepared-new, restores deleted existing file,
    //    and frees rollback quota cleanly to 0 B.
    for (case, existing, delete_external) in [
        ("prepared-existing", true, false),
        ("prepared-new", false, false),
        ("prepared-existing-deleted", true, true),
    ] {
        let raw = scratch_dir(&format!("p0-preserve-{case}"));
        let root = crate::local_path::strip_verbatim_prefix(
            &std::fs::canonicalize(&raw).unwrap_or(raw),
        );
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let path = ws.join("note.txt");
        if existing {
            std::fs::write(&path, b"base").expect("seed base");
        }

        crate::handle::tests::prepare_installed_bundles(&root);
        let handle = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let sid = handle
            .create_router_project_session(crate::AgentWorkspace {
                project_id: format!("p-pres-{case}"),
                root: ws.clone(),
            })
            .expect("create session");
        handle.select_session(&sid).expect("select");
        let store = handle
            .work_pool()
            .runtime_store()
            .expect("open runtime store");
        let tid = flowy_agent_store::TaskId::new(format!("task-pres-{case}"))
            .expect("tid");
        store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: tid.clone(),
                    session_id: flowy_agent_store::SessionId::new(&sid)
                        .expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 1_000,
                    updated_at_ms: 1_000,
                })
            })
            .expect("enqueue");

        let (pre, post) = super::mutation_guard::build_live_write_hooks(
            Arc::clone(&store),
            tid.as_str().to_owned(),
            ws.clone(),
        );
        pre(&path).expect("pre");
        std::fs::write(&path, b"tool bytes").expect("tool write");
        assert!(post(&path, Err("write error")).is_err());

        if delete_external {
            std::fs::remove_file(&path).expect("user deletes");
        } else {
            std::fs::write(&path, b"new human work").expect("user edits");
        }

        // First ordinary undo rejects without touching disk.
        let targets = handle.latest_session_undo_targets(&sid);
        assert_eq!(targets.len(), 1);
        assert!(
            handle
                .undo_verified_mutation(
                    &sid,
                    &targets[0].task_id,
                    targets[0].target_wal_seq,
                )
                .is_err(),
            "[{case}] ordinary undo must fail closed"
        );

        // Explicit conflict-preserving recovery saves current copy (when present),
        // restores pre-image (or removes new file), and frees rollback quota to 0 B.
        let report = handle
            .undo_verified_mutation_preserving_conflicts(
                &sid,
                &targets[0].task_id,
                targets[0].target_wal_seq,
            )
            .expect("conflict-preserving undo must succeed");
        assert_eq!(
            report.plan.state,
            flowy_agent_store::RollbackPlanState::Completed
        );
        if delete_external {
            assert_eq!(
                report.preserved_copies.len(),
                0,
                "[{case}] deleted file has no disk bytes to copy"
            );
            assert_eq!(std::fs::read(&path).expect("restored base"), b"base");
        } else {
            assert_eq!(report.preserved_copies.len(), 1);
            assert_eq!(
                std::fs::read(&report.preserved_copies[0].copy_path)
                    .expect("read preserved copy"),
                b"new human work"
            );
            if existing {
                assert_eq!(std::fs::read(&path).expect("restored"), b"base");
            } else {
                assert!(!flowy_core::fs::exists(&path).expect("removed"));
            }
        }
        let cas =
            flowy_agent_store::CasStore::for_workspace(&ws, Arc::clone(&store))
                .expect("cas");
        assert_eq!(
            cas.quota_snapshot().expect("q0").used_rollback_bytes,
            0,
            "[{case}] quota must settle to 0 B"
        );

        drop((pre, post, cas, store, handle));
        let _ = std::fs::remove_dir_all(&root);
    }

    // 2. Writer-verified retry after failed Prepared write -> ordinary undo succeeds end-to-end
    //    via AgentHandle::undo_verified_mutation across restart.
    let raw_retry = scratch_dir("p0-retry-after-prepared");
    let root_retry = crate::local_path::strip_verbatim_prefix(
        &std::fs::canonicalize(&raw_retry).unwrap_or(raw_retry),
    );
    let ws_retry = root_retry.join("ws");
    std::fs::create_dir_all(&ws_retry).expect("create ws");
    let doc = ws_retry.join("retry.txt");
    std::fs::write(&doc, b"v0").expect("seed v0");
    let tid_retry = flowy_agent_store::TaskId::new("task-retry-ok").expect("t");

    let sid_retry = {
        crate::handle::tests::prepare_installed_bundles(&root_retry);
        let handle = crate::AgentHandle::with_config(
            root_retry.clone(),
            crate::LlmConfig::default(),
        );
        let sid = handle
            .create_router_project_session(crate::AgentWorkspace {
                project_id: "p-retry".into(),
                root: ws_retry.clone(),
            })
            .expect("create session");
        handle.select_session(&sid).expect("select");
        let store = handle.work_pool().runtime_store().expect("store");
        store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: tid_retry.clone(),
                    session_id: flowy_agent_store::SessionId::new(&sid)
                        .expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 1_000,
                    updated_at_ms: 1_000,
                })
            })
            .expect("enqueue");
        let (pre, post) = super::mutation_guard::build_live_write_hooks(
            Arc::clone(&store),
            tid_retry.as_str().to_owned(),
            ws_retry.clone(),
        );
        // Attempt 1 writes known bytes then fails post-write -> writer explicitly records
        // its trusted post-write digest on seq 1.
        pre(&doc).expect("pre 1");
        std::fs::write(&doc, b"partial-1").expect("write 1");
        assert!(post(&doc, Err("sync fail")).is_err());
        let cas_retry = flowy_agent_store::CasStore::for_workspace(
            &ws_retry,
            Arc::clone(&store),
        )
        .expect("cas retry");
        flowy_agent_store::RollbackExecutor::new(cas_retry)
            .record_prepared_written_digest(
                &tid_retry,
                flowy_agent_store::WalSeq::new(1),
                flowy_agent_store::ContentDigest::from_bytes(b"partial-1"),
            )
            .expect("record writer-known post-write digest");
        // Attempt 2 retries cleanly and commits seq 2.
        pre(&doc).expect("pre 2");
        std::fs::write(&doc, b"v2-final").expect("write 2");
        post(&doc, Ok(b"v2-final")).expect("commit 2");
        sid
    };

    // Reopen across restart -> ordinary undo verifies seq 2 -> seq 1 (trusted digest) -> v0!
    let reopened = crate::AgentHandle::with_config(
        root_retry.clone(),
        crate::LlmConfig::default(),
    );
    let targets = reopened.latest_session_undo_targets(&sid_retry);
    assert_eq!(targets.len(), 1);
    let report = reopened
        .undo_verified_mutation(
            &sid_retry,
            &targets[0].task_id,
            targets[0].target_wal_seq,
        )
        .expect("ordinary undo after writer-verified retry must succeed");
    assert_eq!(report.steps_executed, 2);
    assert_eq!(report.preserved_copies.len(), 0);
    assert_eq!(std::fs::read(&doc).expect("restored v0"), b"v0");
    let store2 = reopened.work_pool().runtime_store().expect("store2");
    let cas2 = flowy_agent_store::CasStore::for_workspace(&ws_retry, store2)
        .expect("cas2");
    assert_eq!(cas2.quota_snapshot().expect("q0").used_rollback_bytes, 0);

    drop((cas2, reopened));
    let _ = std::fs::remove_dir_all(&root_retry);

    // 3. Codex Required 1 regression: intervening human edit between unverified seq 1 Prepared
    //    and committed seq 2 (including Windows distinct Unicode filenames `team-İ.txt` vs
    //    `team-i̇.txt`) MUST NEVER inherit trust from seq 2's before_sha256!
    for (case, existing, preserve, unicode_alias) in [
        ("existing", true, false, false),
        ("new", false, false, false),
        ("existing-copy", true, true, false),
        ("new-copy", false, true, false),
        ("unicode", true, false, true),
        ("unicode-copy", true, true, true),
    ] {
        if unicode_alias && !cfg!(windows) {
            continue;
        }
        let raw = scratch_dir(&format!("p0-retry-intervening-{case}"));
        let root = crate::local_path::strip_verbatim_prefix(
            &std::fs::canonicalize(&raw).unwrap_or(raw),
        );
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("create ws");
        let path = ws.join(if unicode_alias {
            "team-\u{130}.txt"
        } else {
            "note.txt"
        });
        if existing {
            std::fs::write(&path, b"base").expect("seed base");
        }
        crate::handle::tests::prepare_installed_bundles(&root);
        let handle = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let sid = handle
            .create_router_project_session(crate::AgentWorkspace {
                project_id: format!("p-intervene-{case}"),
                root: ws.clone(),
            })
            .expect("create session");
        handle.select_session(&sid).expect("select");
        let store = handle.work_pool().runtime_store().expect("store");
        let tid =
            flowy_agent_store::TaskId::new(format!("task-intervene-{case}"))
                .expect("tid");
        store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: tid.clone(),
                    session_id: flowy_agent_store::SessionId::new(&sid)
                        .expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 1_000,
                    updated_at_ms: 1_000,
                })
            })
            .expect("enqueue");
        let (pre, post) = super::mutation_guard::build_live_write_hooks(
            Arc::clone(&store),
            tid.as_str().to_owned(),
            ws.clone(),
        );
        pre(&path).expect("pre 1");
        std::fs::write(&path, b"tool bytes").expect("write 1");
        assert!(post(&path, Err("reported write failure")).is_err());

        // User saves new content BEFORE the agent retries!
        std::fs::write(&path, b"new human work").expect("human save");

        let retry = if unicode_alias {
            let distinct = ws.join("team-i\u{307}.txt");
            assert!(
                !flowy_core::fs::exists(&distinct).expect("distinct absent")
            );
            std::fs::write(&distinct, b"new human work")
                .expect("seed distinct");
            assert_ne!(
                flowy_core::fs::canonicalize(&path).expect("canon a"),
                flowy_core::fs::canonicalize(&distinct).expect("canon b")
            );
            distinct
        } else {
            path.clone()
        };
        pre(&retry).expect("pre 2");
        std::fs::write(&retry, b"second tool write").expect("write 2");
        post(&retry, Ok(b"second tool write")).expect("commit 2");

        let targets = handle.latest_session_undo_targets(&sid);
        let anchor = &targets[0];
        assert_eq!(anchor.target_wal_seq, 0);
        let cas =
            flowy_agent_store::CasStore::for_workspace(&ws, Arc::clone(&store))
                .expect("cas");

        if preserve {
            let rep = handle
                .undo_verified_mutation_preserving_conflicts(
                    &sid,
                    &anchor.task_id,
                    anchor.target_wal_seq,
                )
                .expect("explicit conflict-preserving undo must succeed");
            assert!(
                rep.preserved_copies.iter().any(|c| {
                    c.target_path == path
                        && std::fs::read(&c.copy_path).ok().as_deref()
                            == Some(b"new human work".as_slice())
                }),
                "[{case}] explicit undo must preserve readable human copy: {:?}",
                rep.preserved_copies
            );
            if existing {
                assert_eq!(std::fs::read(&path).expect("restored"), b"base");
            } else {
                assert!(!flowy_core::fs::exists(&path).expect("removed"));
            }
            assert_eq!(
                cas.quota_snapshot().expect("q0").used_rollback_bytes,
                0
            );
        } else {
            let err = handle
                .undo_verified_mutation(
                    &sid,
                    &anchor.task_id,
                    anchor.target_wal_seq,
                )
                .expect_err("ordinary undo MUST stop at unverified seq 1");
            assert!(
                err.contains("has no verified post-write digest"),
                "[{case}] expected PreparedContentUnverified, got: {err}"
            );
            assert_eq!(
                std::fs::read(&path).expect("human bytes kept"),
                b"new human work",
                "[{case}] ordinary undo must preserve human work on disk"
            );
            let wal_after = store.list_mutation_wal(&tid).expect("wal after");
            assert_eq!(
                wal_after[0].intent_state,
                flowy_agent_store::WalIntentState::Prepared,
                "[{case}] seq 1 must remain Prepared with backup intact"
            );
            if existing {
                assert_eq!(
                    cas.quota_snapshot().expect("q kept").used_rollback_bytes,
                    4
                );
            }
        }

        drop((pre, post, cas, store, handle));
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn boot_recovery_preserves_os_distinct_roots_gcs_sessionless_cas_root_and_recovers_unmutated_prepared_tail()
 {
    let raw_root = scratch_dir("pr4c3-boot-distinct-and-prepared");
    let root = crate::local_path::strip_verbatim_prefix(
        &std::fs::canonicalize(&raw_root).unwrap_or(raw_root),
    );
    #[cfg(windows)]
    let (ws_a, ws_b) =
        (root.join("team-\u{0130}"), root.join("team-i\u{0307}"));
    #[cfg(not(windows))]
    let (ws_a, ws_b) = (root.join("team\\client"), root.join("team/client"));
    let ws_orphan_gc = root.join("ws_orphan_gc");
    let ws_prep = root.join("ws_prep");
    std::fs::create_dir_all(&ws_a).expect("ws_a");
    std::fs::create_dir_all(&ws_b).expect("ws_b");
    std::fs::create_dir_all(&ws_orphan_gc).expect("ws_orphan_gc");
    std::fs::create_dir_all(&ws_prep).expect("ws_prep");

    let doc_a = ws_a.join("a.txt");
    let doc_b = ws_b.join("b.txt");
    let doc_prep = ws_prep.join("prep.txt");
    std::fs::write(&doc_a, b"a-orig").expect("a0");
    std::fs::write(&doc_b, b"b-orig").expect("b0");
    std::fs::write(&doc_prep, b"prep-orig-12").expect("p0");

    let tid_a = flowy_agent_store::TaskId::new("task-os-a").expect("ta");
    let tid_b = flowy_agent_store::TaskId::new("task-os-b").expect("tb");
    let tid_prep =
        flowy_agent_store::TaskId::new("task-unmutated-prep").expect("tp");

    let orphan_digest = {
        let initial = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let rt_store = initial
            .work_pool()
            .runtime_store()
            .expect("open runtime store");

        // 1. Seed incomplete rollback plans on BOTH OS-distinct roots (`ws_a` and `ws_b`).
        for (ws, doc, tid, edited) in [
            (&ws_a, &doc_a, &tid_a, b"a-edit".as_slice()),
            (&ws_b, &doc_b, &tid_b, b"b-edit".as_slice()),
        ] {
            let cas = flowy_agent_store::CasStore::for_workspace(
                ws,
                Arc::clone(&rt_store),
            )
            .expect("cas");
            let exec = flowy_agent_store::RollbackExecutor::new(cas);
            let w =
                exec.record_prepared_mutation(tid, doc, None).expect("prep");
            std::fs::write(doc, edited).expect("write");
            exec.commit_mutation(
                tid,
                w.wal_seq,
                flowy_agent_store::ContentDigest::from_bytes(edited),
            )
            .expect("commit");
            exec.plan_rollback(tid, flowy_agent_store::WalSeq::ZERO)
                .expect("plan");
        }

        // 2. Seed a sessionless, scope-less, WAL-less unreferenced CAS object in `ws_orphan_gc`.
        let cas_orphan = flowy_agent_store::CasStore::for_workspace(
            &ws_orphan_gc,
            Arc::clone(&rt_store),
        )
        .expect("cas_orphan");
        let rec = cas_orphan
            .store_bytes(
                b"orphan-gc-bytes",
                flowy_agent_store::QuotaReservationKind::Regular,
            )
            .expect("store orphan");
        cas_orphan.release_ref(&rec.digest).expect("release orphan");

        // 3. Seed an unmutated crashed `Prepared` tail via production write hooks (no post_hook!).
        let (pre_prep, _post_prep) =
            super::mutation_guard::build_live_write_hooks(
                Arc::clone(&rt_store),
                tid_prep.as_str().to_owned(),
                ws_prep,
            );
        pre_prep(&doc_prep).expect("pre_prep");
        rec.digest
    };

    // Reopen -> boot recovery must resume BOTH OS-distinct plans, GC `ws_orphan_gc`,
    // and recover the unmutated crashed `Prepared` tail to `Failed` with 0 B rollback quota.
    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    assert_eq!(
        std::fs::read(&doc_a).expect("read a"),
        b"a-orig",
        "OS-distinct root A must resume at boot"
    );
    assert_eq!(
        std::fs::read(&doc_b).expect("read b"),
        b"b-orig",
        "OS-distinct root B must NOT be collapsed by lexical dedupe_paths"
    );
    assert_eq!(
        std::fs::read(&doc_prep).expect("read prep"),
        b"prep-orig-12",
        "unmutated Prepared target bytes must stay untouched"
    );

    let rt_store = reopened
        .work_pool()
        .existing_runtime_store()
        .expect("probe runtime store")
        .expect("runtime store");
    let cas_orphan = flowy_agent_store::CasStore::for_workspace(
        &ws_orphan_gc,
        Arc::clone(&rt_store),
    )
    .expect("reopen cas_orphan");
    assert!(
        cas_orphan.get_object(&orphan_digest).expect("q").is_none(),
        "sessionless cas_object_roots root must be discovered and GC'd at boot"
    );
    let wal_prep = rt_store.list_mutation_wal(&tid_prep).expect("wal_prep");
    assert_eq!(wal_prep.len(), 1);
    assert_eq!(
        wal_prep[0].intent_state,
        flowy_agent_store::WalIntentState::Failed,
        "unmutated crashed Prepared tail must be recovered to Failed at boot"
    );
    assert_eq!(
        cas_orphan
            .quota_snapshot()
            .expect("quota")
            .used_rollback_bytes,
        0,
        "rollback quota must return to 0 B after boot recovery"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_recovery_skips_fail_closed_when_writer_shared_guard_held_preserving_running_work_and_prepared_wal()
 {
    let root = scratch_dir("boot-live-writer-skip");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("create ws");
    let target = ws.join("live.txt");
    std::fs::write(&target, b"live-before-14").expect("seed live");
    let tid =
        flowy_agent_store::TaskId::new("task-boot-live-guard").expect("tid");

    let seed_store = Arc::new(
        flowy_agent_store::RuntimeStore::open(
            root.join("runtime.sqlite"),
            flowy_agent_store::BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("open seed store"),
    );
    seed_store
        .with_short_write_tx(|tx| {
            tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                task_id: tid.clone(),
                session_id: flowy_agent_store::SessionId::new("sess-live")
                    .expect("sess"),
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: 0,
                assigned_slot: None,
                payload_json: "{}".to_owned(),
                created_at_ms: 100,
                updated_at_ms: 100,
            })?;
            let claimed = tx.claim_next_queued_work(
                flowy_agent_store::WorkSlotId::new(1).expect("slot"),
                101,
            )?;
            assert!(claimed.is_some(), "must claim seeded running task");
            Ok(())
        })
        .expect("seed running work_queue row");

    let cas = flowy_agent_store::CasStore::for_workspace(
        &ws,
        Arc::clone(&seed_store),
    )
    .expect("cas");
    let exec = flowy_agent_store::RollbackExecutor::new(cas.clone());
    let live_guard = exec
        .begin_prepared_mutation(&tid, &target, None)
        .expect("begin v5 prepared mutation");

    // Peer AgentHandle boots while live_guard holds Level-1 shared lock -> MUST skip fail-closed.
    let peer_while_live = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    assert_eq!(
        seed_store
            .get_work_item(&tid)
            .expect("get work")
            .expect("work exists")
            .status,
        WorkQueueStatus::Running,
        "boot recovery must NOT wipe live peer running work_queue row while writer lock is held"
    );
    let wal_live = seed_store.list_mutation_wal(&tid).expect("list wal live");
    assert_eq!(wal_live.len(), 1);
    assert_eq!(
        wal_live[0].intent_state,
        flowy_agent_store::WalIntentState::Prepared,
        "boot recovery must NOT abort live Prepared WAL while writer lock is held"
    );
    assert_eq!(
        cas.quota_snapshot().expect("q live").used_rollback_bytes,
        14
    );
    drop(peer_while_live);

    // Simulate writer crash: drop live_guard without commit/abort, then boot again.
    drop(live_guard);
    drop(exec);
    drop(cas);
    drop(seed_store);

    let after_crash = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let rt_store = after_crash
        .work_pool()
        .existing_runtime_store()
        .expect("probe runtime store")
        .expect("runtime store");
    assert_ne!(
        rt_store
            .get_work_item(&tid)
            .expect("get work after crash")
            .expect("work exists")
            .status,
        WorkQueueStatus::Running,
        "boot recovery must reconcile orphaned running row once writer lock is released"
    );
    let wal_after = rt_store.list_mutation_wal(&tid).expect("list wal after");
    assert_eq!(wal_after.len(), 1);
    assert_eq!(
        wal_after[0].intent_state,
        flowy_agent_store::WalIntentState::Failed,
        "unmutated crashed v5 Prepared tail must recover to Failed on next boot"
    );
    let cas_after = flowy_agent_store::CasStore::open_existing(
        ws.join(".flowy").join("cas"),
        Arc::clone(&rt_store),
    )
    .expect("open existing cas");
    assert_eq!(
        cas_after
            .quota_snapshot()
            .expect("q after")
            .used_rollback_bytes,
        0
    );
    assert_eq!(
        std::fs::read(&target).expect("read target"),
        b"live-before-14"
    );

    drop(after_crash);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_discovery_preserves_conflicting_scope_voucher_target_stops_at_incomplete_inner_flowy_and_does_not_resurrect_deleted_ws()
 {
    let root = scratch_dir("boot-discovery-fail-closed");
    let ws_scope = root.join("ws_scope");
    let ws_target = root.join("ws_target");
    let ws_outer = root.join("ws_outer");
    let ws_inner = ws_outer.join("inner");
    let ws_deleted = root.join("ws_deleted");
    let ws_order_a = root.join("ws_order_a");
    let ws_order_b = root.join("ws_order_b");
    for d in [
        &ws_scope,
        &ws_target,
        &ws_outer,
        &ws_inner,
        &ws_deleted,
        &ws_order_a,
        &ws_order_b,
    ] {
        std::fs::create_dir_all(d).expect("create dir");
    }

    let tid_conflict =
        flowy_agent_store::TaskId::new("task-scope-conflict").expect("tid1");
    let tid_inner =
        flowy_agent_store::TaskId::new("task-inner-incomplete").expect("tid2");
    let tid_order_a =
        flowy_agent_store::TaskId::new("task-order-a").expect("tid3");
    let tid_order_b =
        flowy_agent_store::TaskId::new("task-order-b").expect("tid4");

    let conflict_doc = ws_target.join("conflict.txt");
    std::fs::write(&conflict_doc, b"conflict-v0").expect("seed conflict");
    let inner_doc = ws_inner.join("inner_new.txt");
    let order_a_doc = ws_order_a.join("a.txt");
    let order_b_doc = ws_order_b.join("b.txt");
    std::fs::write(&order_a_doc, b"order-a-orig").expect("seed a");
    std::fs::write(&order_b_doc, b"order-b-orig").expect("seed b");

    let (conflict_plan_id, inner_plan_id) = {
        let store = Arc::new(
            flowy_agent_store::RuntimeStore::open(
                root.join("runtime.sqlite"),
                flowy_agent_store::BootId::generate(),
                HostImmutableConfig::default(),
            )
            .expect("open store"),
        );

        // 1. Conflicting task_scope (`ws_scope`) vs voucher/target (`ws_target`).
        let _cas_scope = flowy_agent_store::CasStore::for_workspace(
            &ws_scope,
            Arc::clone(&store),
        )
        .expect("cas_scope");
        let cas_target = flowy_agent_store::CasStore::for_workspace(
            &ws_target,
            Arc::clone(&store),
        )
        .expect("cas_target");
        let exec_target = flowy_agent_store::RollbackExecutor::new(cas_target);
        let g = exec_target
            .begin_prepared_mutation(&tid_conflict, &conflict_doc, None)
            .expect("prep conflict");
        std::fs::write(&conflict_doc, b"conflict-v1").expect("write conflict");
        g.commit(flowy_agent_store::ContentDigest::from_bytes(b"conflict-v1"))
            .expect("commit conflict");
        let conflict_plan = exec_target
            .plan_rollback(&tid_conflict, flowy_agent_store::WalSeq::ZERO)
            .expect("plan conflict");
        let conflict_scope_id =
            flowy_agent_store::TaskScopeId::new("scope-conflict-mismatch")
                .expect("sid");
        store
            .with_short_write_tx(|tx| {
                tx.register_task_scope(&flowy_agent_store::TaskScopeRecord {
                    scope_id: conflict_scope_id.clone(),
                    task_id: tid_conflict.clone(),
                    resource_kind: flowy_agent_store::TaskResourceKind::Fs,
                    root_locator: ws_scope.display().to_string(),
                    members_json: "[]".to_owned(),
                    created_at_ms: 100,
                })?;
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: tid_conflict.clone(),
                    session_id: flowy_agent_store::SessionId::new(
                        "sess-conflict",
                    )
                    .expect("sess"),
                    task_scope_id: Some(conflict_scope_id),
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 100,
                    updated_at_ms: 100,
                })?;
                tx.update_work_status(
                    &tid_conflict,
                    WorkQueueStatus::Completed,
                    101,
                )?;
                Ok(())
            })
            .expect("bind conflicting task_scope");

        // 2. Incomplete inner `.flowy` (no `cas`) inside `ws_outer/.flowy/cas`:
        // seed a file-creation WAL (`before_sha256 == None`, zero vouchers on `ws_outer`)
        // + incomplete plan via public API, then create incomplete inner `.flowy` before boot.
        let cas_outer = flowy_agent_store::CasStore::for_workspace(
            &ws_outer,
            Arc::clone(&store),
        )
        .expect("cas_outer");
        let exec_outer = flowy_agent_store::RollbackExecutor::new(cas_outer);
        let g_inner = exec_outer
            .begin_prepared_mutation(&tid_inner, &inner_doc, None)
            .expect("prep inner creation");
        std::fs::write(&inner_doc, b"inner-v1").expect("write inner v1");
        g_inner
            .commit(flowy_agent_store::ContentDigest::from_bytes(b"inner-v1"))
            .expect("commit inner creation");
        let inner_plan = exec_outer
            .plan_rollback(&tid_inner, flowy_agent_store::WalSeq::ZERO)
            .expect("plan inner");
        // Now introduce an incomplete inner `.flowy` (NO `cas` subdir) before boot.
        std::fs::create_dir_all(ws_inner.join(".flowy"))
            .expect("create incomplete inner .flowy");

        // 3. Deleted workspace referenced in `task_scopes` and `cas_object_roots`.
        let cas_del = flowy_agent_store::CasStore::for_workspace(
            &ws_deleted,
            Arc::clone(&store),
        )
        .expect("cas_del");
        let rec_del = cas_del
            .store_bytes(
                b"deleted-ws-blob",
                flowy_agent_store::QuotaReservationKind::Regular,
            )
            .expect("store del");
        cas_del.release_ref(&rec_del.digest).expect("release del");
        let del_scope_id =
            flowy_agent_store::TaskScopeId::new("scope-deleted-ws")
                .expect("del sid");
        store
            .with_short_write_tx(|tx| {
                tx.register_task_scope(&flowy_agent_store::TaskScopeRecord {
                    scope_id: del_scope_id,
                    task_id: flowy_agent_store::TaskId::new("task-deleted-ws")
                        .expect("del tid"),
                    resource_kind: flowy_agent_store::TaskResourceKind::Fs,
                    root_locator: ws_deleted.display().to_string(),
                    members_json: "[]".to_owned(),
                    created_at_ms: 300,
                })?;
                Ok(())
            })
            .expect("register deleted scope");

        // 4. Two valid sessionless vouchered roots seeded in reverse order (`ws_order_b` then `ws_order_a`).
        for (ws_dir, tid_x, doc_x) in [
            (&ws_order_b, &tid_order_b, &order_b_doc),
            (&ws_order_a, &tid_order_a, &order_a_doc),
        ] {
            let cas_x = flowy_agent_store::CasStore::for_workspace(
                ws_dir,
                Arc::clone(&store),
            )
            .expect("cas_x");
            let exec_x = flowy_agent_store::RollbackExecutor::new(cas_x);
            let _uncommitted = exec_x
                .begin_prepared_mutation(tid_x, doc_x, None)
                .expect("prep order");
        }

        (conflict_plan.plan_id, inner_plan.plan_id)
    };

    std::fs::remove_dir_all(&ws_deleted)
        .expect("delete ws_deleted before boot");
    assert!(!flowy_core::fs::exists(&ws_deleted).expect("check deleted"));

    let reopened = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let rt_store = reopened
        .work_pool()
        .existing_runtime_store()
        .expect("probe runtime store")
        .expect("runtime store");

    let cas_target = flowy_agent_store::CasStore::open_existing(
        ws_target.join(".flowy").join("cas"),
        Arc::clone(&rt_store),
    )
    .expect("reopen cas_target");
    let exec_target = flowy_agent_store::RollbackExecutor::new(cas_target);
    assert_eq!(
        exec_target
            .get_plan(&conflict_plan_id)
            .expect("q conflict")
            .expect("conflict plan exists")
            .state,
        flowy_agent_store::RollbackPlanState::Planned,
        "conflicting task_scope vs voucher/target plan must stay Planned fail-closed"
    );
    assert_eq!(
        std::fs::read(&conflict_doc).expect("read conflict doc"),
        b"conflict-v1"
    );

    assert_eq!(
        exec_target
            .get_plan(&inner_plan_id)
            .expect("q inner")
            .expect("inner plan exists")
            .state,
        flowy_agent_store::RollbackPlanState::Planned,
        "incomplete inner .flowy must stop fail-closed without falling through to outer parent"
    );
    assert_eq!(std::fs::read(&inner_doc).expect("read inner"), b"inner-v1");

    assert!(
        !flowy_core::fs::exists(&ws_deleted).expect("check not resurrected"),
        "boot recovery must NEVER resurrect a deleted workspace directory via create_dir_all"
    );

    for tid_x in [&tid_order_a, &tid_order_b] {
        let wal = rt_store.list_mutation_wal(tid_x).expect("list wal order");
        assert_eq!(wal.len(), 1);
        assert_eq!(
            wal[0].intent_state,
            flowy_agent_store::WalIntentState::Failed
        );
    }

    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_writer_lock_preserves_live_peer_recovers_after_wouldblock_and_isolates_unvouchered_plan()
 {
    // 1. F4a: Live peer holding WriterSharedGuard -> boot MUST preserve BOTH work_queue Running
    //    AND AcceptanceQueue lease.
    {
        let root = scratch_dir("f4a-live-peer-lock");
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).expect("ws");
        let doc = ws.join("live.txt");
        std::fs::write(&doc, b"live-v0").expect("seed");

        let now = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(1_000, |d| d.as_millis()),
        )
        .unwrap_or(u64::MAX);
        let aq = flowy_agent_core::AcceptanceQueue::new(root.clone());
        let accepted = aq
            .accept_strict_with_origin(
                "sess-live",
                "live write",
                Some("req-f4a-live-peer-lock"),
                flowy_agent_core::DispatchOrigin {
                    router_session_id: Some("sess-live".into()),
                    ..Default::default()
                },
                now,
            )
            .expect("accept");
        let taken = aq
            .take(&accepted.id, "att-live", now, 600_000)
            .expect("take")
            .expect("receipt");
        assert!(taken.lease.is_some());

        let tid = flowy_agent_store::TaskId::new(&accepted.id).expect("tid");
        let seed_store = Arc::new(
            flowy_agent_store::RuntimeStore::open(
                root.join("runtime.sqlite"),
                flowy_agent_store::BootId::generate(),
                HostImmutableConfig::default(),
            )
            .expect("open"),
        );
        seed_store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: tid.clone(),
                    session_id: flowy_agent_store::SessionId::new("sess-live")
                        .expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 100,
                    updated_at_ms: 100,
                })?;
                assert!(
                    tx.claim_next_queued_work(
                        flowy_agent_store::WorkSlotId::new(0).expect("slot 0"),
                        101,
                    )?
                    .is_some()
                );
                Ok(())
            })
            .expect("seed work");
        let cas = flowy_agent_store::CasStore::for_workspace(
            &ws,
            Arc::clone(&seed_store),
        )
        .expect("cas");
        let exec = flowy_agent_store::RollbackExecutor::new(cas);
        let live_guard = exec
            .begin_prepared_mutation(&tid, &doc, None)
            .expect("live guard");

        let peer = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let work_after = seed_store
            .get_work_item(&tid)
            .expect("get work")
            .expect("exists");
        let receipt_after =
            aq.get(&accepted.id).expect("get receipt").expect("exists");
        assert_eq!(work_after.status, WorkQueueStatus::Running);
        assert!(receipt_after.lease.is_some());

        drop(peer);
        drop(live_guard);
        drop(exec);
        drop(seed_store);
        let _ = std::fs::remove_dir_all(&root);
    }

    // 2. F4b: Transient WouldBlock during boot retries once lock clears and frees orphaned slot 0.
    {
        let root = scratch_dir("f4b-transient-wouldblock");
        let seed_store = Arc::new(
            flowy_agent_store::RuntimeStore::open(
                root.join("runtime.sqlite"),
                flowy_agent_store::BootId::generate(),
                HostImmutableConfig::default(),
            )
            .expect("open"),
        );
        let orphan_tid =
            flowy_agent_store::TaskId::new("orphan-slot0-f4b").expect("tid");
        seed_store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: orphan_tid.clone(),
                    session_id: flowy_agent_store::SessionId::new(
                        "sess-orphan",
                    )
                    .expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 100,
                    updated_at_ms: 100,
                })?;
                assert!(
                    tx.claim_next_queued_work(
                        flowy_agent_store::WorkSlotId::new(0).expect("slot 0"),
                        101,
                    )?
                    .is_some()
                );
                Ok(())
            })
            .expect("seed orphan");

        let transient = seed_store.lock_writer_shared().expect("shared");
        let handle = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        drop(transient);

        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if seed_store
                .get_work_item(&orphan_tid)
                .expect("get orphan")
                .is_some_and(|w| w.status != WorkQueueStatus::Running)
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let orphan_after = seed_store
            .get_work_item(&orphan_tid)
            .expect("get orphan")
            .expect("exists");
        assert_ne!(
            orphan_after.status,
            WorkQueueStatus::Running,
            "deferred boot recovery retry must reconcile orphaned slot 0"
        );
        let claimed = seed_store
            .with_short_write_tx(|tx| {
                tx.enqueue_work(&flowy_agent_store::WorkQueueItem {
                    task_id: flowy_agent_store::TaskId::new("fresh-slot0-f4b")
                        .expect("fresh"),
                    session_id: flowy_agent_store::SessionId::new("sess-fresh")
                        .expect("sid"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 200,
                    updated_at_ms: 200,
                })?;
                tx.claim_next_queued_work(
                    flowy_agent_store::WorkSlotId::new(0).expect("slot 0"),
                    201,
                )
            })
            .expect("claim slot 0");
        assert!(claimed.is_some(), "slot 0 must be claimable after recovery");

        drop(handle);
        drop(seed_store);
        let _ = std::fs::remove_dir_all(&root);
    }

    // 3. F7: Damaged unvouchered in_progress plan (before_sha256 == None, empty voucher_roots)
    //    is isolated to Failed and its rolled-back VerifyReportRecord is marked stale on boot.
    {
        let root = scratch_dir("f7-damaged-unvouchered-plan");
        let ws = root.join("ws_boot");
        let sub = ws.join("sub");
        std::fs::create_dir_all(&sub).expect("sub");
        let new_file = sub.join("new.txt");
        let beta = ws.join("beta.pptx");
        std::fs::write(&beta, b"PK\x03\x04beta-v0").expect("seed beta");
        let tid =
            flowy_agent_store::TaskId::new("task-f7-unvouchered").expect("tid");
        let run_beta =
            flowy_agent_store::RunId::new("run-f7-beta").expect("run");

        let plan_id = {
            let initial = crate::AgentHandle::with_config(
                root.clone(),
                crate::LlmConfig::default(),
            );
            let sid = initial
                .create_router_project_session(crate::AgentWorkspace {
                    project_id: "proj-f7".to_owned(),
                    root: ws.clone(),
                })
                .expect("create session");
            initial.select_session(&sid).expect("select");
            let rt = Arc::new(
                flowy_agent_store::RuntimeStore::open(
                    root.join("runtime.sqlite"),
                    flowy_agent_store::BootId::generate(),
                    HostImmutableConfig::default(),
                )
                .expect("open"),
            );
            rt.with_short_write_tx(|tx| {
                tx.register_task_scope(&flowy_agent_store::TaskScopeRecord {
                    scope_id: flowy_agent_store::TaskScopeId::new("scope-f7")
                        .expect("sid"),
                    task_id: tid.clone(),
                    resource_kind: flowy_agent_store::TaskResourceKind::Fs,
                    root_locator: ws.to_string_lossy().into_owned(),
                    members_json: "[]".to_owned(),
                    created_at_ms: 100,
                })
            })
            .expect("scope");
            let cas = flowy_agent_store::CasStore::for_workspace(
                &ws,
                Arc::clone(&rt),
            )
            .expect("cas");
            let exec = flowy_agent_store::RollbackExecutor::new(cas);
            let g1 = exec
                .begin_prepared_mutation(&tid, &new_file, None)
                .expect("prep1");
            std::fs::write(&new_file, b"brand-new-v1").expect("w1");
            g1.commit(flowy_agent_store::ContentDigest::from_bytes(
                b"brand-new-v1",
            ))
            .expect("c1");
            let g2 = exec
                .begin_prepared_mutation(&tid, &beta, None)
                .expect("prep2");
            std::fs::write(&beta, b"PK\x03\x04beta-v1").expect("w2");
            let beta_v1 = flowy_agent_store::ContentDigest::from_bytes(
                b"PK\x03\x04beta-v1",
            );
            g2.commit(beta_v1).expect("c2");
            rt.with_short_write_tx(|tx| {
                tx.save_verify_report_for_path(
                    &flowy_agent_store::VerifyReportRecord {
                        run_id: run_beta.clone(),
                        task_id: tid.clone(),
                        wal_seq: flowy_agent_store::WalSeq::new(2),
                        artifact_sha256: beta_v1,
                        outcomes: vec![flowy_agent_store::NamedCheckOutcome {
                            check_name: "ooxml_zip".to_owned(),
                            outcome: flowy_agent_store::CheckOutcome::Pass,
                        }],
                        stale_reason: None,
                    },
                    Some(&beta.to_string_lossy()),
                    1_000,
                )
            })
            .expect("save report");
            let plan = exec
                .plan_rollback(&tid, flowy_agent_store::WalSeq::ZERO)
                .expect("plan");
            exec.execute_next_step(&plan.plan_id).expect("step 2");
            std::fs::create_dir_all(sub.join(".flowy")).expect("inner .flowy");
            plan.plan_id
        };

        let reopened = crate::AgentHandle::with_config(
            root.clone(),
            crate::LlmConfig::default(),
        );
        let rt2 = reopened
            .work_pool()
            .existing_runtime_store()
            .expect("probe rt2")
            .expect("rt2");
        let cas2 = flowy_agent_store::CasStore::open_existing(
            ws.join(".flowy").join("cas"),
            Arc::clone(&rt2),
        )
        .expect("cas2");
        let exec2 = flowy_agent_store::RollbackExecutor::new(cas2);
        assert_eq!(
            exec2
                .get_plan(&plan_id)
                .expect("get plan")
                .expect("plan exists")
                .state,
            flowy_agent_store::RollbackPlanState::Failed
        );
        assert!(
            rt2.get_verify_report(&run_beta)
                .expect("get report")
                .expect("report exists")
                .stale_reason
                .is_some(),
            "rolled-back VerifyReportRecord must be marked stale on boot"
        );
        drop(exec2);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn boot_reconciles_non_legacy_claimed_and_running_orphans_preserving_effects_assignment_terminal_and_freeing_slots()
 {
    use flowy_agent_core::{AcceptanceQueue, DispatchOrigin, ReceiptState};
    use flowy_agent_store::{
        AssignmentDraft, AssignmentPhase, ContentDigest, ExternalOpIntentDraft,
        ExternalOpState, IntakeClaimOutcome, IntakeClaimRequest, IntakeDraft,
        IntakeKind, IntakeSettleRequest, IntakeStatus, OperationKey, ReceiptId,
        RouterTaskDraft, RouterTaskScope, RuntimeStore, SessionId, TaskId,
        WorkQueueItem, WorkSlotId,
    };

    let root = scratch_dir("boot-non-legacy-orphans");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    let now_u64 = crate::handle::now_ms();
    let now = i64::try_from(now_u64).unwrap_or(i64::MAX - 120_000);
    let scope = RouterTaskScope {
        root_session_id: "root-crash".to_owned(),
        scope_key: "home".to_owned(),
    };

    let (r1_id, att1, r2_id, op2_key, r3_id, assign_id, assign_before, done_id) = {
        let q = AcceptanceQueue::new(&root);
        let r1 = q
            .accept_strict_with_origin(
                "worker-1",
                "crashed ordinary non-legacy work",
                Some("req-nl-boot-1"),
                DispatchOrigin {
                    router_session_id: Some("root-crash".into()),
                    ..Default::default()
                },
                now_u64,
            )
            .expect("accept r1");
        let r2 = q
            .accept_strict_with_origin(
                "worker-2",
                "crashed work with unresolved external op",
                Some("req-nl-boot-2"),
                DispatchOrigin {
                    router_session_id: Some("root-crash".into()),
                    ..Default::default()
                },
                now_u64,
            )
            .expect("accept r2");

        let store = RuntimeStore::shared_receipt_store(&root, true)
            .expect("open shared store")
            .expect("store exists");
        let (lease, _) = store
            .acquire_execution_authority()
            .expect("acquire predecessor lease");

        // Orphan 1: non-legacy `Running` ordinary Work on Slot 0 with unexpired lease.
        let r1_rid = ReceiptId::new(&r1.id).expect("r1 rid");
        store
            .accept_intake(
                &lease,
                &IntakeDraft {
                    receipt_id: r1_rid.clone(),
                    kind: IntakeKind::Work,
                    root_session_id: "root-crash".to_owned(),
                    scope_key: "home".to_owned(),
                    request_key: r1.id.clone(),
                    payload_body: "{}".to_owned(),
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    session_id: Some(SessionId::new("worker-1").expect("w1")),
                    initial_status: IntakeStatus::Queued,
                    available_at_ms: now,
                    now_ms: now,
                },
            )
            .expect("accept r1 intake");
        let IntakeClaimOutcome::Claimed(c1) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: r1_rid.clone(),
                    submission_id: Some("sub-boot-1".to_owned()),
                    slot: Some(WorkSlotId::new(0).expect("slot 0")),
                    session_id: Some(SessionId::new("worker-1").expect("w1")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim r1")
        else {
            panic!("expected r1 claim");
        };
        let att1 = c1.attempt_id.clone().expect("att1");
        store
            .bind_intake_execution(
                &lease,
                &r1_rid,
                &att1,
                &SessionId::new("worker-1").expect("w1"),
                "sub-boot-1",
                now,
            )
            .expect("bind r1");
        assert!(
            q.take(&r1.id, att1.as_str(), now_u64, 60_000)
                .expect("take r1")
                .is_some()
        );

        // Orphan 2: non-legacy `Claimed` Work on Slot 1 with unresolved `external_op_intents`.
        let r2_rid = ReceiptId::new(&r2.id).expect("r2 rid");
        store
            .accept_intake(
                &lease,
                &IntakeDraft {
                    receipt_id: r2_rid.clone(),
                    kind: IntakeKind::Work,
                    root_session_id: "root-crash".to_owned(),
                    scope_key: "home".to_owned(),
                    request_key: r2.id.clone(),
                    payload_body: "{}".to_owned(),
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    session_id: Some(SessionId::new("worker-2").expect("w2")),
                    initial_status: IntakeStatus::Queued,
                    available_at_ms: now,
                    now_ms: now,
                },
            )
            .expect("accept r2 intake");
        let IntakeClaimOutcome::Claimed(c2) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: r2_rid.clone(),
                    submission_id: Some("sub-boot-2".to_owned()),
                    slot: Some(WorkSlotId::new(1).expect("slot 1")),
                    session_id: Some(SessionId::new("worker-2").expect("w2")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim r2")
        else {
            panic!("expected r2 claim");
        };
        let att2 = c2.attempt_id.clone().expect("att2");
        let op2_key = OperationKey::new("op-boot-orphan-2").expect("op2");
        store
            .record_external_op_intent(
                &lease,
                &ExternalOpIntentDraft {
                    op_key: op2_key.clone(),
                    receipt_id: r2_rid.clone(),
                    assignment_id: None,
                    attempt_id: att2.clone(),
                    action_kind: "send_webhook".to_owned(),
                    target_summary: "https://example.invalid/hook".to_owned(),
                    args_digest: ContentDigest::from_bytes(b"hook-payload"),
                    now_ms: now,
                },
            )
            .expect("record op2");
        assert!(
            q.take(&r2.id, att2.as_str(), now_u64, 60_000)
                .expect("take r2")
                .is_some()
        );

        // Orphan 3: non-legacy Assignment `Claimed` on Slot 2 with unexpired lease.
        let jobs = store
            .save_router_tasks(
                &scope,
                "origin-crash",
                None,
                &[RouterTaskDraft {
                    item_key: "assign-job".to_owned(),
                    title: "Assign Job".to_owned(),
                    acceptance: "Verify".to_owned(),
                    depends_on: Vec::new(),
                }],
            )
            .expect("save task");
        let prepared = store
            .prepare_assignments(
                &scope,
                &jobs[0].task_id,
                jobs[0].goal_rev,
                &[AssignmentDraft {
                    slot_key: "worker-slot".to_owned(),
                    required: true,
                    operation_key: "op-assign-boot-3".to_owned(),
                    grant_id: "origin-crash".to_owned(),
                    origin_id: "origin-crash".to_owned(),
                    fingerprint: ContentDigest::from_bytes(b"assign-boot"),
                }],
            )
            .expect("prepare");
        let reserved = store
            .reserve_assignment(&scope, &prepared[0], "worker-3", 1)
            .expect("reserve");
        let r3_rid =
            ReceiptId::new("assignment-accepted-boot-3").expect("r3 rid");
        let bound = store
            .bind_assignment(
                &scope,
                &reserved,
                &WorkQueueItem {
                    task_id: TaskId::new(r3_rid.as_str()).expect("r3 tid"),
                    session_id: SessionId::new("worker-3").expect("w3"),
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: now,
                    updated_at_ms: now,
                },
                None,
                "[]",
            )
            .expect("bind assignment");
        let published = store
            .publish_assignment(&scope, &bound)
            .expect("publish assignment");
        let IntakeClaimOutcome::Claimed(_) = store
            .claim_work_assignment(
                &lease,
                &scope,
                &published,
                &IntakeClaimRequest {
                    receipt_id: r3_rid.clone(),
                    submission_id: Some("sub-assign-boot-3".to_owned()),
                    slot: Some(WorkSlotId::new(2).expect("slot 2")),
                    session_id: Some(SessionId::new("worker-3").expect("w3")),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim assignment")
        else {
            panic!("expected assignment claim");
        };
        let assign_before = store
            .assignment(&scope, &published.assignment_id)
            .expect("assignment before crash");
        assert_eq!(assign_before.phase, AssignmentPhase::Bound);
        assert!(assign_before.attempt_id.is_some());
        assert_eq!(assign_before.outcome, None);

        // Terminal Completed row on Slot 3 (settled before crash; must remain Completed).
        let done_rid = ReceiptId::new("nl-boot-terminal-done").expect("done");
        store
            .accept_intake(
                &lease,
                &IntakeDraft {
                    receipt_id: done_rid.clone(),
                    kind: IntakeKind::Work,
                    root_session_id: "root-crash".to_owned(),
                    scope_key: "home".to_owned(),
                    request_key: "nl-boot-terminal-done".to_owned(),
                    payload_body: "{}".to_owned(),
                    board_task_id: None,
                    assignment_id: None,
                    operation_key: None,
                    goal_rev: 1,
                    priority: 0,
                    session_id: Some(
                        SessionId::new("worker-done").expect("wd"),
                    ),
                    initial_status: IntakeStatus::Queued,
                    available_at_ms: now,
                    now_ms: now,
                },
            )
            .expect("accept done");
        let IntakeClaimOutcome::Claimed(cd) = store
            .claim_intake(
                &lease,
                &IntakeClaimRequest {
                    receipt_id: done_rid.clone(),
                    submission_id: Some("sub-done".to_owned()),
                    slot: Some(WorkSlotId::new(3).expect("slot 3")),
                    session_id: Some(
                        SessionId::new("worker-done").expect("wd"),
                    ),
                    lease_until_ms: now + 60_000,
                    now_ms: now,
                },
            )
            .expect("claim done")
        else {
            panic!("expected done claim");
        };
        let att_done = cd.attempt_id.clone().expect("att_done");
        store
            .settle_intake(
                &lease,
                &IntakeSettleRequest {
                    receipt_id: done_rid.clone(),
                    attempt_id: att_done,
                    goal_rev: cd.goal_rev,
                    auth_epoch: cd.auth_epoch,
                    stop_epoch: cd.stop_epoch,
                    terminal_status: IntakeStatus::Completed,
                    delivery_path: None,
                    delivery_sha256: None,
                    error_summary: None,
                    followup_key: None,
                    now_ms: now,
                },
            )
            .expect("settle done");

        // Drop lease WITHOUT mark_clean_exit to simulate an abrupt process crash!
        (
            r1_rid,
            att1,
            r2_rid,
            op2_key,
            r3_rid,
            published.assignment_id,
            assign_before,
            done_rid,
        )
    };

    // Successor host boots: must reconcile all 3 non-legacy orphans without auto-resending,
    // preserve unknown effects, assignment state, and terminal Completed row, and free slots 0..3.
    let handle = crate::AgentHandle::with_config(
        root.clone(),
        crate::LlmConfig::default(),
    );
    let pool = handle.work_pool();
    assert!(pool.observed_unclean_prev_host());
    let rt = pool.ensure_store().expect("successor store");

    let row1 = rt.get_intake(&r1_id).expect("r1").expect("r1 exists");
    assert_eq!(row1.status, IntakeStatus::Failed);
    assert_eq!(row1.assigned_slot, None);
    assert_eq!(row1.lease_until_ms, None);
    assert_eq!(row1.attempt_id, Some(att1));
    assert_eq!(
        handle.receipt_state(r1_id.as_str()),
        Some(ReceiptState::Dead),
        "crashed non-legacy Work must not be auto-requeued into Retrying"
    );

    let row2 = rt.get_intake(&r2_id).expect("r2").expect("r2 exists");
    assert_eq!(row2.status, IntakeStatus::NeedsVerification);
    assert_eq!(row2.assigned_slot, None);
    assert_eq!(row2.lease_until_ms, None);
    let op2_after = rt.get_external_op(&op2_key).expect("op2").expect("op2");
    assert_eq!(op2_after.state, ExternalOpState::Unknown);
    assert!(op2_after.reconciliation_evidence.is_some());
    let receipt2 = handle.receipt_by_id(r2_id.as_str()).expect("receipt2");
    assert!(receipt2.dead && receipt2.needs_verification);
    assert!(receipt2.lease.is_none());

    let row3 = rt.get_intake(&r3_id).expect("r3").expect("r3 exists");
    assert_eq!(row3.status, IntakeStatus::Failed);
    assert_eq!(row3.assigned_slot, None);
    assert_eq!(row3.lease_until_ms, None);
    let assign_after = rt.assignment(&scope, &assign_id).expect("assign after");
    assert_eq!(
        assign_after, assign_before,
        "boot orphan reconciliation must not mutate or clear task_assignments"
    );
    assert!(
        !rt.assignment_eligible(&scope, &assign_after)
            .expect("eligible")
    );

    assert_eq!(
        rt.get_intake(&done_id).expect("done").unwrap().status,
        IntakeStatus::Completed,
        "terminal Completed row must never be overwritten at boot"
    );

    // Slots 0, 1, 2 must all be immediately claimable by fresh non-legacy Work!
    let mut fresh_leases = Vec::new();
    for idx in 0..3 {
        let tid = format!("fresh-after-boot-{idx}");
        let sid = format!("sess-fresh-{idx}");
        pool.enqueue_task(&tid, &sid, Some(&ws), "{}".to_owned())
            .expect("enqueue fresh");
        let mut slot_lease = pool
            .claim_slot_for_task(
                &tid,
                &sid,
                Some(&ws),
                true,
                WORK_POOL_MAX_SLOTS,
            )
            .expect("claim slot")
            .expect("slot must be free");
        assert_eq!(usize::from(slot_lease.slot().as_u8()), idx);
        start_test_slot(&mut slot_lease, &sid);
        fresh_leases.push(slot_lease);
    }
    for mut slot_lease in fresh_leases {
        assert!(slot_lease.settle(WorkQueueStatus::Completed));
    }

    drop(rt);
    handle.prepare_shutdown();
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reconcile_orphaned_running_preserves_live_slot_and_frozen_root_propagates_errors_and_reports_true_count()
 {
    use flowy_agent_store::{
        IntakeClaimOutcome, IntakeClaimRequest, IntakeDraft, IntakeKind,
        IntakeStatus, ReceiptId, SessionId, WorkSlotId,
    };
    use std::collections::BTreeSet;

    let root = scratch_dir("orphan-live-frozen-err-count");
    let pool = Arc::new(WorkPoolCoordinator::new(root.clone()));
    pool.acquire_execution_authority()
        .expect("acquire execution authority");

    let now =
        i64::try_from(crate::handle::now_ms()).unwrap_or(i64::MAX - 120_000);

    // 1. Active live slot on Slot 0 (`t-live`) MUST NOT be disturbed or counted.
    pool.enqueue_task("t-live", "w-live", None, "{}".to_owned())
        .expect("enqueue live");
    let mut live_lease = pool
        .claim_slot_for_task(
            "t-live",
            "w-live",
            None,
            false,
            WORK_POOL_MAX_SLOTS,
        )
        .expect("claim live slot")
        .expect("slot 0");
    start_test_slot(&mut live_lease, "w-live");
    live_lease.mark_started();
    let live_guard = live_lease.attempt_guard().expect("live guard");
    assert!(live_guard());

    // 2. Seed two non-legacy orphans NOT backed by `self.slots`:
    //    - `t-orphan` on Slot 1 (Running)
    //    - `t-frozen` on Slot 2 (Claimed, under frozen root `frozen-root`)
    //    plus an already-terminal `Completed` row `t-done`.
    pool.enqueue_task("t-orphan", "w-orphan", None, "{}".to_owned())
        .expect("enqueue orphan");
    pool.enqueue_task("t-done", "w-done", None, "{}".to_owned())
        .expect("enqueue done");
    pool.settle_task_status("t-done", WorkQueueStatus::Completed);

    pool.with_execution_lease(|store, lease| {
        let orphan_rid = ReceiptId::new("t-orphan")?;
        let IntakeClaimOutcome::Claimed(co) = store.claim_intake(
            lease,
            &IntakeClaimRequest {
                receipt_id: orphan_rid.clone(),
                submission_id: Some("sub-orphan".to_owned()),
                slot: Some(WorkSlotId::new(1)?),
                session_id: Some(SessionId::new("w-orphan")?),
                lease_until_ms: now + 60_000,
                now_ms: now,
            },
        )?
        else {
            panic!("expected orphan claim");
        };
        store.bind_intake_execution(
            lease,
            &orphan_rid,
            co.attempt_id.as_ref().expect("att"),
            &SessionId::new("w-orphan")?,
            "sub-orphan",
            now,
        )?;

        let frozen_rid = ReceiptId::new("t-frozen")?;
        store.accept_intake(
            lease,
            &IntakeDraft {
                receipt_id: frozen_rid.clone(),
                kind: IntakeKind::Work,
                root_session_id: "frozen-root".to_owned(),
                scope_key: "home".to_owned(),
                request_key: "t-frozen".to_owned(),
                payload_body: "{}".to_owned(),
                board_task_id: None,
                assignment_id: None,
                operation_key: None,
                goal_rev: 1,
                priority: 0,
                session_id: Some(SessionId::new("w-frozen")?),
                initial_status: IntakeStatus::Queued,
                available_at_ms: now,
                now_ms: now,
            },
        )?;
        let IntakeClaimOutcome::Claimed(_) = store.claim_intake(
            lease,
            &IntakeClaimRequest {
                receipt_id: frozen_rid,
                submission_id: Some("sub-frozen".to_owned()),
                slot: Some(WorkSlotId::new(2)?),
                session_id: Some(SessionId::new("w-frozen")?),
                lease_until_ms: now + 60_000,
                now_ms: now,
            },
        )?
        else {
            panic!("expected frozen claim");
        };
        Ok(())
    })
    .expect("seed orphans");

    let (frozen_gen, _) = pool.freeze_root("frozen-root");
    let queued_set: BTreeSet<String> = ["t-orphan", "t-frozen", "t-live"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let count = pool
        .reconcile_orphaned_running_rows(&queued_set)
        .expect("reconcile orphans");
    assert_eq!(
        count, 2,
        "count must reflect ONLY truly reconciled orphans (t-orphan + t-frozen), excluding live & terminal rows"
    );
    // Second run must report 0 (idempotent, never over-counts).
    assert_eq!(
        pool.reconcile_orphaned_running_rows(&queued_set)
            .expect("second reconcile"),
        0
    );

    assert!(
        live_guard(),
        "concurrent live in-process slot must remain valid after orphan reconcile"
    );
    assert_eq!(
        pool.task_status_for_test("t-live"),
        Some(WorkQueueStatus::Running)
    );
    assert_eq!(
        pool.task_status_for_test("t-done"),
        Some(WorkQueueStatus::Completed)
    );
    assert!(pool.root_frozen("frozen-root"));
    let store = pool.ensure_store().expect("store");
    let row_orphan = store
        .get_intake(&ReceiptId::new("t-orphan").expect("rid"))
        .expect("get")
        .unwrap();
    assert_eq!(row_orphan.status, IntakeStatus::Failed);
    assert_eq!(row_orphan.assigned_slot, None);
    let row_frozen = store
        .get_intake(&ReceiptId::new("t-frozen").expect("rid"))
        .expect("get")
        .unwrap();
    assert_eq!(row_frozen.status, IntakeStatus::Failed);
    assert_eq!(row_frozen.assigned_slot, None);

    // 3. Error propagation: SQLite write failure MUST return Err (never swallowed or counted as Ok).
    pool.enqueue_task("t-err", "w-err", None, "{}".to_owned())
        .expect("enqueue t-err");
    pool.with_execution_lease(|st, lease| {
        let IntakeClaimOutcome::Claimed(_) = st.claim_intake(
            lease,
            &IntakeClaimRequest {
                receipt_id: ReceiptId::new("t-err")?,
                submission_id: Some("sub-err".to_owned()),
                slot: Some(WorkSlotId::new(1)?),
                session_id: Some(SessionId::new("w-err")?),
                lease_until_ms: now + 60_000,
                now_ms: now,
            },
        )?
        else {
            panic!("expected t-err claim");
        };
        Ok(())
    })
    .expect("seed t-err orphan");

    let db_path = flowy_core::persistence::windows_extended_path(
        &root.join("runtime.sqlite"),
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture opens sqlite via windows_extended_path"
    )]
    let raw = rusqlite::Connection::open(&db_path).expect("open raw sqlite");
    raw.execute_batch(
        "CREATE TRIGGER forbid_t_err_reconcile
         BEFORE UPDATE ON unified_intake
         WHEN OLD.receipt_id = 't-err'
         BEGIN
             SELECT RAISE(ABORT, 'injected sqlite write failure');
         END;",
    )
    .expect("install fail trigger");
    drop(raw);

    let err = pool
        .reconcile_orphaned_running_rows(&BTreeSet::new())
        .expect_err(
            "SQLite failure during orphan reconcile must propagate Err",
        );
    assert!(
        matches!(err, StoreError::Sqlite(_)),
        "expected propagated StoreError::Sqlite, got {err:?}"
    );
    assert_eq!(
        store
            .get_intake(&ReceiptId::new("t-err").expect("rid"))
            .expect("get t-err")
            .unwrap()
            .status,
        IntakeStatus::Claimed
    );

    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture opens sqlite via windows_extended_path"
    )]
    let raw = rusqlite::Connection::open(&db_path).expect("reopen raw sqlite");
    raw.execute_batch("DROP TRIGGER forbid_t_err_reconcile;")
        .expect("drop trigger");
    drop(raw);

    // 4. Revoked execution authority must fail closed with ExecutionAuthorityRequired.
    assert!(live_lease.settle(WorkQueueStatus::Completed));
    pool.thaw_root("frozen-root", frozen_gen);
    pool.revoke_execution_authority_without_unlocking();
    let auth_err = pool
        .reconcile_orphaned_running_rows(&BTreeSet::new())
        .expect_err("revoked host authority must fail closed");
    assert!(matches!(
        auth_err,
        StoreError::ExecutionAuthorityRequired { .. }
    ));
    assert_eq!(
        store
            .get_intake(&ReceiptId::new("t-err").expect("rid"))
            .expect("get t-err after revoke")
            .unwrap()
            .status,
        IntakeStatus::Claimed
    );

    drop(store);
    pool.release_execution_authority_on_drop();
    drop(pool);
    let _ = std::fs::remove_dir_all(&root);
}

/// Offline local measurement for real Main durable acceptance
/// (`accept_deferred_router`) and four-slot-saturated
/// `stop_all_in_conversation` in-memory freeze vs full stop return.
///
/// Reuses the real `AgentHandle`, `WorkPoolCoordinator`, SQLite
/// `RuntimeStore` / `AcceptanceQueue`, and `RouterMockServer` loopback
/// fixture (matching `tests/r10_control.rs`) with zero production edits.
/// Default mode runs a single smoke sample; set `R10_CONTROL_PERF=1` to run
/// 3 rounds x (1 warmup + 100 independent samples).
mod r10_control_perf {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use std::time::{Duration, Instant};

    use flowy_agent_core::{AcceptanceQueue, ReceiptState};
    use serde_json::{Value, json};

    use super::super::work_pool::WORK_POOL_MAX_SLOTS;
    use crate::handle::router_tests::common::{
        MockReply, PromptGate, RouterMockServer, effective_wait_timeout,
        is_router_req, temp_dir,
    };
    use crate::{AgentHandle, ChatLine, ChildWorkState};

    const WAIT_LIMIT: Duration = Duration::from_secs(30);
    const FORMAL_ROUNDS: usize = 3;
    const FORMAL_SAMPLES_PER_ROUND: usize = 100;
    const ACCEPT_PROBE_TEXT: &str = "accept-probe";
    const ACCEPT_PROBE_REPLY: &str = "accept-probe-reply";

    struct ReleaseGateOnDrop(Arc<PromptGate>);

    impl Drop for ReleaseGateOnDrop {
        fn drop(&mut self) {
            self.0.release_all();
        }
    }

    struct FlagOnDrop<'a>(&'a AtomicBool);

    impl Drop for FlagOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    fn wait_fast(
        timeout: Duration,
        mut condition: impl FnMut() -> bool,
        description: &str,
    ) {
        let effective = effective_wait_timeout(timeout);
        let deadline = Instant::now() + effective;
        while Instant::now() < deadline {
            if condition() {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("timed out waiting for: {description} (after {effective:?})");
    }

    fn running_child_work_count(host: &AgentHandle, router_id: &str) -> usize {
        host.child_works(router_id)
            .into_iter()
            .filter(|work| work.state == ChildWorkState::Running)
            .count()
    }

    fn measure_single_sample() -> Value {
        // Declaration order ensures reverse Drop order on both normal return
        // and panic unwind: release parked mock worker threads first, then
        // drop `AgentHandle` (closing Tokio + SQLite handles), then join
        // `RouterMockServer`, and finally remove the scratch directory.
        let root = temp_dir("r10-ctrl-perf");
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(|req, work_gate| {
                if !is_router_req(req) {
                    let key = req.last_user.trim().to_owned();
                    work_gate.enter_and_wait(&key);
                    return MockReply::Text(format!("work-done:{key}"));
                }
                if req.last_user.starts_with("occupy-")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        format!("call-{}", req.last_user),
                        "dispatch_work".into(),
                        json!({
                            "brief": req.last_user,
                            "mode": "read_only",
                            "request_id": req.last_user,
                        }),
                    )]);
                }
                if req.last_user == ACCEPT_PROBE_TEXT {
                    return MockReply::Text(ACCEPT_PROBE_REPLY.into());
                }
                MockReply::Text("accepted".into())
            }),
        );
        let host =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        let _release_gate = ReleaseGateOnDrop(Arc::clone(&gate));
        host.set_autonomous_drain(true);
        assert_eq!(host.max_concurrent_works(), WORK_POOL_MAX_SLOTS);

        // Phase 1: Occupy all four real Work slots under one Router session.
        let router = host
            .create_router_session()
            .expect("create real router session");
        for slot_idx in 0..WORK_POOL_MAX_SLOTS {
            host.submit_router_message(
                &router,
                u128::try_from(slot_idx + 1).expect("slot index fits u128"),
                &format!("occupy-{slot_idx}"),
            )
            .expect("submit router dispatch message");
            wait_fast(
                WAIT_LIMIT,
                || !host.session_status(&router).is_busy(),
                "router dispatch turn settled",
            );
        }
        gate.wait_for_arrivals(WORK_POOL_MAX_SLOTS, WAIT_LIMIT);
        let pool = Arc::clone(&host.inner.state.work_pool);
        wait_fast(
            WAIT_LIMIT,
            || {
                running_child_work_count(&host, &router) == WORK_POOL_MAX_SLOTS
                    && host.active_claim_count() == WORK_POOL_MAX_SLOTS
                    && pool.active_slot_count() == WORK_POOL_MAX_SLOTS
            },
            "all four real work slots occupied",
        );
        assert_eq!(gate.arrived_count(), WORK_POOL_MAX_SLOTS);
        assert_eq!(pool.active_slot_count(), WORK_POOL_MAX_SLOTS);
        assert_eq!(host.active_claim_count(), WORK_POOL_MAX_SLOTS);
        assert!(
            !pool.root_frozen(&router),
            "root must not be frozen before stop_all_in_conversation"
        );

        // Phase 2: Measure real Main `accept_deferred_router` to durable
        // acceptance return while all four Work slots remain occupied, then
        // verify durable SQLite persistence outside the timer.
        let accept_start = Instant::now();
        let receipt = host
            .accept_deferred_router(&router, ACCEPT_PROBE_TEXT)
            .expect("accept_deferred_router must succeed with four full slots");
        let accept_return_us = accept_start.elapsed().as_micros();

        let durable_receipt = AcceptanceQueue::new(root.to_path_buf())
            .get(&receipt.id)
            .expect("read durable acceptance receipt from SQLite")
            .expect("durable acceptance receipt must exist after return");
        assert_eq!(durable_receipt.id, receipt.id);
        assert_eq!(durable_receipt.text, ACCEPT_PROBE_TEXT);
        assert!(durable_receipt.strict_target);
        assert_eq!(
            durable_receipt.target_session_id.as_deref(),
            Some(router.as_str())
        );
        assert!(!durable_receipt.cancelled);
        let snapshot = pool
            .ensure_store()
            .expect("open runtime store for receipt verification")
            .receipt_snapshot(&receipt.id)
            .expect("query SQLite receipt_snapshots")
            .expect("durable SQLite receipt snapshot must exist after return");
        assert_eq!(snapshot.id, receipt.id);
        assert!(!snapshot.work);
        let immediate_state = host.receipt_state(&receipt.id);
        assert!(
            matches!(
                immediate_state,
                Some(
                    ReceiptState::Queued
                        | ReceiptState::Running
                        | ReceiptState::Completed
                )
            ),
            "unexpected receipt state right after accept_deferred_router: {immediate_state:?}"
        );

        // Wait for the deferred Main receipt to complete while all four Work
        // slots remain occupied so Phase 3 starts with an idle Router and four
        // full Work slots.
        wait_fast(
            WAIT_LIMIT,
            || {
                host.receipt_state(&receipt.id) == Some(ReceiptState::Completed)
                    && !host.session_status(&router).is_busy()
            },
            "deferred Main receipt completed while four work slots occupied",
        );
        assert!(
            host.session_lines(&router).iter().any(|line| {
                matches!(
                    line,
                    ChatLine::Assistant { text, .. }
                        if text.contains(ACCEPT_PROBE_REPLY)
                )
            }),
            "Main reply for deferred receipt must be projected"
        );
        assert_eq!(
            running_child_work_count(&host, &router),
            WORK_POOL_MAX_SLOTS
        );
        assert_eq!(pool.active_slot_count(), WORK_POOL_MAX_SLOTS);
        assert_eq!(host.active_claim_count(), WORK_POOL_MAX_SLOTS);
        assert_eq!(gate.arrived_count(), WORK_POOL_MAX_SLOTS);

        // Phase 3: Measure `stop_all_in_conversation` across the four occupied
        // real Work slots, distinguishing call start (`t0`), concurrent
        // observation of `work_pool.root_frozen(&router)` (before SQLite
        // persistence finishes), and full `stop_all_in_conversation` return.
        assert!(
            !pool.root_frozen(&router),
            "root must be unfrozen immediately before stop_all_in_conversation"
        );
        let ready = Barrier::new(2);
        let stop_armed = AtomicBool::new(false);
        let stop_finished = AtomicBool::new(false);

        let (stop_start, freeze_observed_at, stop_return_at, stop_result) =
            thread::scope(|scope| {
                let pool_ref = &pool;
                let router_ref = router.as_str();
                let ready_ref = &ready;
                let armed_ref = &stop_armed;
                let finished_ref = &stop_finished;
                let observer = scope.spawn(move || {
                    ready_ref.wait();
                    while !armed_ref.load(Ordering::Acquire)
                        && !finished_ref.load(Ordering::Acquire)
                    {
                        std::hint::spin_loop();
                    }
                    while !finished_ref.load(Ordering::Acquire) {
                        if pool_ref.root_frozen(router_ref) {
                            return Some(Instant::now());
                        }
                        for _ in 0..32 {
                            std::hint::spin_loop();
                        }
                    }
                    pool_ref.root_frozen(router_ref).then(Instant::now)
                });

                let _finish_guard = FlagOnDrop(&stop_finished);
                ready.wait();
                let stop_start = Instant::now();
                stop_armed.store(true, Ordering::Release);
                let stop_result = host.stop_all_in_conversation(&router);
                let stop_return_at = Instant::now();
                stop_finished.store(true, Ordering::Release);
                let freeze_observed_at = observer
                    .join()
                    .expect("freeze observer thread must not panic");
                (stop_start, freeze_observed_at, stop_return_at, stop_result)
            });

        let stopped_targets =
            stop_result.expect("stop_all_in_conversation must succeed");
        assert_eq!(stopped_targets, WORK_POOL_MAX_SLOTS);
        assert!(
            !pool.root_frozen(&router),
            "root must thaw after stop_all_in_conversation succeeds"
        );

        let stop_return_us = stop_return_at
            .saturating_duration_since(stop_start)
            .as_micros();
        let observed_at = freeze_observed_at.expect(
            "observer thread must observe in-memory root_frozen before thaw",
        );
        let stop_freeze_observed_us = observed_at
            .saturating_duration_since(stop_start)
            .as_micros();
        let stop_freeze_before_return = observed_at <= stop_return_at;
        let stop_freeze_upper_bound_us =
            stop_freeze_observed_us.min(stop_return_us);
        let stop_post_freeze_to_return_us = stop_return_at
            .saturating_duration_since(observed_at)
            .as_micros();

        let control_state = pool
            .ensure_store()
            .expect("open runtime store for stop_epoch verification")
            .get_session_control_state(&router, "home")
            .expect("read persisted session_control_state");
        assert!(
            control_state.stop_epoch > 0,
            "stop_all_in_conversation must persist stop_epoch > 0"
        );

        // Release parked mock HTTP handler threads and confirm all four real
        // Work slots and claims finish tearing down cleanly before drop.
        gate.release_all();
        wait_fast(
            WAIT_LIMIT,
            || {
                let works = host.child_works(&router);
                works.len() == WORK_POOL_MAX_SLOTS
                    && works.iter().all(|w| w.state == ChildWorkState::Stopped)
                    && host.active_claim_count() == 0
                    && pool.active_slot_count() == 0
            },
            "all four stopped works and slots settled after stop_all_in_conversation",
        );

        json!({
            "occupied_slots": WORK_POOL_MAX_SLOTS,
            "accept_return_us": accept_return_us,
            "accept_durable_verified": true,
            "stop_call_origin_us": 0,
            "stop_freeze_observed": true,
            "stop_freeze_before_return": stop_freeze_before_return,
            "stop_freeze_observed_us": stop_freeze_observed_us,
            "stop_freeze_upper_bound_us": stop_freeze_upper_bound_us,
            "stop_return_us": stop_return_us,
            "stop_post_freeze_to_return_us": stop_post_freeze_to_return_us,
            "stopped_targets": stopped_targets,
            "stop_epoch_persisted": true,
            "freeze_observation_scope": "frozen_roots_polling_upper_bound",
        })
    }

    #[test]
    fn real_accept_and_four_slot_stop_freeze() {
        let formal = std::env::var("R10_CONTROL_PERF").as_deref() == Ok("1");
        let (rounds, samples) = if formal {
            (FORMAL_ROUNDS, FORMAL_SAMPLES_PER_ROUND)
        } else {
            (
                1,
                std::env::var("R10_CONTROL_PERF_SMOKE").map_or(1, |value| {
                    value.parse::<usize>().expect(
                        "R10_CONTROL_PERF_SMOKE must be a positive integer",
                    )
                }),
            )
        };
        assert!(samples > 0, "sample count must be greater than zero");
        let mode = if formal { "formal" } else { "smoke" };

        for round in 1..=rounds {
            for sample in usize::from(!formal)..=samples {
                let warmup = sample == 0;
                let outcome = std::panic::catch_unwind(measure_single_sample);
                let (mut row, failure) = match outcome {
                    Ok(mut metrics) => {
                        metrics["failed"] = json!(false);
                        (metrics, None)
                    }
                    Err(panic_payload) => {
                        (json!({ "failed": true }), Some(panic_payload))
                    }
                };
                row["mode"] = json!(mode);
                row["round"] = json!(round);
                row["sample"] = json!(sample);
                row["warmup"] = json!(warmup);
                println!("R10_CONTROL_PERF {row}");
                if let Some(panic_payload) = failure {
                    std::panic::resume_unwind(panic_payload);
                }
            }
        }
    }
}
