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
    let live_receipt = q.accept(None, "still queued after crash", 10).unwrap();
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
    assert_eq!(lease.slot().as_u8(), 0);
    assert_eq!(
        pool.task_status_for_test("t-fresh"),
        Some(WorkQueueStatus::Running)
    );
    lease.settle(WorkQueueStatus::Completed);
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn claim_target_work_in_tx_returns_false_when_sqlite_slot_is_busy() {
    use flowy_agent_store::{
        BootId, RuntimeStore, SessionId, TaskId, WorkQueueItem, WorkSlotId,
    };

    let store = RuntimeStore::open_in_memory(
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("open in-memory store");
    store
        .with_short_write_tx(|tx| {
            for id in ["t-occupant", "t-contender"] {
                tx.enqueue_work(&WorkQueueItem {
                    task_id: TaskId::new(id)?,
                    session_id: SessionId::new("sess-slot")?,
                    task_scope_id: None,
                    status: WorkQueueStatus::Queued,
                    priority: 0,
                    assigned_slot: None,
                    payload_json: "{}".to_owned(),
                    created_at_ms: 1,
                    updated_at_ms: 1,
                })?;
            }
            let claimed = tx
                .claim_next_queued_work(WorkSlotId::new(0)?, 2)?
                .expect("claim occupant");
            assert_eq!(claimed.task_id.as_str(), "t-occupant");
            Ok(())
        })
        .unwrap();

    // Contending for already-busy Slot 0 MUST return false (never swallow error as true).
    let contender = TaskId::new("t-contender").unwrap();
    let ok = super::work_queue_sync::claim_target_work_in_tx(
        &store,
        &contender,
        WorkSlotId::new(0).unwrap(),
        3,
    );
    assert!(!ok, "busy slot must fail closed and return false");
    assert_eq!(
        store.get_work_item(&contender).unwrap().unwrap().status,
        WorkQueueStatus::Queued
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
    assert!(expired_log.is_file());
    assert!(fresh_log.is_file());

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
        !expired_log.exists(),
        "expired archived JSONL must be removed"
    );
    assert!(
        !flowy_agent_core::SessionIndex::session_log_path(&root, &expired_id)
            .exists(),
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
                "should not resurrect",
                "req-full-phase2",
            )
            .expect_err("phase 2 queue full must reject");
        assert_eq!(err, "WORK_QUEUE_FULL");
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
                .any(|r| r.text == "should not resurrect"),
            "rejected WORK_QUEUE_FULL revision must never resurrect on reboot: {all_receipts:?}"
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
                "recovered revision b",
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
            .find(|r| r.text == "recovered revision b")
            .expect(
                "crash-interrupted revision must recover into AcceptanceQueue",
            );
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
    pool.settle_task_status("t-cancelled", WorkQueueStatus::Cancelled);

    pool.reconcile_running_task_status(
        "t-stuck-run",
        WorkQueueStatus::Completed,
    );
    pool.reconcile_running_task_status(
        "t-cancelled",
        WorkQueueStatus::Completed,
    );
    pool.reconcile_running_task_status(
        "t-still-queued",
        WorkQueueStatus::Failed,
    );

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
    lease.release_slot_after_sqlite_settled();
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
    assert!(flowy_agent_core::SessionIndex::path(&root).is_file());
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
        !flowy_agent_core::SessionIndex::archived_session_log_path(
            &root, &pruned_id
        )
        .exists()
    );
    assert!(
        !flowy_agent_core::SessionIndex::session_log_path(&root, &pruned_id)
            .exists()
    );
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}
