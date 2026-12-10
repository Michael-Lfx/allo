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
    HostTerminalDecision, MEMORY_PRESSURE_THRESHOLD_PERCENT,
    MemoryPressureProbe, WORK_POOL_MAX_SLOTS, WorkPoolCoordinator,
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

    // Host-only terminal `done` gate: model self-report NEVER marks mutated files done.
    let policy = *HostImmutableConfig::default().verification();
    assert_eq!(
        evaluate_host_terminal_done(&[], false, policy),
        HostTerminalDecision::DoneExemptNoMutations
    );
    assert_eq!(
        evaluate_host_terminal_done(
            &[ws_a.join("deliverable.md")],
            false,
            policy
        ),
        HostTerminalDecision::BlockedNeedsVerification
    );
    assert_eq!(
        evaluate_host_terminal_done(
            &[ws_a.join("deliverable.md")],
            true,
            policy
        ),
        HostTerminalDecision::DoneVerified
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
