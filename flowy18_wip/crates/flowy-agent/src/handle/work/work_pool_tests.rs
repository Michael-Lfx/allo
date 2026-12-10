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
