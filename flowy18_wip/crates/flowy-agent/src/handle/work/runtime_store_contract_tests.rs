//! PR1 host-layer contract tests: error propagation, single execution authority,
//! non-mutating blocked-head skip, stop/late-settle protection, and recovery lock release.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_agent_store::{StoreError, WorkQueueStatus};

use super::work_pool::WorkPoolCoordinator;
use crate::LlmConfig;
use crate::handle::{AgentHandle, AgentUpdate, lock};

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-r10-pr1-agent-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn pr1_counterexample_1_corrupt_store_must_surface_error_on_boot() {
    let dir = ScratchDir::new("ce1-corrupt-boot");
    let db_path = dir.0.join("runtime.sqlite");
    let corrupt_bytes = b"NOT A VALID SQLITE DATABASE HEADER";
    std::fs::write(&db_path, corrupt_bytes)
        .expect("write corrupt runtime.sqlite");

    let handle = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    let load_failed = *lock(&handle.inner.state.load_failed);
    let updates = handle.drain_updates();
    let saw_storage_error = updates
        .iter()
        .any(|u| matches!(u, AgentUpdate::StorageError));

    assert!(
        load_failed && saw_storage_error,
        "corrupt runtime.sqlite must fail closed on boot (load_failed={load_failed}, saw_storage_error={saw_storage_error})"
    );
    assert!(matches!(
        handle.work_pool().existing_runtime_store(),
        Err(StoreError::CorruptDatabase { .. })
    ));
    assert!(
        handle.accept_deferred("must fail on corrupt boot").is_err(),
        "corrupt boot must block side-effect admission"
    );
    assert_eq!(
        std::fs::read(&db_path).expect("read corrupt"),
        corrupt_bytes,
        "corrupt database must never be silently overwritten or recreated"
    );
}

#[test]
fn pr1_counterexample_2_dual_handle_same_root_must_reject_second_host() {
    let dir = ScratchDir::new("ce2-dual-handle");
    let h1 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    let h2 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());

    assert!(h1.work_pool().has_execution_authority());
    assert!(!h2.work_pool().has_execution_authority());

    let mut admitted_side_effects = 0_usize;
    let r1 = h1.accept_deferred("from-host-1");
    if r1.is_ok() {
        admitted_side_effects += 1;
    }
    let r2 = h2.accept_deferred("from-host-2");
    if r2.is_ok() {
        admitted_side_effects += 1;
    }

    assert!(
        r1.is_ok(),
        "primary holder must admit side effects, got {r1:?}"
    );
    assert!(
        r2.is_err(),
        "secondary handle on the same data root must be rejected, got {r2:?}"
    );
    assert!(
        h2.run_accepted_once().is_err(),
        "non-holder must be rejected from running queued acceptances"
    );
    assert_eq!(
        admitted_side_effects, 1,
        "exactly one host may admit side effects for a data root"
    );
}

#[test]
fn pr1_counterexample_3_skip_blocked_head_must_not_mutate_blocked_row() {
    let dir = ScratchDir::new("ce3-blocked-head");
    let pool = Arc::new(WorkPoolCoordinator::new(dir.0.clone()));
    pool.enqueue_task(
        "task-head-blocked",
        "sess-1",
        None,
        r#"{"kind":"head"}"#.to_owned(),
    )
    .expect("enqueue head");
    pool.enqueue_task(
        "task-second-ready",
        "sess-2",
        None,
        r#"{"kind":"second"}"#.to_owned(),
    )
    .expect("enqueue second");

    // Guard the blocked head row with a SQLite trigger: any mutation (such as
    // temporarily parking it in 'failed') aborts the transaction immediately.
    let db_path = flowy_core::persistence::windows_extended_path(
        &dir.0.join("runtime.sqlite"),
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture opens sqlite via windows_extended_path"
    )]
    let raw = rusqlite::Connection::open(db_path).expect("open raw sqlite");
    raw.execute_batch(
        "CREATE TRIGGER forbid_blocked_head_mutation
         BEFORE UPDATE ON work_queue
         WHEN OLD.task_id = 'task-head-blocked'
         BEGIN
             SELECT RAISE(ABORT, 'blocked head row must not be mutated');
         END;",
    )
    .expect("install guard trigger");
    drop(raw);

    let lease = pool
        .claim_slot_for_task("task-second-ready", "sess-2", None, false, 4)
        .expect("claim second task")
        .expect("slot lease");

    assert_eq!(
        pool.task_status_for_test("task-second-ready"),
        Some(WorkQueueStatus::Running),
        "claiming a non-head task must succeed without mutating the blocked head row"
    );
    assert_eq!(
        pool.task_status_for_test("task-head-blocked"),
        Some(WorkQueueStatus::Queued)
    );
    drop(lease);
}

#[test]
fn pr1_counterexample_4_cancelled_task_must_not_be_overwritten_by_late_settle()
{
    let dir = ScratchDir::new("ce4-stop-overwrite");
    let pool = Arc::new(WorkPoolCoordinator::new(dir.0.clone()));
    pool.enqueue_task(
        "task-stop-target",
        "sess-stop",
        None,
        r#"{"kind":"stop"}"#.to_owned(),
    )
    .expect("enqueue target");

    pool.cancel_tasks(["task-stop-target"])
        .expect("cancel task");
    assert_eq!(
        pool.task_status_for_test("task-stop-target"),
        Some(WorkQueueStatus::Cancelled)
    );

    // Late settlement from an invalidated attempt must never overwrite Cancelled.
    pool.settle_task_status("task-stop-target", WorkQueueStatus::Completed);
    assert_eq!(
        pool.task_status_for_test("task-stop-target"),
        Some(WorkQueueStatus::Cancelled),
        "late settle must not overwrite a cancelled task back to Completed"
    );
}

#[test]
fn work_pool_propagates_unexpected_missing_after_init_and_orphan_sidecar() {
    let dir = ScratchDir::new("missing-after-init");
    let pool = Arc::new(WorkPoolCoordinator::new(dir.0.clone()));

    // Clean first-init returns Ok(None) without creating runtime.sqlite.
    assert!(
        pool.existing_runtime_store()
            .expect("clean probe")
            .is_none()
    );
    assert!(
        !flowy_core::fs::exists(dir.0.join("runtime.sqlite")).unwrap_or(false)
    );

    // Initialize store, drop cached handle, delete runtime.sqlite -> UnexpectedMissingDatabase.
    let store = pool.ensure_store().expect("init store");
    drop(store);
    pool.reset_cached_store_for_test();
    for suffix in ["runtime.sqlite", "runtime.sqlite-wal", "runtime.sqlite-shm"]
    {
        let _ = std::fs::remove_file(dir.0.join(suffix));
    }

    assert!(matches!(
        pool.existing_runtime_store(),
        Err(StoreError::UnexpectedMissingDatabase { .. })
    ));
    assert!(matches!(
        pool.ensure_store(),
        Err(StoreError::UnexpectedMissingDatabase { .. })
    ));
    assert!(
        !flowy_core::fs::exists(dir.0.join("runtime.sqlite")).unwrap_or(false),
        "unexpected missing database after init must never be silently recreated"
    );
}

#[test]
fn agent_handle_clean_shutdown_vs_unclean_drop_and_path_alias_exclusion() {
    let dir = ScratchDir::new("handle-lifecycle");
    let sub = dir.0.join("nested");
    std::fs::create_dir_all(&sub).expect("mkdir nested");

    // 1. Primary host boots, opens runtime.sqlite, excludes path alias handle, then shuts down cleanly.
    let h1 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    let rt = h1.work_pool().ensure_store().expect("open runtime store");

    // Path alias handle (`root/nested/..`) must be rejected while h1 is live.
    let alias_root = sub.join("..");
    let h_alias = AgentHandle::with_config(alias_root, LlmConfig::default());
    assert!(!h_alias.work_pool().has_execution_authority());
    assert!(h_alias.accept_deferred("alias must fail").is_err());
    drop(h_alias);

    // Boot recovery lock (`<db>-writer.lock`) was released -> shared writer lock does not self-block!
    let shared_guard = rt
        .lock_writer_shared()
        .expect("normal shared write lock must not self-block after boot");
    drop(shared_guard);
    drop(rt);

    h1.prepare_shutdown();
    drop(h1);

    // 2. Next host boots after clean shutdown -> unclean_prev_host == false.
    let h2 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(h2.work_pool().has_execution_authority());
    assert!(!h2.work_pool().observed_unclean_prev_host());

    // Drop h2 WITHOUT prepare_shutdown() -> unclean drop leaves SQLite state='active'.
    drop(h2);

    // 3. Next host boots after unclean drop -> takes over and observes unclean_prev_host == true!
    let h3 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(h3.work_pool().has_execution_authority());
    assert!(
        h3.work_pool().observed_unclean_prev_host(),
        "abrupt drop without prepare_shutdown must surface unclean_prev_host"
    );
    h3.prepare_shutdown();
    drop(h3);
}

#[test]
fn rejected_secondary_host_blocks_all_mutating_entrypoints_with_zero_writes() {
    let dir = ScratchDir::new("secondary-mut-deny");
    let h1 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    let rt1 = h1.work_pool().ensure_store().expect("h1 store");
    let rev_before = rt1.visible_revision().expect("rev before");
    let pending_before = rt1.pending_work_count().expect("pending before");
    let root_sid = h1
        .active_session_id()
        .unwrap_or_else(|| "root-1".to_owned());

    // Secondary host on the same data root is rejected at boot.
    let h2 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(!h2.work_pool().has_execution_authority());
    assert!(h2.work_pool().ensure_store().is_err());
    assert!(
        h2.work_pool()
            .enqueue_task("tsk-deny", "sess-deny", None, "{}".to_owned())
            .is_err()
    );
    assert!(h2.work_pool().cancel_tasks(["tsk-deny"]).is_err());
    assert!(h2.delete_session(&root_sid).is_err());
    assert!(h2.retry_delivery(Some(&root_sid)).is_err());
    assert!(
        h2.cancel_task(crate::handle::TaskTarget::Session(root_sid.clone()))
            .is_err()
    );
    assert!(h2.cancel_work(&root_sid, "worker-none").is_err());
    assert!(
        h2.revise_work(&root_sid, "worker-none", "rev", "req-1")
            .is_err()
    );

    // Verify zero SQLite mutations happened from h2.
    assert_eq!(rt1.visible_revision().expect("rev after"), rev_before);
    assert_eq!(
        rt1.pending_work_count().expect("pending after"),
        pending_before
    );

    drop(h2);
    drop(rt1);
    h1.prepare_shutdown();
    drop(h1);
}
