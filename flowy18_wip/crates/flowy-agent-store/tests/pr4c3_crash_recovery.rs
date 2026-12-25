//! PR-4C-3 real multi-process writer-exclusion barrier proofs, unmutated tail
//! `Prepared` recoverer edge cases, and all 4 real process crash windows.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use flowy_agent_store::{
    BootId, CasStore, CheckOutcome, ContentDigest,
    DEFAULT_ROLLBACK_RESERVE_BYTES, HostImmutableConfig, NamedCheckOutcome,
    QuotaReservationKind, ReportStaleReason, RollbackExecutor,
    RollbackPlanState, RunId, RuntimeStore, SessionId, TaskId,
    TaskResourceKind, TaskScopeId, TaskScopeRecord, VerifyReportRecord,
    WalIntentState, WalSeq, WorkQueueItem, WorkQueueStatus, WorkSlotId,
    probe_regular_file_identity,
};
use flowy_core::persistence::{atomic_write_durable, windows_extended_path};
use rusqlite::Connection;

const ENV_ROOT: &str = "FLOWY_PR4C3_TEST_ROOT";
const ENV_TAG: &str = "FLOWY_PR4C3_TEST_TAG";

struct ScratchDir(PathBuf);

#[expect(clippy::expect_used, reason = "integration test scratch helper")]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let raw = std::env::temp_dir().join(format!(
            "flowy-pr4c3-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).expect("create scratch dir");
        Self(raw)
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

struct ChildReapGuard(Option<Child>);

impl Drop for ChildReapGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[expect(clippy::expect_used, reason = "integration test barrier helper")]
fn wait_for_file(path: &Path, label: &str) {
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(15));
    while !flowy_core::fs::exists(path).expect("poll barrier file") {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for barrier '{label}' at {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[expect(clippy::expect_used, reason = "integration test child spawner")]
fn spawn_child(test_name: &str, root: &Path, tag: &str) -> ChildReapGuard {
    let child = Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", test_name, "--ignored", "--nocapture"])
        .env(ENV_ROOT, root)
        .env(ENV_TAG, tag)
        .spawn()
        .expect("spawn child test process");
    assert_ne!(child.id(), std::process::id());
    ChildReapGuard(Some(child))
}

#[expect(clippy::expect_used, reason = "integration test SQLite audit helper")]
fn open_audit_sqlite(db_path: &Path) -> Connection {
    let os_path = windows_extended_path(db_path);
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture normalizes path via windows_extended_path"
    )]
    Connection::open(os_path).expect("open raw db")
}

#[expect(clippy::expect_used, reason = "integration test fixture helper")]
fn enable_v5_writer_fn(conn: &Connection) {
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION)),
    )
    .expect("register v5 writer version");
}

#[expect(clippy::expect_used, reason = "integration test cas lock barrier")]
fn wait_for_cas_lock_held(cas_lock_path: &Path) {
    let probe = flowy_core::fs::open(cas_lock_path).expect("open cas lock");
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(3));
    loop {
        match probe.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return,
            res => {
                res.expect("unexpected try_lock error");
                probe.unlock().expect("unlock cas lock probe");
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for recoverer to acquire {}",
            cas_lock_path.display()
        );
        std::thread::yield_now();
    }
}

#[expect(clippy::expect_used, reason = "integration test SQLite audit helper")]
fn assert_sqlite_healthy(db_path: &Path) {
    let conn = open_audit_sqlite(db_path);
    let integrity: String = conn
        .query_row("PRAGMA integrity_check;", [], |r| r.get(0))
        .expect("integrity_check");
    assert_eq!(integrity, "ok", "SQLite integrity_check failed");
    let fk_errors: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check;", [], |r| {
            r.get(0)
        })
        .expect("foreign_key_check");
    assert_eq!(fk_errors, 0, "SQLite foreign_key_check found violations");
}

#[expect(clippy::expect_used, reason = "integration test DB helper")]
fn open_db(root: &Path, boot: &str) -> Arc<RuntimeStore> {
    Arc::new(
        RuntimeStore::open(
            root.join("runtime.sqlite3"),
            BootId::new(boot).expect("boot id"),
            HostImmutableConfig::default(),
        )
        .expect("open runtime store"),
    )
}

#[expect(clippy::expect_used, reason = "integration test voucher count helper")]
fn count_vouchers(db_path: &Path, task_id: &str) -> i64 {
    let conn = open_audit_sqlite(db_path);
    conn.query_row(
        "SELECT COUNT(*) FROM wal_rollback_pins WHERE task_id = ?1",
        [task_id],
        |r| r.get(0),
    )
    .expect("count vouchers")
}

#[expect(
    clippy::expect_used,
    reason = "integration test two-workspace fixture"
)]
fn seed_two_workspaces(
    root: &Path,
) -> (PathBuf, PathBuf, PathBuf, PathBuf, u64) {
    let ws_a = root.join("ws_a");
    let ws_b = root.join("ws_b");
    fs::create_dir_all(&ws_a).expect("ws_a");
    fs::create_dir_all(&ws_b).expect("ws_b");
    let doc_a = ws_a.join("doc_a.txt");
    let doc_b = ws_b.join("doc_b.txt");
    fs::write(&doc_a, b"before-ws-a-16!!").expect("seed doc_a");
    fs::write(&doc_b, b"before-ws-b-live").expect("seed doc_b");

    // Seed an independent live pin in ws_b so every crash window also verifies
    // zero cross-workspace quota/blob/ledger corruption.
    let store = open_db(root, "boot-seed-two-ws");
    let cas_b = CasStore::for_workspace(&ws_b, Arc::clone(&store)).expect("b");
    let exec_b = RollbackExecutor::new(cas_b);
    let tid_b = TaskId::new("task-ws-b-sentinel").expect("tid_b");
    let g_b = exec_b
        .begin_prepared_mutation(&tid_b, &doc_b, None)
        .expect("prep b");
    atomic_write_durable(&doc_b, b"after-ws-b-live!").expect("write b");
    g_b.commit(ContentDigest::from_bytes(b"after-ws-b-live!"))
        .expect("commit b");
    let ws_b_pin_bytes = 16_u64;
    (ws_a, ws_b, doc_a, doc_b, ws_b_pin_bytes)
}

// ---------------------------------------------------------------------------
// Step 1 #1: Live writer protected across concurrent boot recovery
// ---------------------------------------------------------------------------

#[test]
#[ignore = "child entrypoint for dual_process_live_writer_protected_across_boot_recovery"]
fn pr4c3_child_live_writer_then_commit() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let ws_a = root.join("ws_a");
    let doc_a = ws_a.join("doc_a.txt");
    let store = open_db(&root, "child-live-writer");
    let cas_a = CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("a");
    let exec_a = RollbackExecutor::new(cas_a);
    let tid = TaskId::new("task-live-writer").expect("tid");

    let guard = exec_a
        .begin_prepared_mutation(&tid, &doc_a, None)
        .expect("begin v5 prepared");
    atomic_write_durable(&root.join("a.prepared"), b"1").expect("barrier");
    wait_for_file(&root.join("a.proceed"), "a.proceed");

    let after = b"after-live-writer-commit";
    atomic_write_durable(&doc_a, after).expect("atomic write after");
    guard
        .commit(ContentDigest::from_bytes(after))
        .expect("live writer commit must succeed (never MutationNotPrepared)");
}

#[test]
fn dual_process_live_writer_protected_across_boot_recovery() {
    let dir = ScratchDir::new("step1-live-writer");
    let (ws_a, _ws_b, doc_a, doc_b, ws_b_pin_bytes) =
        seed_two_workspaces(&dir.0);
    let mut child_a =
        spawn_child("pr4c3_child_live_writer_then_commit", &dir.0, "live");
    wait_for_file(&dir.path("a.prepared"), "a.prepared");

    // Independent Boot B connection must hit WouldBlock on try_lock_writer_exclusive
    // and leave Child A's Prepared WAL, voucher, and rollback bytes completely untouched.
    let boot_store = open_db(&dir.0, "boot-b-live-check");
    assert!(
        boot_store
            .try_lock_writer_exclusive()
            .expect("try exclusive")
            .is_none(),
        "Boot B must observe WouldBlock while Child A holds WriterSharedGuard"
    );
    let tid = TaskId::new("task-live-writer").expect("tid");
    let wal_live = boot_store.list_mutation_wal(&tid).expect("wal");
    assert_eq!(wal_live.len(), 1);
    assert_eq!(wal_live[0].intent_state, WalIntentState::Prepared);
    assert_eq!(
        count_vouchers(&dir.path("runtime.sqlite3"), tid.as_str()),
        1
    );
    let cas_a = CasStore::open_existing(
        ws_a.join(".flowy").join("cas"),
        Arc::clone(&boot_store),
    )
    .expect("open existing cas_a");
    assert_eq!(
        cas_a.quota_snapshot().expect("q").used_rollback_bytes,
        ws_b_pin_bytes + 16
    );
    assert_eq!(fs::read(&doc_a).expect("doc_a"), b"before-ws-a-16!!");

    // Release Child A to write disk + commit cleanly.
    atomic_write_durable(&dir.path("a.proceed"), b"go").expect("signal go");
    assert!(
        child_a
            .0
            .take()
            .expect("child_a")
            .wait()
            .expect("wait child_a")
            .success(),
        "Child A must commit and exit 0"
    );

    let wal_done = boot_store.list_mutation_wal(&tid).expect("wal done");
    assert_eq!(wal_done[0].intent_state, WalIntentState::Committed);
    assert_eq!(
        wal_done[0].after_sha256,
        Some(ContentDigest::from_bytes(b"after-live-writer-commit"))
    );
    assert_eq!(
        fs::read(&doc_a).expect("doc_a"),
        b"after-live-writer-commit"
    );
    assert_eq!(fs::read(&doc_b).expect("doc_b"), b"after-ws-b-live!");
    assert!(
        boot_store
            .try_lock_writer_exclusive()
            .expect("try exclusive post exit")
            .is_some(),
        "exclusive lock must succeed once Child A exits"
    );
    assert_sqlite_healthy(&dir.path("runtime.sqlite3"));
}

// ---------------------------------------------------------------------------
// Step 1 #2 + Crash Window 1: Killed unmutated Prepared writer recovered safely
// ---------------------------------------------------------------------------

#[test]
#[ignore = "child entrypoint for killed unmutated Prepared crash window"]
fn pr4c3_child_crash_unmutated_prepared() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let ws_a = root.join("ws_a");
    let doc_a = ws_a.join("doc_a.txt");
    let store = open_db(&root, "child-crash-w1");
    let cas_a = CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("a");
    let exec_a = RollbackExecutor::new(cas_a);
    let tid = TaskId::new("task-crash-w1").expect("tid");

    let _guard = exec_a
        .begin_prepared_mutation(&tid, &doc_a, None)
        .expect("begin v5 prepared");
    atomic_write_durable(&root.join("w1.prepared"), b"1").expect("barrier");
    // Block holding WriterSharedGuard until parent terminates us with SIGKILL/TerminateProcess.
    wait_for_file(&root.join("never.created"), "killed-by-parent");
}

#[test]
#[ignore = "child entrypoint for Window 1 fresh-process boot recovery"]
fn pr4c3_child_boot_recover_w1() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let tag = std::env::var(ENV_TAG).expect("tag");
    let ws_a = root.join("ws_a");
    let ws_b = root.join("ws_b");
    let doc_a = ws_a.join("doc_a.txt");
    let doc_b = ws_b.join("doc_b.txt");
    let store = open_db(&root, &format!("child-boot-w1-{tag}"));
    let excl = store
        .try_lock_writer_exclusive()
        .expect("try exclusive")
        .expect("exclusive lock must succeed after killed writer");
    let cas_a = CasStore::open_existing(
        ws_a.join(".flowy").join("cas"),
        Arc::clone(&store),
    )
    .expect("open existing cas_a");
    let cas_b = CasStore::open_existing(
        ws_b.join(".flowy").join("cas"),
        Arc::clone(&store),
    )
    .expect("open existing cas_b");

    let rep_a = RollbackExecutor::new(cas_a.clone())
        .recover_unmutated_prepared_mutations(&excl)
        .expect("recover a");
    let rep_b = RollbackExecutor::new(cas_b)
        .recover_unmutated_prepared_mutations(&excl)
        .expect("recover b");
    assert_eq!(rep_b.recovered, 0);
    if tag == "first" {
        assert_eq!(rep_a.recovered, 1);
    } else {
        assert_eq!(rep_a.recovered, 0);
    }
    assert_eq!(rep_a.errors, 0);
    assert_eq!(fs::read(&doc_a).expect("doc_a"), b"before-ws-a-16!!");
    assert_eq!(fs::read(&doc_b).expect("doc_b"), b"after-ws-b-live!");

    let tid = TaskId::new("task-crash-w1").expect("tid");
    let wal = store.list_mutation_wal(&tid).expect("wal");
    assert_eq!(wal.len(), 1);
    assert_eq!(wal[0].intent_state, WalIntentState::Failed);
    let before_digest = ContentDigest::from_bytes(b"before-ws-a-16!!");
    assert!(cas_a.get_object(&before_digest).expect("obj").is_none());
    assert!(cas_a.get_root_ref(&before_digest).expect("root").is_none());
    assert!(
        !flowy_core::fs::exists(
            ws_a.join(".flowy").join("cas").join(before_digest.to_hex())
        )
        .expect("check blob unlinked"),
        "recovered single-ref CAS blob must be unlinked"
    );
    assert_eq!(
        cas_a.quota_snapshot().expect("quota").used_rollback_bytes,
        16,
        "only ws_b sentinel pin (16 B) may remain; crashed ws_a rollback quota must be 0 B"
    );
    drop(excl);
    assert_eq!(
        count_vouchers(&root.join("runtime.sqlite3"), tid.as_str()),
        0
    );
    assert_sqlite_healthy(&root.join("runtime.sqlite3"));
}

#[test]
fn dual_process_killed_unmutated_writer_recovered_safely() {
    let dir = ScratchDir::new("window1-killed-unmutated");
    let _ = seed_two_workspaces(&dir.0);

    let mut child_a =
        spawn_child("pr4c3_child_crash_unmutated_prepared", &dir.0, "kill");
    wait_for_file(&dir.path("w1.prepared"), "w1.prepared");
    let mut proc_a = child_a.0.take().expect("proc_a");
    proc_a.kill().expect("kill child_a");
    let _ = proc_a.wait().expect("reap killed child_a");

    // Reboot #1 in a fresh OS process: recovers Prepared -> Failed and frees quota.
    let mut boot1 = spawn_child("pr4c3_child_boot_recover_w1", &dir.0, "first");
    assert!(
        boot1.0.take().expect("b1").wait().expect("w1").success(),
        "fresh boot #1 must recover crashed unmutated Prepared"
    );

    // Reboot #2 in a fresh OS process: strictly idempotent (0 recovered, 0 double decrement).
    let mut boot2 =
        spawn_child("pr4c3_child_boot_recover_w1", &dir.0, "second");
    assert!(
        boot2.0.take().expect("b2").wait().expect("w2").success(),
        "fresh boot #2 must be idempotent"
    );
}

// ---------------------------------------------------------------------------
// Step 1 #3 + Crash Window 2: Killed post-rename writer preserved for explicit undo
// ---------------------------------------------------------------------------

#[test]
#[ignore = "child entrypoint for killed post-rename crash window"]
fn pr4c3_child_crash_after_rename() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let ws_a = root.join("ws_a");
    let doc_a = ws_a.join("doc_a.txt");
    let store = open_db(&root, "child-crash-w2");
    let cas_a = CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("a");
    let exec_a = RollbackExecutor::new(cas_a);
    let tid = TaskId::new("task-crash-w2").expect("tid");

    let _guard = exec_a
        .begin_prepared_mutation(&tid, &doc_a, None)
        .expect("begin v5 prepared");
    atomic_write_durable(&doc_a, b"mutated-before-crash").expect("rename");
    atomic_write_durable(&root.join("w2.renamed"), b"1").expect("barrier");
    wait_for_file(&root.join("never.created"), "killed-after-rename");
}

#[test]
#[ignore = "child entrypoint for Window 2 preserve then explicit undo"]
fn pr4c3_child_boot_w2_verify() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let tag = std::env::var(ENV_TAG).expect("tag");
    let ws_a = root.join("ws_a");
    let ws_b = root.join("ws_b");
    let doc_a = ws_a.join("doc_a.txt");
    let doc_b = ws_b.join("doc_b.txt");
    let store = open_db(&root, &format!("child-boot-w2-{tag}"));
    let excl = store
        .try_lock_writer_exclusive()
        .expect("try exclusive")
        .expect("exclusive after crash");
    let cas_a = CasStore::open_existing(
        ws_a.join(".flowy").join("cas"),
        Arc::clone(&store),
    )
    .expect("open existing cas_a");
    let exec_a = RollbackExecutor::new(cas_a.clone());
    let tid = TaskId::new("task-crash-w2").expect("tid");

    if tag == "boot_preserve" {
        let rep = exec_a
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover w2");
        assert_eq!(rep.recovered, 0);
        assert_eq!(rep.skipped_disk_drifted, 1);
        assert_eq!(
            fs::read(&doc_a).expect("doc_a"),
            b"mutated-before-crash",
            "boot recovery must NEVER overwrite mutated disk target"
        );
        let wal = store.list_mutation_wal(&tid).expect("wal");
        assert_eq!(wal[0].intent_state, WalIntentState::Prepared);
        assert_eq!(
            count_vouchers(&root.join("runtime.sqlite3"), tid.as_str()),
            1
        );
        assert_eq!(cas_a.quota_snapshot().expect("q").used_rollback_bytes, 32);
    } else if tag == "explicit_undo" {
        // Second boot check still preserves before explicit user rollback runs.
        let rep = exec_a
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover w2 again");
        assert_eq!(rep.recovered, 0);
        assert_eq!(rep.skipped_disk_drifted, 1);
        drop(excl);

        // Actual explicit rollback path: ordinary undo fails closed on unverified
        // post-rename Prepared bytes, then explicit conflict-preserving undo saves
        // a backup copy, restores original bytes, and releases voucher once under
        // exclusive Level-1 writer lock.
        let plan_ord = exec_a
            .plan_rollback(&tid, WalSeq::ZERO)
            .expect("plan ordinary undo");
        assert!(
            matches!(
                exec_a.execute_plan(&plan_ord.plan_id),
                Err(flowy_agent_store::RollbackError::PreparedContentUnverified { .. })
            ),
            "ordinary undo must fail closed on unverified post-rename Prepared bytes"
        );
        let plan = exec_a
            .plan_rollback(&tid, WalSeq::ZERO)
            .expect("plan explicit undo");
        let rb = exec_a
            .execute_plan_preserving_conflicts(&plan.plan_id)
            .expect("execute conflict-preserving undo");
        assert_eq!(rb.plan.state, RollbackPlanState::Completed);
        assert_eq!(rb.files_mutated, 1);
        assert_eq!(rb.preserved_copies.len(), 1);
        assert_eq!(
            fs::read(&rb.preserved_copies[0].copy_path)
                .expect("preserved copy"),
            b"mutated-before-crash"
        );
        assert_eq!(fs::read(&doc_a).expect("restored"), b"before-ws-a-16!!");
        assert_eq!(fs::read(&doc_b).expect("ws_b intact"), b"after-ws-b-live!");
        let wal = store.list_mutation_wal(&tid).expect("wal");
        assert_eq!(wal[0].intent_state, WalIntentState::RolledBack);
        assert_eq!(
            count_vouchers(&root.join("runtime.sqlite3"), tid.as_str()),
            0
        );
        let before_digest = ContentDigest::from_bytes(b"before-ws-a-16!!");
        assert!(cas_a.get_object(&before_digest).expect("obj").is_none());
        assert!(cas_a.get_root_ref(&before_digest).expect("root").is_none());
        let q = cas_a.quota_snapshot().expect("q settled");
        assert_eq!(q.used_rollback_bytes, 16);
        assert_eq!(q.used_regular_bytes, 0);
    } else {
        // Post-undo reboot idempotency check.
        let rep = exec_a
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover post undo");
        assert_eq!(rep.recovered, 0);
        assert_eq!(fs::read(&doc_a).expect("restored"), b"before-ws-a-16!!");
        let q = cas_a.quota_snapshot().expect("q final");
        assert_eq!(q.used_rollback_bytes, 16);
        assert_eq!(q.used_regular_bytes, 0);
    }
    assert_sqlite_healthy(&root.join("runtime.sqlite3"));
}

#[test]
fn dual_process_killed_post_rename_writer_preserved_for_explicit_undo() {
    let dir = ScratchDir::new("window2-killed-post-rename");
    let _ = seed_two_workspaces(&dir.0);

    let mut child_a =
        spawn_child("pr4c3_child_crash_after_rename", &dir.0, "kill");
    wait_for_file(&dir.path("w2.renamed"), "w2.renamed");
    let mut proc_a = child_a.0.take().expect("proc_a");
    proc_a.kill().expect("kill child_a");
    let _ = proc_a.wait().expect("reap killed child_a");

    let mut boot1 =
        spawn_child("pr4c3_child_boot_w2_verify", &dir.0, "boot_preserve");
    assert!(boot1.0.take().expect("b1").wait().expect("w1").success());

    let mut boot2 =
        spawn_child("pr4c3_child_boot_w2_verify", &dir.0, "explicit_undo");
    assert!(boot2.0.take().expect("b2").wait().expect("w2").success());

    let mut boot3 =
        spawn_child("pr4c3_child_boot_w2_verify", &dir.0, "post_undo_reboot");
    assert!(boot3.0.take().expect("b3").wait().expect("w3").success());
}

// ---------------------------------------------------------------------------
// Step 1 #4: Same-process dual connections, competing boot recoverers, old v4
// ---------------------------------------------------------------------------

#[test]
#[ignore = "child entrypoint for competing boot recoverers"]
fn pr4c3_child_competing_boot_recoverer() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let tag = std::env::var(ENV_TAG).expect("tag");
    let ws_a = root.join("ws_a");
    let store = open_db(&root, &format!("competing-{tag}"));
    atomic_write_durable(&root.join(format!("ready.{tag}")), b"1")
        .expect("ready");
    wait_for_file(&root.join("start.go"), "start.go");

    let recovered = match store.try_lock_writer_exclusive().expect("try excl") {
        Some(excl) => {
            let cas_a = CasStore::open_existing(
                ws_a.join(".flowy").join("cas"),
                Arc::clone(&store),
            )
            .expect("open existing");
            let rep = RollbackExecutor::new(cas_a)
                .recover_unmutated_prepared_mutations(&excl)
                .expect("recover");
            assert_eq!(rep.errors, 0);
            rep.recovered
        }
        None => 0,
    };
    atomic_write_durable(
        &root.join(format!("result.{tag}")),
        recovered.to_string().as_bytes(),
    )
    .expect("write result");
}

#[test]
fn writer_lock_contention_same_process_dual_conn_competing_boot_and_old_v4() {
    let dir = ScratchDir::new("step1-4-contention");
    let (ws_a, _ws_b, doc_a, _doc_b, ws_b_pin_bytes) =
        seed_two_workspaces(&dir.0);

    // (4a) Same-process dual connections on the same DB file.
    {
        let conn1 = open_db(&dir.0, "same-proc-1");
        let conn2 = open_db(&dir.0, "same-proc-2");
        let cas1 =
            CasStore::for_workspace(&ws_a, Arc::clone(&conn1)).expect("c1");
        let exec1 = RollbackExecutor::new(cas1);
        let tid = TaskId::new("task-same-proc-dual").expect("tid");
        let guard1 = exec1
            .begin_prepared_mutation(&tid, &doc_a, None)
            .expect("begin dual");
        assert!(
            conn2
                .try_lock_writer_exclusive()
                .expect("conn2 try excl")
                .is_none(),
            "second same-process RuntimeStore must observe WouldBlock while conn1 holds shared lock"
        );
        guard1.abort().expect("clean abort");
        assert!(
            conn2
                .try_lock_writer_exclusive()
                .expect("conn2 try excl post abort")
                .is_some(),
            "exclusive lock must succeed after conn1 drops shared lock"
        );
    }

    // (4b) Two competing boot recoverers racing after killed unmutated Child A.
    {
        let mut child_a =
            spawn_child("pr4c3_child_crash_unmutated_prepared", &dir.0, "kill");
        wait_for_file(&dir.path("w1.prepared"), "w1.prepared");
        let mut proc_a = child_a.0.take().expect("proc_a");
        proc_a.kill().expect("kill");
        let _ = proc_a.wait().expect("wait");

        let mut b1 =
            spawn_child("pr4c3_child_competing_boot_recoverer", &dir.0, "b1");
        let mut b2 =
            spawn_child("pr4c3_child_competing_boot_recoverer", &dir.0, "b2");
        wait_for_file(&dir.path("ready.b1"), "ready.b1");
        wait_for_file(&dir.path("ready.b2"), "ready.b2");
        atomic_write_durable(&dir.path("start.go"), b"go").expect("start");
        assert!(b1.0.take().expect("b1").wait().expect("w1").success());
        assert!(b2.0.take().expect("b2").wait().expect("w2").success());

        let r1: usize = fs::read_to_string(dir.path("result.b1"))
            .expect("r1")
            .trim()
            .parse()
            .expect("parse r1");
        let r2: usize = fs::read_to_string(dir.path("result.b2"))
            .expect("r2")
            .trim()
            .parse()
            .expect("parse r2");
        assert_eq!(
            r1 + r2,
            1,
            "kernel-atomic OS try_lock must let exactly one competing recoverer recover (r1={r1}, r2={r2})"
        );
        let store = open_db(&dir.0, "post-compete");
        let cas_a = CasStore::open_existing(
            ws_a.join(".flowy").join("cas"),
            Arc::clone(&store),
        )
        .expect("cas_a");
        assert_eq!(
            cas_a.quota_snapshot().expect("q").used_rollback_bytes,
            ws_b_pin_bytes
        );
    }

    // (4c) Old-v4 / unguarded `record_prepared_mutation` (`writer_protocol = 4`)
    // is preserved fail-closed by boot recovery, yet remains explicitly rollbackable.
    {
        let store = open_db(&dir.0, "old-v4-check");
        let cas_a = CasStore::open_existing(
            ws_a.join(".flowy").join("cas"),
            Arc::clone(&store),
        )
        .expect("cas_a");
        let exec_a = RollbackExecutor::new(cas_a.clone());
        let tid_v4 = TaskId::new("task-unguarded-v4").expect("tid_v4");
        let _ = exec_a
            .record_prepared_mutation(&tid_v4, &doc_a, None)
            .expect("unguarded record stamps writer_protocol=4");
        let excl = store
            .try_lock_writer_exclusive()
            .expect("try")
            .expect("excl");
        let rep = exec_a
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover ignores protocol 4");
        assert_eq!(rep.recovered, 0);
        assert_eq!(rep.skipped_unproven_protocol, 1);
        let wal = store.list_mutation_wal(&tid_v4).expect("wal");
        assert_eq!(wal[0].intent_state, WalIntentState::Prepared);
        drop(excl);

        // Explicit user rollback still works cleanly on legacy protocol=4 rows.
        let plan = exec_a
            .plan_rollback(&tid_v4, WalSeq::ZERO)
            .expect("plan legacy");
        exec_a.execute_plan(&plan.plan_id).expect("exec legacy");
        assert_eq!(
            cas_a.quota_snapshot().expect("q final").used_rollback_bytes,
            ws_b_pin_bytes
        );
    }
    assert_sqlite_healthy(&dir.path("runtime.sqlite3"));
}

// ---------------------------------------------------------------------------
// Step 2: Recoverer edge cases (non-tail, VolumeFileId swap, DB races,
// wrong-store guard, missing/symlink/no-voucher, 128 MiB pool reusability)
// ---------------------------------------------------------------------------

#[test]
fn recover_unmutated_prepared_edges_tail_identity_races_and_quota_pool_reusable()
 {
    let dir = ScratchDir::new("step2-recoverer-edges");
    let ws = dir.path("ws");
    fs::create_dir_all(&ws).expect("ws");
    let store = open_db(&dir.0, "boot-edges");
    let cas = CasStore::for_workspace(&ws, Arc::clone(&store)).expect("cas");
    let exec = RollbackExecutor::new(cas.clone());

    // 1. Wrong-store WriterExclusiveGuard is rejected fail-closed.
    let other_dir = ScratchDir::new("step2-other-store");
    let other_store = open_db(&other_dir.0, "boot-other");
    let wrong_excl = other_store
        .try_lock_writer_exclusive()
        .expect("other excl")
        .expect("other guard");
    assert!(
        exec.recover_unmutated_prepared_mutations(&wrong_excl)
            .is_err(),
        "guard from a different RuntimeStore must be rejected"
    );
    drop(wrong_excl);

    // 2. Non-tail Prepared (seq=1 Prepared, seq=2 Committed) -> skipped_non_tail_or_busy.
    let f1 = ws.join("f1.txt");
    let f2 = ws.join("f2.txt");
    fs::write(&f1, b"f1-orig").expect("f1");
    fs::write(&f2, b"f2-orig").expect("f2");
    let tid_nontail = TaskId::new("task-nontail").expect("tid");
    drop(
        exec.begin_prepared_mutation(&tid_nontail, &f1, None)
            .expect("seq1"),
    );
    let g2 = exec
        .begin_prepared_mutation(&tid_nontail, &f2, None)
        .expect("seq2");
    atomic_write_durable(&f2, b"f2-new").expect("w f2");
    g2.commit(ContentDigest::from_bytes(b"f2-new"))
        .expect("commit seq2");

    // 3. VolumeFileId replacement drift with IDENTICAL bytes -> skipped_disk_drifted.
    let f_id = ws.join("f_id.txt");
    fs::write(&f_id, b"same-exact-bytes").expect("seed f_id");
    let orig_vid = probe_regular_file_identity(&f_id)
        .expect("probe orig")
        .expect("has vid");
    let tid_vid = TaskId::new("task-vid-swap").expect("tid_vid");
    drop(
        exec.begin_prepared_mutation(&tid_vid, &f_id, Some(orig_vid))
            .expect("prep vid"),
    );
    // Create new file while f_id still exists so OS allocates a strictly distinct file_id/inode.
    let f_new = ws.join("f_id.replacement");
    let f_old = ws.join("f_id.previous");
    fs::write(&f_new, b"same-exact-bytes").expect("write replacement");
    fs::rename(&f_id, &f_old).expect("move old aside");
    fs::rename(&f_new, &f_id).expect("swap new into place");
    let swapped_vid = probe_regular_file_identity(&f_id)
        .expect("probe swapped")
        .expect("has swapped vid");
    assert_ne!(
        orig_vid, swapped_vid,
        "test fixture must produce a distinct OS VolumeFileId"
    );

    // 4. Running work_queue row -> skipped_non_tail_or_busy.
    let f_run = ws.join("f_run.txt");
    fs::write(&f_run, b"running-orig").expect("seed f_run");
    let tid_run = TaskId::new("task-running-wq").expect("tid_run");
    store
        .with_short_write_tx(|tx| {
            tx.enqueue_work(&WorkQueueItem {
                task_id: tid_run.clone(),
                session_id: SessionId::new("sess-run").expect("s"),
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: 0,
                assigned_slot: None,
                payload_json: "{}".to_owned(),
                created_at_ms: 10,
                updated_at_ms: 10,
            })?;
            let claimed = tx.claim_next_queued_work(
                WorkSlotId::new(1).expect("slot"),
                11,
            )?;
            assert!(claimed.is_some(), "claim running work item");
            Ok(())
        })
        .expect("seed running work");
    drop(
        exec.begin_prepared_mutation(&tid_run, &f_run, None)
            .expect("prep run"),
    );

    // 5. Missing target file -> skipped_missing_or_unverifiable.
    let f_miss = ws.join("f_miss.txt");
    fs::write(&f_miss, b"miss-orig").expect("seed f_miss");
    let tid_miss = TaskId::new("task-missing-target").expect("tid_miss");
    drop(
        exec.begin_prepared_mutation(&tid_miss, &f_miss, None)
            .expect("prep miss"),
    );
    fs::remove_file(&f_miss).expect("delete f_miss");

    // 6a. Unmutated v5 new-file Prepared (`before_sha256 == None`, absent on disk)
    //     -> safely recovers to `Failed` so later Undo can never delete a user-created file.
    let f_create = ws.join("f_create_new.txt");
    let tid_create = TaskId::new("task-create-novoucher").expect("tid_create");
    drop(
        exec.begin_prepared_mutation(&tid_create, &f_create, None)
            .expect("prep create"),
    );

    // 6a-drifted. Mutated v5 new-file Prepared (`before_sha256 == None`, file already created on disk)
    //     -> preserved fail-closed as `DiskDrifted` (`Prepared`).
    let f_create_drifted = ws.join("f_create_drifted.txt");
    let tid_create_drifted =
        TaskId::new("task-create-drifted").expect("tid_create_drifted");
    drop(
        exec.begin_prepared_mutation(
            &tid_create_drifted,
            &f_create_drifted,
            None,
        )
        .expect("prep create drifted"),
    );
    fs::write(&f_create_drifted, b"partially-created-file")
        .expect("write drifted create");

    // 6b. Direct `task_scopes` row conflicting with WAL/voucher WITHOUT a `work_queue` row
    //     must preserve candidate fail-closed (`skipped_missing_or_unverifiable`).
    let ws_other_scope = dir.path("ws_other_scope");
    fs::create_dir_all(&ws_other_scope).expect("ws_other_scope");
    let _cas_other_scope =
        CasStore::for_workspace(&ws_other_scope, Arc::clone(&store))
            .expect("cas_other_scope");
    let f_direct_scope = ws.join("f_direct_scope.txt");
    fs::write(&f_direct_scope, b"direct-scope-orig").expect("seed direct");
    let tid_direct_scope =
        TaskId::new("task-direct-scope-conflict").expect("tid_direct");
    drop(
        exec.begin_prepared_mutation(&tid_direct_scope, &f_direct_scope, None)
            .expect("prep direct scope"),
    );
    store
        .with_short_write_tx(|tx| {
            tx.register_task_scope(&TaskScopeRecord {
                scope_id: TaskScopeId::new("scope-direct-other").expect("sid"),
                task_id: tid_direct_scope.clone(),
                resource_kind: TaskResourceKind::Fs,
                root_locator: ws_other_scope.display().to_string(),
                members_json: "[]".to_owned(),
                created_at_ms: 50,
            })
        })
        .expect("register conflicting direct task_scope without work_queue");

    // 7. One clean recoverable v5 tail Prepared alongside all hostile cases above.
    let f_ok = ws.join("f_ok.txt");
    fs::write(&f_ok, b"recoverable-tail-20!").expect("seed f_ok");
    let tid_ok = TaskId::new("task-ok-tail").expect("tid_ok");
    drop(
        exec.begin_prepared_mutation(&tid_ok, &f_ok, None)
            .expect("prep ok"),
    );

    let excl = store
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl");
    let rep = exec
        .recover_unmutated_prepared_mutations(&excl)
        .expect("recover edges");
    assert_eq!(
        rep.recovered, 2,
        "tid_ok + unmutated new-file tid_create recover: {rep:?}"
    );
    assert_eq!(
        rep.skipped_non_tail_or_busy, 2,
        "nontail + running: {rep:?}"
    );
    assert_eq!(
        rep.skipped_disk_drifted, 2,
        "vid swap + created new-file: {rep:?}"
    );
    assert_eq!(
        rep.skipped_missing_or_unverifiable, 2,
        "missing + direct task_scope conflict: {rep:?}"
    );
    assert_eq!(rep.errors, 0);

    // Verify tid_ok and unmutated tid_create recovered while every non-eligible entry stayed Prepared.
    for recovered_tid in [&tid_ok, &tid_create] {
        assert_eq!(
            store.list_mutation_wal(recovered_tid).expect("wal rec")[0]
                .intent_state,
            WalIntentState::Failed
        );
    }
    for preserved in [
        &tid_nontail,
        &tid_vid,
        &tid_run,
        &tid_miss,
        &tid_create_drifted,
        &tid_direct_scope,
    ] {
        assert_eq!(
            store.list_mutation_wal(preserved).expect("wal")[0].intent_state,
            WalIntentState::Prepared,
            "task {preserved} must stay Prepared"
        );
    }

    // 8. 128 MiB rollback reserve pool reusability after recovery.
    drop(excl);
    let mut big_buf = vec![0x5Au8; 64 * 1024];
    for idx in 0..4_u8 {
        big_buf[0] = idx;
        let f_pool = ws.join(format!("pool_{idx}.bin"));
        fs::write(&f_pool, &big_buf).expect("write pool file");
        let tid_pool =
            TaskId::new(format!("task-pool-reuse-{idx}")).expect("tid");
        let used_before = cas.quota_snapshot().expect("qb").used_rollback_bytes;
        drop(
            exec.begin_prepared_mutation(&tid_pool, &f_pool, None)
                .expect("prep pool"),
        );
        assert_eq!(
            cas.quota_snapshot().expect("qp").used_rollback_bytes,
            used_before + big_buf.len() as u64
        );
        let pool_excl = store
            .try_lock_writer_exclusive()
            .expect("try pool excl")
            .expect("pool excl");
        let pool_rep = exec
            .recover_unmutated_prepared_mutations(&pool_excl)
            .expect("recover pool");
        drop(pool_excl);
        assert_eq!(pool_rep.recovered, 1);
        assert_eq!(
            cas.quota_snapshot().expect("qa").used_rollback_bytes,
            used_before,
            "128 MiB rollback reserve must return cleanly to baseline after each recovery"
        );
    }
    assert_eq!(
        cas.quota_snapshot().expect("qmax").rollback_reserve_bytes,
        DEFAULT_ROLLBACK_RESERVE_BYTES
    );

    // 9. Deterministic races between outside-tx disk hash and inside-tx short write tx:
    //    (a) WAL appended (MAX(wal_seq) changed), (b) active rollback plan opened,
    //    (c) work_queue row transitioned to `running` -> ALL return skipped_raced == 1,
    //    recovered == 0, with zero voucher consumption and zero quota decrement!
    for race_kind in ["append_wal", "open_plan", "mark_running"] {
        let rdir = ScratchDir::new(&format!("step2-race-{race_kind}"));
        let rws = rdir.path("ws");
        fs::create_dir_all(&rws).expect("rws");
        let rdb = rdir.path("runtime.sqlite3");
        let rcas_lock = rdir.path("runtime.sqlite3-cas.lock");
        let rstore = open_db(&rdir.0, &format!("boot-race-{race_kind}"));
        let rcas =
            CasStore::for_workspace(&rws, Arc::clone(&rstore)).expect("rcas");
        let rexec = RollbackExecutor::new(rcas.clone());
        let rf = rws.join("raced.txt");
        fs::write(&rf, b"raced-before-15").expect("seed rf");
        let rtid = TaskId::new(format!("task-race-{race_kind}")).expect("rtid");
        drop(
            rexec
                .begin_prepared_mutation(&rtid, &rf, None)
                .expect("prep raced"),
        );
        if race_kind == "mark_running" {
            rstore
                .with_short_write_tx(|tx| {
                    tx.enqueue_work(&WorkQueueItem {
                        task_id: rtid.clone(),
                        session_id: SessionId::new("sess-race").expect("s"),
                        task_scope_id: None,
                        status: WorkQueueStatus::Queued,
                        priority: 0,
                        assigned_slot: None,
                        payload_json: "{}".to_owned(),
                        created_at_ms: 10,
                        updated_at_ms: 10,
                    })
                })
                .expect("enqueue queued work");
        }

        // Hold SQLite BEGIN IMMEDIATE on a separate raw connection while recoverer
        // runs Phase 1 (reads + outside-tx hash) and parks on Phase 3 (under cas_io_lock).
        let racer_conn = open_audit_sqlite(&rdb);
        enable_v5_writer_fn(&racer_conn);
        racer_conn
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("begin immediate race barrier");

        let rexcl = rstore
            .try_lock_writer_exclusive()
            .expect("try excl")
            .expect("excl");
        let handle = std::thread::spawn(move || {
            let rep = rexec
                .recover_unmutated_prepared_mutations(&rexcl)
                .expect("recover raced");
            drop(rexcl);
            rep
        });

        wait_for_cas_lock_held(&rcas_lock);
        match race_kind {
            "append_wal" => {
                racer_conn
                    .execute(
                        "INSERT INTO mutation_wal (task_id, wal_seq, target_path, before_sha256, after_sha256, intent_state, volume_id, file_id_hex, recorded_at_ms)
                         VALUES (?1, 2, ?2, NULL, NULL, 'prepared', NULL, NULL, 999)",
                        rusqlite::params![rtid.as_str(), rf.to_string_lossy().as_ref()],
                    )
                    .expect("race append wal seq 2");
            }
            "open_plan" => {
                racer_conn
                    .execute(
                        "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms)
                         VALUES ('rb-race-1', ?1, 0, 1, 'planned', NULL, 999)",
                        [rtid.as_str()],
                    )
                    .expect("race open plan");
            }
            "mark_running" => {
                racer_conn
                    .execute(
                        "UPDATE unified_intake SET status='running',assigned_slot=1,updated_at_ms=999,attempt_id='race',lease_until_ms=2000
                         WHERE receipt_id=?1",
                        [rtid.as_str()],
                    )
                    .expect("race mark running");
            }
            _ => {}
        }
        racer_conn.execute_batch("COMMIT;").expect("commit race");
        drop(racer_conn);

        let rep = handle.join().expect("join raced recoverer");
        assert_eq!(
            rep.recovered, 0,
            "race '{race_kind}' must recover 0: {rep:?}"
        );
        assert_eq!(
            rep.skipped_raced, 1,
            "race '{race_kind}' must classify as skipped_raced == 1: {rep:?}"
        );
        assert_eq!(rep.errors, 0);
        assert_eq!(
            rstore.list_mutation_wal(&rtid).expect("wal")[0].intent_state,
            WalIntentState::Prepared,
            "race '{race_kind}' must leave seq=1 Prepared"
        );
        assert_eq!(count_vouchers(&rdb, rtid.as_str()), 1);
        assert_eq!(
            rcas.quota_snapshot().expect("q").used_rollback_bytes,
            15,
            "race '{race_kind}' must consume 0 rollback quota"
        );
        assert_sqlite_healthy(&rdb);
    }

    assert_sqlite_healthy(&dir.path("runtime.sqlite3"));
}

// ---------------------------------------------------------------------------
// Crash Window 3: Step 4 restored target on disk, crashed before Step 5 commit
// ---------------------------------------------------------------------------

#[test]
#[ignore = "child entrypoint for Window 3 crash between Step 4 and Step 5"]
fn pr4c3_child_crash_window3_after_step4() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let ws_a = root.join("ws_a");
    let doc_a = ws_a.join("doc_a.txt");
    let doc_a2 = ws_a.join("doc_a2.txt");
    fs::write(&doc_a2, b"before-ws-a2-16!").expect("seed doc_a2");

    let store = open_db(&root, "child-crash-w3");
    let cas_a = CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("a");
    let exec_a = RollbackExecutor::new(cas_a);
    let tid = TaskId::new("task-crash-w3").expect("tid");

    // 2 committed edits + a bound FreshPassed VerifyReportRecord on doc_a2 (wal_seq = 2).
    let g1 = exec_a
        .begin_prepared_mutation(&tid, &doc_a, None)
        .expect("prep 1");
    atomic_write_durable(&doc_a, b"after-ws-a-edit1").expect("w1");
    g1.commit(ContentDigest::from_bytes(b"after-ws-a-edit1"))
        .expect("c1");

    let g2 = exec_a
        .begin_prepared_mutation(&tid, &doc_a2, None)
        .expect("prep 2");
    let after2 = b"after-ws-a2-edit";
    atomic_write_durable(&doc_a2, after2).expect("w2");
    let after2_digest = ContentDigest::from_bytes(after2);
    g2.commit(after2_digest).expect("c2");

    let run_id = RunId::new("run-w3-verify").expect("run_id");
    store
        .with_short_write_tx(|tx| {
            tx.save_verify_report(
                &VerifyReportRecord {
                    run_id: run_id.clone(),
                    task_id: tid.clone(),
                    artifact_sha256: after2_digest,
                    wal_seq: WalSeq::new(2),
                    outcomes: vec![NamedCheckOutcome {
                        check_name: "content_ok".to_owned(),
                        outcome: CheckOutcome::Pass,
                    }],
                    stale_reason: None,
                },
                1000,
            )
        })
        .expect("persist verify report");

    let excl = store
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl for rollback");
    let plan = exec_a
        .plan_rollback_with_guard(&tid, WalSeq::ZERO, &excl)
        .expect("plan 2-step rollback");
    // Step 2 completes cleanly (seq=2 restored + Step 5 committed); now plan is
    // InProgress at current_wal_seq = 1.
    let step_out = exec_a
        .execute_next_step_with_guard(&plan.plan_id, &excl)
        .expect("step seq=2");
    assert!(matches!(
        step_out,
        flowy_agent_store::RollbackStepOutcome::Stepped {
            disk_mutated: true,
            ..
        }
    ));
    // Replicate exact Step 4 -> Step 5 crash boundary on seq=1: doc_a already
    // restored on disk to `before-ws-a-16!!`, while Step 5 has NOT committed in SQLite.
    atomic_write_durable(&doc_a, b"before-ws-a-16!!").expect("step4 restore");
    atomic_write_durable(&root.join("w3.plan_id"), plan.plan_id.as_bytes())
        .expect("save plan_id");
    atomic_write_durable(&root.join("w3.step4_done"), b"1").expect("barrier");
    wait_for_file(&root.join("never.created"), "killed-before-step5");
}

#[test]
#[ignore = "child entrypoint for Window 3 boot resume + freshness refresh"]
fn pr4c3_child_boot_resume_w3() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let tag = std::env::var(ENV_TAG).expect("tag");
    let ws_a = root.join("ws_a");
    let doc_a = ws_a.join("doc_a.txt");
    let doc_a2 = ws_a.join("doc_a2.txt");
    let plan_id = fs::read_to_string(root.join("w3.plan_id")).expect("plan_id");
    let tid = TaskId::new("task-crash-w3").expect("tid");
    let run_id = RunId::new("run-w3-verify").expect("run_id");

    let store = open_db(&root, &format!("child-boot-w3-{tag}"));
    let excl = store
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl");
    let cas_a = CasStore::open_existing(
        ws_a.join(".flowy").join("cas"),
        Arc::clone(&store),
    )
    .expect("cas_a");
    let exec_a = RollbackExecutor::new(cas_a.clone());

    let outcome = exec_a
        .resume_incomplete_plans_report_with_guard(&excl)
        .expect("resume w3");
    if tag == "first" {
        assert_eq!(outcome.completed.len(), 1);
        assert_eq!(
            outcome.completed[0].files_mutated, 0,
            "Step 4 already restored doc_a on disk; resume must NOT rewrite it"
        );
        assert_eq!(outcome.completed[0].steps_executed, 1);
        assert_eq!(outcome.affected_task_ids().collect::<Vec<_>>(), vec![&tid]);

        // Refresh verify report freshness using live disk digest vs bound report.
        let rec = store
            .get_verify_report(&run_id)
            .expect("get report")
            .expect("report exists");
        let observed =
            ContentDigest::from_bytes(&fs::read(&doc_a2).expect("r"));
        assert_ne!(observed, rec.artifact_sha256);
        let stale = ReportStaleReason::ArtifactModifiedAfterVerify {
            expected: rec.artifact_sha256,
            observed,
        };
        store
            .with_short_write_tx(|tx| {
                tx.mark_verify_report_stale(&run_id, &stale)
            })
            .expect("mark report stale");
    } else {
        assert_eq!(outcome.completed.len(), 0);
    }

    let plan = exec_a.get_plan(&plan_id).expect("q").expect("plan");
    assert_eq!(plan.state, RollbackPlanState::Completed);
    assert_eq!(plan.current_wal_seq, WalSeq::ZERO);
    assert_eq!(fs::read(&doc_a).expect("doc_a"), b"before-ws-a-16!!");
    assert_eq!(fs::read(&doc_a2).expect("doc_a2"), b"before-ws-a2-16!");
    assert!(
        store
            .get_verify_report(&run_id)
            .expect("get")
            .expect("exists")
            .stale_reason
            .is_some(),
        "verify report must be marked Stale after resumed rollback"
    );
    assert_eq!(
        count_vouchers(&root.join("runtime.sqlite3"), tid.as_str()),
        0
    );
    let wal_w3 = store.list_mutation_wal(&tid).expect("wal w3");
    assert_eq!(wal_w3.len(), 2);
    assert!(
        wal_w3
            .iter()
            .all(|e| e.intent_state == WalIntentState::RolledBack),
        "all rolled-back WAL entries must be RolledBack: {wal_w3:?}"
    );
    for before in [
        b"before-ws-a-16!!".as_slice(),
        b"before-ws-a2-16!".as_slice(),
    ] {
        let d = ContentDigest::from_bytes(before);
        assert!(cas_a.get_object(&d).expect("obj").is_none());
        assert!(cas_a.get_root_ref(&d).expect("root").is_none());
    }
    let q_w3 = cas_a.quota_snapshot().expect("q");
    assert_eq!(q_w3.used_rollback_bytes, 16);
    assert_eq!(q_w3.used_regular_bytes, 0);
    drop(excl);
    assert_sqlite_healthy(&root.join("runtime.sqlite3"));
}

#[test]
fn crash_window_3_step4_restored_before_step5_commit_resumes_idempotently_and_refreshes_stale_verify()
 {
    let dir = ScratchDir::new("window3-step4-before-step5");
    let _ = seed_two_workspaces(&dir.0);

    let mut child_a =
        spawn_child("pr4c3_child_crash_window3_after_step4", &dir.0, "kill");
    wait_for_file(&dir.path("w3.step4_done"), "w3.step4_done");
    let mut proc_a = child_a.0.take().expect("proc_a");
    proc_a.kill().expect("kill");
    let _ = proc_a.wait().expect("wait");

    let mut boot1 = spawn_child("pr4c3_child_boot_resume_w3", &dir.0, "first");
    assert!(boot1.0.take().expect("b1").wait().expect("w1").success());

    let mut boot2 = spawn_child("pr4c3_child_boot_resume_w3", &dir.0, "second");
    assert!(boot2.0.take().expect("b2").wait().expect("w2").success());
}

// ---------------------------------------------------------------------------
// Crash Window 4: Step 5 committed in SQLite, crashed before post-commit unlink
// ---------------------------------------------------------------------------

#[test]
#[ignore = "child entrypoint for Window 4 crash after Step 5 commit before unlink"]
fn pr4c3_child_crash_window4_post_step5_before_unlink() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let ws_a = root.join("ws_a");
    let doc_a = ws_a.join("doc_a.txt");
    let before_bytes = b"before-ws-a-16!!";
    let before_hex = ContentDigest::from_bytes(before_bytes).to_hex();

    let store = open_db(&root, "child-crash-w4");
    let cas_a = CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("a");
    let exec_a = RollbackExecutor::new(cas_a);
    let tid = TaskId::new("task-crash-w4").expect("tid");

    let g = exec_a
        .begin_prepared_mutation(&tid, &doc_a, None)
        .expect("prep w4");
    atomic_write_durable(&doc_a, b"after-ws-a-w4!!!").expect("write w4");
    g.commit(ContentDigest::from_bytes(b"after-ws-a-w4!!!"))
        .expect("commit w4");

    let blob_path = ws_a.join(".flowy").join("cas").join(&before_hex);
    assert!(flowy_core::fs::exists(&blob_path).expect("blob exists"));
    // Hold an open read handle on Windows so post-commit vacate/unlink naturally
    // fails while Step 5 commits cleanly in SQLite; on Unix re-materialize the
    // exact read-only blob if rename/unlink succeeded before our simulated kill.
    let _hold_read = File::open(&blob_path).expect("hold read handle");
    let plan = exec_a.plan_rollback(&tid, WalSeq::ZERO).expect("plan w4");
    let rb = exec_a.execute_plan(&plan.plan_id).expect("exec w4");
    assert_eq!(rb.plan.state, RollbackPlanState::Completed);
    if !flowy_core::fs::exists(&blob_path).expect("check blob") {
        fs::write(&blob_path, before_bytes).expect("preserve un-unlinked blob");
        let mut perms = fs::metadata(&blob_path).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&blob_path, perms).expect("readonly");
    }
    atomic_write_durable(&root.join("w4.plan_id"), plan.plan_id.as_bytes())
        .expect("save plan_id");
    atomic_write_durable(&root.join("w4.post_step5"), b"1").expect("barrier");
    wait_for_file(&root.join("never.created"), "killed-before-unlink");
}

#[test]
#[ignore = "child entrypoint for Window 4 reboot, orphan record, republish & release"]
fn pr4c3_child_window4_reboot_republish_release() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let tag = std::env::var(ENV_TAG).expect("tag");
    let ws_a = root.join("ws_a");
    let ws_b = root.join("ws_b");
    let doc_a = ws_a.join("doc_a.txt");
    let doc_b = ws_b.join("doc_b.txt");
    let before_bytes = b"before-ws-a-16!!";
    let before_digest = ContentDigest::from_bytes(before_bytes);
    let blob_path =
        ws_a.join(".flowy").join("cas").join(before_digest.to_hex());
    let plan_id = fs::read_to_string(root.join("w4.plan_id")).expect("plan");
    let tid_orig = TaskId::new("task-crash-w4").expect("tid");

    let store = open_db(&root, &format!("child-boot-w4-{tag}"));
    let excl = store
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl");
    let cas_a = CasStore::open_existing(
        ws_a.join(".flowy").join("cas"),
        Arc::clone(&store),
    )
    .expect("cas_a");
    let exec_a = RollbackExecutor::new(cas_a.clone());

    if tag == "republish_and_release" {
        // 1. Ledger is already settled: Completed plan, RolledBack WAL, 0 vouchers,
        // 0 cas_object_roots/cas_objects for `before_digest`, 0 rollback quota for ws_a.
        assert_eq!(
            exec_a.get_plan(&plan_id).expect("q").expect("plan").state,
            RollbackPlanState::Completed
        );
        assert_eq!(
            store.list_mutation_wal(&tid_orig).expect("wal")[0].intent_state,
            WalIntentState::RolledBack
        );
        assert_eq!(
            count_vouchers(&root.join("runtime.sqlite3"), tid_orig.as_str()),
            0
        );
        assert!(cas_a.get_object(&before_digest).expect("obj").is_none());
        assert!(cas_a.get_root_ref(&before_digest).expect("root").is_none());
        assert_eq!(cas_a.quota_snapshot().expect("q").used_rollback_bytes, 16);

        // 2. Metadata-only GC does NOT blindly delete unowned orphan blob on disk
        // (honestly recording ledger-settled vs disk-orphan boundary per PR-4C-3 §4).
        let gc = CasStore::collect_garbage_across_roots(
            &store,
            &[
                ws_a.join(".flowy").join("cas"),
                ws_b.join(".flowy").join("cas"),
            ],
            0,
        )
        .expect("gc");
        assert_eq!(gc.unreferenced_reclaimed, 0);
        assert!(
            flowy_core::fs::exists(&blob_path).expect("check orphan"),
            "metadata-only GC preserves unowned post-Step-5 orphan blob safely until republish"
        );
        drop(excl);

        // 3. Republishing the exact same digest safely reuses the healthy orphan blob
        // and subsequently releasing it removes the blob and settles quota cleanly.
        let tid_repub = TaskId::new("task-w4-republish").expect("tid_repub");
        let g = exec_a
            .begin_prepared_mutation(&tid_repub, &doc_a, None)
            .expect("republish same digest");
        assert!(flowy_core::fs::exists(&blob_path).expect("check republished"));
        assert_eq!(
            cas_a
                .get_object(&before_digest)
                .expect("obj")
                .expect("republished")
                .ref_count,
            1
        );
        assert_eq!(cas_a.quota_snapshot().expect("q2").used_rollback_bytes, 32);
        // Cleanly abort unmutated republish -> vacates and unlinks the reused blob!
        g.abort().expect("release republished pin");
        assert!(
            cas_a
                .get_object(&before_digest)
                .expect("obj gone")
                .is_none()
        );
        assert!(
            !flowy_core::fs::exists(&blob_path).expect("check unlinked"),
            "releasing republished pin must cleanly unlink the previously orphaned blob"
        );
        assert_eq!(cas_a.quota_snapshot().expect("q3").used_rollback_bytes, 16);
    } else {
        // Reboot #2 idempotency check.
        assert_eq!(
            exec_a
                .resume_incomplete_plans_report_with_guard(&excl)
                .expect("resume")
                .completed
                .len(),
            0
        );
        assert_eq!(
            exec_a
                .recover_unmutated_prepared_mutations(&excl)
                .expect("recover")
                .recovered,
            0
        );
        assert_eq!(cas_a.quota_snapshot().expect("q4").used_rollback_bytes, 16);
        assert_eq!(fs::read(&doc_a).expect("doc_a"), before_bytes);
        assert_eq!(fs::read(&doc_b).expect("doc_b"), b"after-ws-b-live!");
        assert!(!flowy_core::fs::exists(&blob_path).expect("check gone"));
        drop(excl);
    }
    assert_sqlite_healthy(&root.join("runtime.sqlite3"));
}

#[test]
fn crash_window_4_step5_committed_before_unlink_republish_and_re_release_safe()
{
    let dir = ScratchDir::new("window4-step5-before-unlink");
    let _ = seed_two_workspaces(&dir.0);

    let mut child_a = spawn_child(
        "pr4c3_child_crash_window4_post_step5_before_unlink",
        &dir.0,
        "kill",
    );
    wait_for_file(&dir.path("w4.post_step5"), "w4.post_step5");
    let mut proc_a = child_a.0.take().expect("proc_a");
    proc_a.kill().expect("kill");
    let _ = proc_a.wait().expect("wait");

    let mut boot1 = spawn_child(
        "pr4c3_child_window4_reboot_republish_release",
        &dir.0,
        "republish_and_release",
    );
    assert!(boot1.0.take().expect("b1").wait().expect("w1").success());

    let mut boot2 = spawn_child(
        "pr4c3_child_window4_reboot_republish_release",
        &dir.0,
        "reboot_idempotent",
    );
    assert!(boot2.0.take().expect("b2").wait().expect("w2").success());
}

#[test]
fn closure_regressions_exclusive_undo_newfile_failed_tail_and_vid_swap() {
    let dir = ScratchDir::new("closure-f1-f2-f3-f8");
    let ws = dir.path("ws");
    fs::create_dir_all(&ws).expect("create ws");
    let store1 = open_db(&dir.0, "closure-s1");
    let store2 = open_db(&dir.0, "closure-s2");
    let cas1 = CasStore::for_workspace(&ws, Arc::clone(&store1)).expect("cas1");
    let cas2 = CasStore::for_workspace(&ws, Arc::clone(&store2)).expect("cas2");
    let exec1 = RollbackExecutor::new(cas1.clone());
    let exec2 = RollbackExecutor::new(cas2);

    // F2 + F6: concurrent undo MUST reject while live writer holds PreparedMutationGuard
    // AND while peer holds WriterExclusiveGuard.
    let doc_lock = ws.join("lock.txt");
    fs::write(&doc_lock, b"v0-live-protected").expect("seed lock");
    let tid_lock = TaskId::new("task-closure-lock").expect("tid");
    let g_live = exec1
        .begin_prepared_mutation(&tid_lock, &doc_lock, None)
        .expect("begin live");
    let backup_sha = g_live.entry().before_sha256.expect("before sha");
    assert!(
        exec2.plan_rollback(&tid_lock, WalSeq::ZERO).is_err(),
        "undo MUST reject while a live writer holds WriterSharedGuard"
    );
    atomic_write_durable(&doc_lock, b"v1-live-written").expect("write v1");
    g_live
        .commit(ContentDigest::from_bytes(b"v1-live-written"))
        .expect("live writer commit must succeed");
    assert!(cas1.verify_object(&backup_sha).is_ok());

    let excl = store1
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("acquire excl");
    assert!(
        exec2.plan_rollback(&tid_lock, WalSeq::ZERO).is_err(),
        "plan_rollback MUST NOT bypass held WriterExclusiveGuard"
    );
    drop(excl);

    // F1: unmutated new-file Prepared crash recovers to Failed so later user file survives Undo.
    let doc_a = ws.join("a.txt");
    let doc_b = ws.join("b.txt");
    fs::write(&doc_a, b"a0").expect("seed a");
    let tid_nf = TaskId::new("task-closure-newfile").expect("tid nf");
    let ga = exec1
        .begin_prepared_mutation(&tid_nf, &doc_a, None)
        .expect("prep a");
    atomic_write_durable(&doc_a, b"a1").expect("write a1");
    ga.commit(ContentDigest::from_bytes(b"a1"))
        .expect("commit a");
    let gb = exec1
        .begin_prepared_mutation(&tid_nf, &doc_b, None)
        .expect("prep new b");
    drop(gb);
    let excl = store1
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl nf");
    assert_eq!(
        exec1
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover nf")
            .recovered,
        1
    );
    drop(excl);
    fs::write(&doc_b, b"user-created-b").expect("user creates b");
    let plan_nf = exec1.plan_rollback(&tid_nf, WalSeq::ZERO).expect("plan nf");
    exec1.execute_plan(&plan_nf.plan_id).expect("exec nf");
    assert_eq!(fs::read(&doc_a).expect("read a"), b"a0");
    assert_eq!(fs::read(&doc_b).expect("read b"), b"user-created-b");

    // F3: boot-recovered Failed tail later edited by user MUST NOT block Undo of earlier Committed file.
    let doc_c = ws.join("c.txt");
    let doc_d = ws.join("d.txt");
    fs::write(&doc_c, b"c0").expect("seed c");
    fs::write(&doc_d, b"d0").expect("seed d");
    let tid_ft = TaskId::new("task-closure-failed-tail").expect("tid ft");
    let gc = exec1
        .begin_prepared_mutation(&tid_ft, &doc_c, None)
        .expect("prep c");
    atomic_write_durable(&doc_c, b"c1").expect("write c1");
    gc.commit(ContentDigest::from_bytes(b"c1"))
        .expect("commit c");
    let gd = exec1
        .begin_prepared_mutation(&tid_ft, &doc_d, None)
        .expect("prep d");
    drop(gd);
    let excl = store1
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl ft");
    assert_eq!(
        exec1
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover ft")
            .recovered,
        1
    );
    drop(excl);
    fs::write(&doc_d, b"user-edited-d").expect("user edits d");
    let plan_ft = exec1.plan_rollback(&tid_ft, WalSeq::ZERO).expect("plan ft");
    exec1.execute_plan(&plan_ft.plan_id).expect("exec ft");
    assert_eq!(fs::read(&doc_c).expect("read c"), b"c0");
    assert_eq!(fs::read(&doc_d).expect("read d"), b"user-edited-d");

    // F8: identical-bytes VolumeFileId replacement rejected by BOTH guard.abort() AND NULL-vid recoverer.
    let doc_v1 = ws.join("vid1.txt");
    let doc_v2 = ws.join("vid2.txt");
    fs::write(&doc_v1, b"identical-bytes").expect("seed v1");
    fs::write(&doc_v2, b"identical-bytes").expect("seed v2");
    let tid_v1 = TaskId::new("task-closure-vid-abort").expect("tid v1");
    let gv1 = exec1
        .begin_prepared_mutation(&tid_v1, &doc_v1, None)
        .expect("prep v1");
    let orig_vid = gv1.entry().volume_file_id.expect("orig vid");
    let rep1 = ws.join("rep1.tmp");
    fs::write(&rep1, b"identical-bytes").expect("write rep1");
    fs::rename(&doc_v1, ws.join("aside1.keep")).expect("move v1 aside");
    fs::rename(&rep1, &doc_v1).expect("swap rep1");
    assert_ne!(
        probe_regular_file_identity(&doc_v1)
            .expect("probe")
            .expect("new vid"),
        orig_vid
    );
    assert!(
        gv1.abort().is_err(),
        "guard.abort() MUST reject identical-bytes VolumeFileId replacement"
    );

    let tid_v2 = TaskId::new("task-closure-vid-null").expect("tid v2");
    let gv2 = exec1
        .begin_prepared_mutation(&tid_v2, &doc_v2, None)
        .expect("prep v2");
    drop(gv2);
    {
        let raw = open_audit_sqlite(&dir.path("runtime.sqlite3"));
        enable_v5_writer_fn(&raw);
        raw.execute(
            "UPDATE mutation_wal SET volume_id = NULL, file_id_hex = NULL WHERE task_id = ?1",
            [tid_v2.as_str()],
        )
        .expect("null vid");
    }
    let excl = store1
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl v2");
    let rec_v2 = exec1
        .recover_unmutated_prepared_mutations(&excl)
        .expect("recover v2");
    drop(excl);
    assert_eq!(
        rec_v2.recovered, 0,
        "NULL volume_file_id existing-file Prepared row MUST fail closed"
    );

    // Cross-PR Bridge #1: live `.rb-journal/` step journal MUST block boot Prepared recovery fail-closed.
    let doc_j = ws.join("journal_guarded.txt");
    fs::write(&doc_j, b"journal-v0").expect("seed journal doc");
    let tid_j = TaskId::new("task-closure-rb-journal").expect("tid j");
    let gj = exec1
        .begin_prepared_mutation(&tid_j, &doc_j, None)
        .expect("prep j");
    let seq_j = gj.entry().wal_seq;
    drop(gj);
    let journal_dir = ws.join(".flowy").join("cas").join(".rb-journal");
    fs::create_dir_all(&journal_dir).expect("create .rb-journal");
    let journal_key = ContentDigest::from_bytes(
        format!("{}\0{}", tid_j.as_str(), seq_j.as_u64()).as_bytes(),
    )
    .to_hex();
    let journal_path = journal_dir.join(format!("{journal_key}.json"));
    fs::write(&journal_path, b"{\"phase\":\"Detaching\"}")
        .expect("seed live step journal");
    let excl = store1
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl j");
    let rec_j = exec1
        .recover_unmutated_prepared_mutations(&excl)
        .expect("recover under live journal");
    assert_eq!(rec_j.recovered, 0);
    assert!(
        rec_j.skipped_non_tail_or_busy >= 1,
        "live .rb-journal/ must block recover_unmutated_prepared_mutations fail-closed: {rec_j:?}"
    );
    fs::remove_file(&journal_path).expect("remove synthetic journal");
    let rec_j_after = exec1
        .recover_unmutated_prepared_mutations(&excl)
        .expect("recover after journal removed");
    drop(excl);
    assert_eq!(
        rec_j_after.recovered, 1,
        "unmutated Prepared tail must recover once live .rb-journal/ clears"
    );
}

#[test]
fn closure_regressions_nonstandard_coalesced_demotion_and_zero_wal_scope() {
    let dir = ScratchDir::new("closure-f9-f10-f11");
    let ws_a = dir.path("ws_a");
    let ws_b = dir.path("ws_b");
    let custom_cas = dir.path("custom_cas");
    fs::create_dir_all(&ws_a).expect("ws_a");
    fs::create_dir_all(&ws_b).expect("ws_b");

    // F9: non-standard CasStore::open pre-validates coalesced tails BEFORE mutating disk.
    let store = open_db(&dir.0, "closure-f9");
    let cas_custom =
        CasStore::open(custom_cas, Arc::clone(&store)).expect("custom cas");
    let exec_custom = RollbackExecutor::new(cas_custom);
    let f_tail = ws_a.join("unvouchered_tail.txt");
    let f_over = ws_a.join("overwritten.txt");
    fs::write(&f_tail, b"t1").expect("seed t1");
    fs::write(&f_over, b"b1").expect("seed b1");
    let tid_f9 = TaskId::new("task-closure-f9").expect("tid f9");
    let g1 = exec_custom
        .begin_prepared_mutation(&tid_f9, &f_tail, None)
        .expect("prep tail");
    g1.abort().expect("abort tail consuming voucher");
    let g2 = exec_custom
        .begin_prepared_mutation(&tid_f9, &f_over, None)
        .expect("prep over");
    atomic_write_durable(&f_over, b"b2").expect("write b2");
    g2.commit(ContentDigest::from_bytes(b"b2"))
        .expect("commit b2");
    let plan_f9 = exec_custom
        .plan_rollback(&tid_f9, WalSeq::ZERO)
        .expect("plan f9");
    // Corrupt seq=1 after planning into an unvouchered non-settled tail to exercise F9 pre-validation.
    {
        let raw = open_audit_sqlite(&dir.path("runtime.sqlite3"));
        enable_v5_writer_fn(&raw);
        raw.execute(
            "UPDATE mutation_wal SET intent_state = 'committed' WHERE task_id = ?1 AND wal_seq = 1",
            [tid_f9.as_str()],
        )
        .expect("corrupt unvouchered tail");
    }
    assert!(
        exec_custom.execute_plan(&plan_f9.plan_id).is_err(),
        "unvouchered Committed tail on non-standard CAS must fail closed before mutating disk"
    );
    assert_eq!(
        fs::read(&f_over).expect("read f_over"),
        b"b2",
        "disk MUST remain untouched when coalesced-tail pre-validation rejects"
    );
    let seq2 = store
        .list_mutation_wal(&tid_f9)
        .expect("list wal")
        .into_iter()
        .find(|e| e.wal_seq == WalSeq::new(2))
        .expect("seq2");
    assert_eq!(seq2.intent_state, WalIntentState::Committed);

    // F11: 0-WAL plan_rollback MUST enforce task_scopes ownership across workspaces.
    let tid_b = TaskId::new("task-owned-by-b").expect("tid b");
    store
        .with_short_write_tx(|tx| {
            tx.register_task_scope(&TaskScopeRecord {
                scope_id: TaskScopeId::new("scope-owned-b").expect("sid"),
                task_id: tid_b.clone(),
                resource_kind: TaskResourceKind::Fs,
                root_locator: ws_b.to_string_lossy().into_owned(),
                members_json: "[]".to_owned(),
                created_at_ms: 100,
            })
        })
        .expect("register scope b");
    let cas_a =
        CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("cas a");
    let exec_a = RollbackExecutor::new(cas_a.clone());
    assert!(
        exec_a.plan_rollback(&tid_b, WalSeq::ZERO).is_err(),
        "cross-workspace 0-WAL plan_rollback must be rejected by task_scopes"
    );
    drop((exec_a, exec_custom, cas_a, store));

    // F10: Regular -> RollbackPinned demotes back to Regular when rollback pins reach 0.
    let dir_q = ScratchDir::new("closure-f10-quota");
    let qa = dir_q.path("qa");
    let qb = dir_q.path("qb");
    fs::create_dir_all(&qa).expect("qa");
    fs::create_dir_all(&qb).expect("qb");
    let store_q = open_db(&dir_q.0, "closure-f10");
    {
        let raw = open_audit_sqlite(&dir_q.path("runtime.sqlite3"));
        enable_v5_writer_fn(&raw);
        raw.execute(
            "UPDATE quota_ledger SET total_limit_bytes = 262144, rollback_reserve_bytes = 65536 WHERE ledger_id = 1",
            [],
        )
        .expect("shrink quota");
    }
    let cas_qa =
        CasStore::for_workspace(&qa, Arc::clone(&store_q)).expect("cas qa");
    let cas_qb =
        CasStore::for_workspace(&qb, Arc::clone(&store_q)).expect("cas qb");
    let payload = vec![b'Z'; 65536];
    let _reg = cas_qa
        .store_bytes(&payload, QuotaReservationKind::Regular)
        .expect("store regular");
    let doc_qb = qb.join("doc.bin");
    fs::write(&doc_qb, &payload).expect("seed qb");
    let exec_qb = RollbackExecutor::new(cas_qb.clone());
    let g_crash = exec_qb
        .begin_prepared_mutation(
            &TaskId::new("task-f10-1").expect("t1"),
            &doc_qb,
            None,
        )
        .expect("prep crash");
    drop(g_crash);
    let excl = store_q
        .try_lock_writer_exclusive()
        .expect("try excl")
        .expect("excl f10");
    assert_eq!(
        exec_qb
            .recover_unmutated_prepared_mutations(&excl)
            .expect("recover f10")
            .recovered,
        1
    );
    drop(excl);
    let snap = cas_qb.quota_snapshot().expect("snap");
    assert_eq!(snap.used_rollback_bytes, 0);
    assert_eq!(snap.used_regular_bytes, 65536);
    let tiny = qb.join("tiny.txt");
    fs::write(&tiny, b"hello").expect("tiny");
    let g_next = exec_qb
        .begin_prepared_mutation(
            &TaskId::new("task-f10-2").expect("t2"),
            &tiny,
            None,
        )
        .expect("rollback reserve must be usable after demotion");
    g_next.abort().expect("abort tiny");
}
