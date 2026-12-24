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
         BEFORE UPDATE ON unified_intake
         WHEN OLD.receipt_id = 'task-head-blocked'
         BEGIN
             SELECT RAISE(ABORT, 'blocked head row must not be mutated');
         END;",
    )
    .expect("install guard trigger");
    drop(raw);

    let mut lease = pool
        .claim_slot_for_task("task-second-ready", "sess-2", None, false, 4)
        .expect("claim second task")
        .expect("slot lease");
    lease
        .claim_work(
            &flowy_agent_store::RouterTaskScope {
                root_session_id: "test-root".into(),
                scope_key: "home".into(),
            },
            "sess-2",
            "sub",
            None,
            30000,
        )
        .unwrap();
    lease.bind_execution().unwrap();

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

#[test]
fn explicit_shutdown_with_residual_arc_blocks_writes_and_reacquire_while_next_host_takes_over()
 {
    let dir = ScratchDir::new("shutdown-residual-arc");
    let h1 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    let h1_residual = h1.clone();
    let rt1 = h1.work_pool().ensure_store().expect("h1 store");
    h1.work_pool()
        .enqueue_task("tsk-live", "sess-live", None, "{}".to_owned())
        .expect("h1 enqueue before shutdown");
    drop(rt1);

    // Explicitly shut down h1 while `h1_residual` still retains a strong Arc<RuntimeOwner>.
    h1.prepare_shutdown();
    drop(h1);

    assert!(
        !h1_residual.work_pool().has_execution_authority(),
        "residual handle must lose authority immediately on prepare_shutdown"
    );
    assert!(
        matches!(
            h1_residual.work_pool().acquire_execution_authority(),
            Err(StoreError::ExecutionAuthorityRequired { .. })
        ),
        "closed residual handle must never re-acquire execution authority"
    );

    // Next host boots cleanly on the same data root even while `h1_residual` is still alive.
    let h2 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(h2.work_pool().has_execution_authority());
    assert!(
        !h2.work_pool().observed_unclean_prev_host(),
        "explicit prepare_shutdown must record clean_exit for next host"
    );
    h2.work_pool()
        .enqueue_task("tsk-h2", "sess-h2", None, "{}".to_owned())
        .expect("h2 must write cleanly after takeover");

    // Residual handle cannot mutate SQLite or steal authority from h2.
    assert!(h1_residual.accept_deferred("residual admit").is_err());
    assert!(
        h1_residual
            .work_pool()
            .enqueue_task("tsk-ghost", "sess-ghost", None, "{}".to_owned())
            .is_err()
    );
    assert!(h1_residual.work_pool().cancel_tasks(["tsk-h2"]).is_err());
    assert!(
        h1_residual
            .work_pool()
            .reconcile_orphaned_running_rows(&std::collections::BTreeSet::new())
            .is_err()
    );
    h1_residual
        .work_pool()
        .settle_task_status("tsk-h2", WorkQueueStatus::Failed);
    h1_residual.work_pool().reconcile_non_terminal_task_status(
        "tsk-h2",
        WorkQueueStatus::Cancelled,
    );
    assert!(
        h1_residual
            .work_pool()
            .with_execution_lease(|_, _| Ok(()))
            .is_err()
    );

    assert_eq!(
        h2.work_pool().task_status_for_test("tsk-h2"),
        Some(WorkQueueStatus::Queued),
        "residual closed handle must never mutate h2's work_queue rows"
    );
    assert_eq!(h2.work_pool().task_status_for_test("tsk-ghost"), None);

    drop(h1_residual);
    h2.prepare_shutdown();
    drop(h2);
}

#[test]
fn closing_one_shared_handle_clone_does_not_stop_sibling_window_or_release_lock()
 {
    let dir = ScratchDir::new("shared-window-clone");
    let window_a =
        AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    let window_b = window_a.clone();
    assert!(window_b.work_pool().has_execution_authority());

    // Dropping window A without prepare_shutdown models closing one window while
    // another view / host process component still owns the shared AgentHandle.
    drop(window_a);

    assert!(
        window_b.work_pool().has_execution_authority(),
        "dropping one handle clone must not revoke authority from live sibling"
    );
    assert!(
        window_b.accept_deferred("sibling still active").is_ok(),
        "live sibling must remain usable after peer window closes"
    );

    // A competing second host must still be excluded while window_b holds the handle.
    let rogue = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(!rogue.work_pool().has_execution_authority());
    assert!(rogue.accept_deferred("rogue rejected").is_err());
    drop(rogue);

    // Only after window_b explicitly shuts down may a successor host take over.
    window_b.prepare_shutdown();
    drop(window_b);
    let successor =
        AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(successor.work_pool().has_execution_authority());
    assert!(!successor.work_pool().observed_unclean_prev_host());
    successor.prepare_shutdown();
    drop(successor);
}

#[test]
fn shutdown_timeout_while_busy_revokes_new_writes_without_premature_unlock() {
    use std::time::Duration;

    use crate::handle::router_tests::common::{
        MockReply, PromptGate, RouterMockServer,
    };

    let dir = ScratchDir::new("shutdown-timeout-busy");
    let gate = PromptGate::new();
    let provider = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|_req, gate| {
            gate.enter_and_wait("busy-turn-hold");
            MockReply::Text("late-reply".into())
        }),
    );
    let h1 = AgentHandle::with_config(dir.0.clone(), provider.config());
    let _rt = h1.work_pool().ensure_store().expect("open runtime store");
    let sid = h1.create_home_session().expect("create session");
    h1.submit_chat(77, "hold turn open").expect("submit chat");
    gate.wait_for_key("busy-turn-hold", Duration::from_secs(5));

    // Graceful shutdown with zero grace timeout cannot settle the active turn:
    // it MUST revoke new admissions on h1, MUST NOT mark clean_exit, and MUST
    // keep <db>-exec.lock held until h1 actually terminates.
    h1.prepare_shutdown_with_timeout(Duration::ZERO);

    assert!(
        !h1.work_pool().has_execution_authority(),
        "timed-out shutdown must immediately revoke new execution authority"
    );
    assert!(
        h1.accept_deferred("must fail after timed-out shutdown")
            .is_err(),
        "timed-out shutdown must block new admissions on residual handle"
    );
    assert!(
        matches!(
            h1.work_pool().acquire_execution_authority(),
            Err(StoreError::ExecutionAuthorityRequired { .. })
        ),
        "timed-out shutdown handle must never re-acquire authority"
    );

    // Competing host h2 must still be blocked while h1's runtime is alive.
    let h2 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(
        !h2.work_pool().has_execution_authority(),
        "timed-out shutdown must not prematurely release <db>-exec.lock while busy"
    );
    assert!(h2.accept_deferred("concurrent host blocked").is_err());
    drop(h2);

    // Release the mock gate and drop h1 (simulating process exit without clean_exit).
    gate.release("busy-turn-hold");
    let _ = sid;
    drop(h1);

    // Successor host h3 takes over and observes unclean_prev_host == true!
    let h3 = AgentHandle::with_config(dir.0.clone(), LlmConfig::default());
    assert!(h3.work_pool().has_execution_authority());
    assert!(
        h3.work_pool().observed_unclean_prev_host(),
        "timed-out shutdown must not falsely record clean_exit"
    );
    h3.prepare_shutdown();
    drop(h3);
}
