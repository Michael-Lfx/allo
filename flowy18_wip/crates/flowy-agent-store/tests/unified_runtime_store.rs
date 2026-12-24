//! Integration tests for PR1 unified SQLite runtime store (搂5.1 & 搂5.2):
//! error propagation, zero-side-effect probing, unique execution authority
//! (same-process, path aliases, dual-process race, clean exit vs OS kill),
//! Schema v8 unified intake short transactions, stop scope & recovery,
//! v7->v8 migration & interrupted rollback, disk-full, and lock contention.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use flowy_agent_store::{
    AcceptOutcome, AssignmentDraft, AssignmentOutcome, AssignmentPhase,
    AttemptId, BootId, CURRENT_SCHEMA_VERSION, ContentDigest,
    ExternalOpIntentDraft, ExternalOpReconciliationProof,
    ExternalOpSettleRequest, ExternalOpState, HostExecutionLease,
    HostExecutionState, HostImmutableConfig, IntakeClaimOutcome,
    IntakeClaimRequest, IntakeDraft, IntakeKind, IntakeLeaseRenewRequest,
    IntakeSettleRequest, IntakeStatus, OperationKey, ReceiptId,
    RouterTaskDraft, RouterTaskScope, RuntimeStore, SessionId, StoreError,
    StoreOpenMode, StorePathProbe, TaskId, WorkQueueItem, WorkQueueStatus,
    WorkSlotId, probe_store_path,
};
use flowy_core::persistence::{atomic_write_durable, windows_extended_path};
use rusqlite::{Connection, OpenFlags};

const ENV_ROOT: &str = "FLOWY_PR1_TEST_ROOT";
const ENV_CHILD_ID: &str = "FLOWY_PR1_TEST_CHILD_ID";

struct ScratchDir(PathBuf);

#[expect(
    clippy::expect_used,
    reason = "integration test temp directory helper"
)]
impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-r10-pr1-store-{tag}-{}-{}",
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

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn open_raw_sqlite(db_path: &Path) -> Connection {
    let os_path = windows_extended_path(db_path);
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture normalizes path via windows_extended_path"
    )]
    Connection::open(os_path).expect("open raw sqlite")
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn spawn_child(test_name: &str, root: &Path, child_id: &str) -> ChildGuard {
    let child = Command::new(std::env::current_exe().expect("current_exe"))
        .args(["--exact", test_name, "--ignored", "--nocapture"])
        .env(ENV_ROOT, root)
        .env(ENV_CHILD_ID, child_id)
        .spawn()
        .expect("spawn child test binary");
    assert_ne!(child.id(), std::process::id());
    ChildGuard(Some(child))
}

#[expect(clippy::expect_used, reason = "integration test barrier helper")]
fn wait_for_file(path: &Path, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !flowy_core::fs::exists(path).expect("poll barrier file") {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for barrier '{label}' at {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn sample_draft(
    receipt: &str,
    kind: IntakeKind,
    scope: &str,
    req_key: &str,
    body: &str,
    now_ms: i64,
) -> IntakeDraft {
    IntakeDraft {
        receipt_id: ReceiptId::new(receipt).expect("receipt id"),
        kind,
        root_session_id: "root-main".to_owned(),
        scope_key: scope.to_owned(),
        request_key: req_key.to_owned(),
        payload_body: body.to_owned(),
        board_task_id: None,
        assignment_id: None,
        operation_key: None,
        goal_rev: 1,
        priority: 0,
        session_id: None,
        initial_status: IntakeStatus::Queued,
        available_at_ms: now_ms,
        now_ms,
    }
}

// =========================================================================
// Turned-green baseline counterexample
// =========================================================================

#[test]
fn pr1_counterexample_wal_full_and_schema_v8_baseline() {
    let dir = ScratchDir::new("wal-full-v8");
    let db = dir.path("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("open runtime store");
    let pragmas = store.verify_runtime_pragmas().expect("verify pragmas");
    assert_eq!(pragmas.journal_mode, "wal");
    assert_eq!(
        pragmas.synchronous, 2,
        "PRAGMA synchronous must be FULL (2)"
    );
    assert!(pragmas.foreign_keys);
    assert_eq!(pragmas.mmap_size, 0);
    assert_eq!(CURRENT_SCHEMA_VERSION, 9);
    assert_eq!(store.schema_metadata().current_version, 9);
}

// =========================================================================
// 搂5.1.1 Error propagation & zero-side-effect open probe
// =========================================================================

#[test]
fn open_probe_distinguishes_all_six_path_conditions_without_silent_recreate() {
    // 1. Clean first-init: open_existing returns Ok(None) and creates ZERO files.
    let dir = ScratchDir::new("probe-6-states");
    let db = dir.path("nested/runtime.sqlite");
    assert_eq!(
        probe_store_path(&db, StoreOpenMode::OpenExistingOnly).expect("probe"),
        StorePathProbe::FirstInit
    );
    assert!(
        RuntimeStore::open_existing(
            &db,
            BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("open_existing on clean path")
        .is_none()
    );
    assert!(
        !flowy_core::fs::exists(dir.path("nested")).unwrap_or(false),
        "open_existing must not mkdir"
    );

    // 2. Healthy DB created by open() and reopened by open_existing() & after_init().
    let created = RuntimeStore::open(
        &db,
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("first open");
    assert_eq!(
        created
            .verify_runtime_pragmas()
            .expect("pragmas")
            .synchronous,
        2
    );
    drop(created);
    let reopened = RuntimeStore::open_existing(
        &db,
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect("open_existing")
    .expect("healthy existing store");
    assert_eq!(
        reopened
            .verify_runtime_pragmas()
            .expect("pragmas")
            .synchronous,
        2
    );
    drop(reopened);

    // 3. Unexpected missing after init (explicit mode + orphan -wal sidecar).
    let missing_after = dir.path("gone/runtime.sqlite");
    assert!(matches!(
        RuntimeStore::open_existing_after_init(
            &missing_after,
            BootId::generate(),
            HostImmutableConfig::default(),
        ),
        Err(StoreError::UnexpectedMissingDatabase { .. })
    ));
    assert!(!flowy_core::fs::exists(&missing_after).unwrap_or(false));

    let orphan_db = dir.path("orphan/runtime.sqlite");
    fs::create_dir_all(orphan_db.parent().expect("parent")).expect("mkdir");
    fs::write(dir.path("orphan/runtime.sqlite-wal"), b"stale-wal-bytes")
        .expect("seed orphan wal");
    assert!(matches!(
        RuntimeStore::open(
            &orphan_db,
            BootId::generate(),
            HostImmutableConfig::default(),
        ),
        Err(StoreError::UnexpectedMissingDatabase { .. })
    ));
    assert!(
        !flowy_core::fs::exists(&orphan_db).unwrap_or(false),
        "must never silently recreate beside orphan wal"
    );

    // 4. Corrupt DB: bad header magic, truncated, directory-at-path, mid-file page corruption.
    let bad_magic = dir.path("corrupt-magic.sqlite");
    let garbage = b"CORRUPT-HEADER-NOT-SQLITE-BYTES-0123456789".repeat(4);
    fs::write(&bad_magic, &garbage).expect("write garbage");
    assert!(matches!(
        RuntimeStore::open(
            &bad_magic,
            BootId::generate(),
            HostImmutableConfig::default(),
        ),
        Err(StoreError::CorruptDatabase { .. })
    ));
    assert_eq!(
        fs::read(&bad_magic).expect("read back"),
        garbage,
        "corrupt file bytes must remain untouched"
    );

    let truncated = dir.path("truncated.sqlite");
    fs::write(&truncated, b"SQLite format 3\0short").expect("write short");
    assert!(matches!(
        RuntimeStore::open_existing(
            &truncated,
            BootId::generate(),
            HostImmutableConfig::default(),
        ),
        Err(StoreError::CorruptDatabase { .. })
    ));

    let dir_as_db = dir.path("dir-as-db.sqlite");
    fs::create_dir_all(&dir_as_db).expect("mkdir as db");
    assert!(matches!(
        RuntimeStore::open(
            &dir_as_db,
            BootId::generate(),
            HostImmutableConfig::default(),
        ),
        Err(StoreError::CorruptDatabase { .. })
    ));

    // Mid-file B-tree page corruption (valid 100-byte header, corrupted page 2).
    let mid_corrupt = dir.path("mid-corrupt.sqlite");
    {
        let s = RuntimeStore::open(
            &mid_corrupt,
            BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("seed healthy db");
        let (lease, _) = s.acquire_execution_authority().expect("lease");
        for i in 0..40 {
            s.accept_intake(
                &lease,
                &sample_draft(
                    &format!("receipt-seed-{i}"),
                    IntakeKind::UserInput,
                    "scope-corrupt",
                    &format!("req-{i}"),
                    &"x".repeat(512),
                    100 + i,
                ),
            )
            .expect("seed row");
        }
        lease.mark_clean_exit(&s).expect("clean exit");
    }
    let mut raw = fs::read(&mid_corrupt).expect("read db bytes");
    assert!(raw.len() >= 8192, "db must span multiple pages");
    for byte in &mut raw[4096..8192] {
        *byte ^= 0xFF;
    }
    fs::write(&mid_corrupt, &raw).expect("corrupt page 2");
    assert!(matches!(
        RuntimeStore::open_existing(
            &mid_corrupt,
            BootId::generate(),
            HostImmutableConfig::default(),
        ),
        Err(StoreError::CorruptDatabase { .. })
    ));

    // 5. Indeterminate existence (empty path).
    assert!(matches!(
        probe_store_path(Path::new(""), StoreOpenMode::OpenExistingOnly),
        Err(StoreError::ExistenceIndeterminate { .. })
    ));
}

#[test]
fn permission_denied_directory_fails_closed_without_creating_db() {
    let dir = ScratchDir::new("perm-denied");
    let locked_dir = dir.path("locked");
    fs::create_dir_all(&locked_dir).expect("mkdir locked");

    struct AclRestore(PathBuf);
    impl Drop for AclRestore {
        fn drop(&mut self) {
            #[cfg(windows)]
            {
                let _ = Command::new("icacls")
                    .arg(&self.0)
                    .args(["/remove:d", "Everyone"])
                    .output();
                let _ = Command::new("icacls")
                    .arg(&self.0)
                    .args(["/grant", "Everyone:(OI)(CI)F"])
                    .output();
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(
                    &self.0,
                    fs::Permissions::from_mode(0o700),
                );
            }
        }
    }

    let restore = AclRestore(locked_dir.clone());
    #[cfg(windows)]
    {
        let status = Command::new("icacls")
            .arg(&locked_dir)
            .args(["/deny", "Everyone:(OI)(CI)(R,W,RD,WD,AD,X)"])
            .output()
            .expect("run icacls");
        assert!(status.status.success(), "icacls deny failed: {status:?}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
    }

    let db = locked_dir.join("runtime.sqlite");
    let err_open = RuntimeStore::open(
        &db,
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect_err("permission denied must fail open");
    assert!(
        matches!(err_open, StoreError::PermissionDenied { .. }),
        "expected PermissionDenied, got {err_open:?}"
    );
    let err_existing = RuntimeStore::open_existing(
        &db,
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .expect_err("permission denied must fail open_existing");
    assert!(
        matches!(err_existing, StoreError::PermissionDenied { .. }),
        "expected PermissionDenied, got {err_existing:?}"
    );
    drop(restore);
    assert!(
        !flowy_core::fs::exists(&db).unwrap_or(false),
        "failed permission-denied open must not create runtime.sqlite"
    );
}

// =========================================================================
// 搂5.1.2 Unique execution authority (same-process, aliases, dual-process, crash-kill)
// =========================================================================

#[test]
fn execution_authority_excludes_same_process_dual_handles_and_path_aliases() {
    let dir = ScratchDir::new("exec-alias");
    let sub = dir.path("sub");
    fs::create_dir_all(&sub).expect("mkdir sub");
    let db = dir.path("runtime.sqlite");

    let store1 = RuntimeStore::open(
        &db,
        BootId::new("boot-host-1").expect("boot1"),
        HostImmutableConfig::default(),
    )
    .expect("open store1");
    let (lease1, report1) = store1
        .acquire_execution_authority()
        .expect("host 1 acquires authority");
    assert!(!report1.unclean_prev_host);
    assert_eq!(report1.host_epoch, 1);

    // Same-process second store handle on identical path must be rejected.
    let store2 = RuntimeStore::open(
        &db,
        BootId::new("boot-host-2").expect("boot2"),
        HostImmutableConfig::default(),
    )
    .expect("open store2");
    assert!(matches!(
        store2.acquire_execution_authority(),
        Err(StoreError::HostExecutionLockHeld { .. })
    ));

    // Path aliases (dotdot relative, forward slashes, Windows case alias, verbatim prefix)
    // must all resolve to the same physical lock and be rejected.
    let dotdot_alias = sub.join("..").join("runtime.sqlite");
    assert!(matches!(
        HostExecutionLease::acquire_for_db(
            &dotdot_alias,
            BootId::new("boot-dotdot").expect("boot"),
        ),
        Err(StoreError::HostExecutionLockHeld { .. })
    ));

    let forward_alias = PathBuf::from(db.to_string_lossy().replace('\\', "/"));
    assert!(matches!(
        HostExecutionLease::acquire_for_db(
            &forward_alias,
            BootId::new("boot-slash").expect("boot"),
        ),
        Err(StoreError::HostExecutionLockHeld { .. })
    ));

    #[cfg(windows)]
    {
        let upper_alias =
            PathBuf::from(db.to_string_lossy().to_ascii_uppercase());
        assert!(matches!(
            HostExecutionLease::acquire_for_db(
                &upper_alias,
                BootId::new("boot-upper").expect("boot"),
            ),
            Err(StoreError::HostExecutionLockHeld { .. })
        ));
        let verbatim_alias = windows_extended_path(&db);
        assert!(matches!(
            HostExecutionLease::acquire_for_db(
                &verbatim_alias,
                BootId::new("boot-verbatim").expect("boot"),
            ),
            Err(StoreError::HostExecutionLockHeld { .. })
        ));
    }

    // Foreign lease cannot mutate store2 (both store denial + 0 simulated side effects).
    let mut side_effects = 0_usize;
    let ok_admit = store1.accept_intake(
        &lease1,
        &sample_draft(
            "receipt-holder-1",
            IntakeKind::UserInput,
            "scope-auth",
            "req-1",
            "holder payload",
            1_000,
        ),
    );
    assert!(ok_admit.is_ok());
    side_effects += 1;

    let denied_admit = store2.accept_intake(
        &lease1,
        &sample_draft(
            "receipt-nonholder-2",
            IntakeKind::UserInput,
            "scope-auth",
            "req-2",
            "nonholder payload",
            1_001,
        ),
    );
    assert!(matches!(
        denied_admit,
        Err(StoreError::ExecutionAuthorityRequired { .. })
    ));
    assert_eq!(side_effects, 1);

    // Clean exit -> store2 acquires cleanly and sees unclean_prev_host == false.
    lease1.mark_clean_exit(&store1).expect("clean exit");
    let (lease2, report2) = store2
        .acquire_execution_authority()
        .expect("host 2 takes over cleanly");
    assert!(!report2.unclean_prev_host);
    assert_eq!(report2.host_epoch, 2);
    assert_eq!(
        report2.previous_holder.expect("prev").state,
        HostExecutionState::CleanExit
    );

    // Recovery `<db>-writer.lock` must release cleanly after boot recovery and
    // NEVER self-block normal writes or shared writer locks.
    let excl = store2
        .try_lock_writer_exclusive()
        .expect("try exclusive")
        .expect("acquired recovery lock");
    drop(excl);
    let shared = store2
        .lock_writer_shared()
        .expect("shared writer lock works immediately after recovery release");
    store2
        .accept_intake(
            &lease2,
            &sample_draft(
                "receipt-after-recovery",
                IntakeKind::UserInput,
                "scope-auth",
                "req-3",
                "post-recovery write",
                1_002,
            ),
        )
        .expect("normal write succeeds without self-blocking");
    drop(shared);
    lease2.mark_clean_exit(&store2).expect("clean exit 2");
}

#[test]
#[ignore = "child entrypoint for dual_process_execution_race_and_crash_kill_takeover"]
fn pr1_child_race_execution_authority() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let child_id = std::env::var(ENV_CHILD_ID).expect("child_id");
    let db = root.join("runtime.sqlite");
    atomic_write_durable(&root.join(format!("ready-{child_id}")), b"1")
        .expect("write ready");
    wait_for_file(&root.join("go.barrier"), "go.barrier");

    let store = RuntimeStore::open(
        &db,
        BootId::new(format!("boot-{child_id}")).expect("boot id"),
        HostImmutableConfig::default(),
    )
    .expect("open store");
    match store.acquire_execution_authority() {
        Ok((lease, _)) => {
            store
                .accept_intake(
                    &lease,
                    &sample_draft(
                        &format!("receipt-{child_id}"),
                        IntakeKind::UserInput,
                        "scope-race",
                        &format!("req-{child_id}"),
                        "admitted by winner",
                        2_000,
                    ),
                )
                .expect("winner admit");
            // Simulate external observable side effect only after durable commit.
            let mut log = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("side_effects.log"))
                .expect("open side_effects.log");
            writeln!(log, "{child_id}").expect("write side effect");
            log.sync_all().expect("sync side effect");
            atomic_write_durable(
                &root.join(format!("won-{child_id}")),
                b"winner",
            )
            .expect("write won");
            wait_for_file(&root.join("release.barrier"), "release.barrier");
            lease.mark_clean_exit(&store).expect("clean exit");
        }
        Err(StoreError::HostExecutionLockHeld { .. }) => {
            atomic_write_durable(
                &root.join(format!("rejected-{child_id}")),
                b"rejected",
            )
            .expect("write rejected");
        }
        Err(other) => {
            panic!("unexpected authority error in {child_id}: {other}")
        }
    }
}

#[test]
#[ignore = "child entrypoint for dual_process_execution_race_and_crash_kill_takeover"]
fn pr1_child_hold_until_killed() {
    let root = PathBuf::from(std::env::var_os(ENV_ROOT).expect("root"));
    let db = root.join("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::new("boot-doomed-child").expect("boot id"),
        HostImmutableConfig::default(),
    )
    .expect("open store");
    let (lease, _) = store
        .acquire_execution_authority()
        .expect("doomed child acquires authority");
    store
        .accept_intake(
            &lease,
            &sample_draft(
                "receipt-before-kill",
                IntakeKind::UserInput,
                "scope-kill",
                "req-before-kill",
                "committed before OS kill",
                3_000,
            ),
        )
        .expect("commit before kill");
    atomic_write_durable(&root.join("killme.ready"), b"1").expect("ready");
    // Hold lock indefinitely until parent calls TerminateProcess / SIGKILL.
    loop {
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn dual_process_execution_race_and_crash_kill_takeover() {
    let dir = ScratchDir::new("dual-proc-exec");
    let db = dir.path("runtime.sqlite");
    // Initialize DB once so both children race strictly on execution authority.
    drop(
        RuntimeStore::open(
            &db,
            BootId::new("boot-seed").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("seed db"),
    );

    // Part A: Dual-process concurrent race -> strictly 1 winner, 1 rejected, 1 side effect.
    let mut c1 =
        spawn_child("pr1_child_race_execution_authority", &dir.0, "proc1");
    let mut c2 =
        spawn_child("pr1_child_race_execution_authority", &dir.0, "proc2");
    wait_for_file(&dir.path("ready-proc1"), "ready-proc1");
    wait_for_file(&dir.path("ready-proc2"), "ready-proc2");
    atomic_write_durable(&dir.path("go.barrier"), b"1").expect("go");

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let won = usize::from(
            flowy_core::fs::exists(dir.path("won-proc1")).unwrap_or(false),
        ) + usize::from(
            flowy_core::fs::exists(dir.path("won-proc2")).unwrap_or(false),
        );
        let rej = usize::from(
            flowy_core::fs::exists(dir.path("rejected-proc1")).unwrap_or(false),
        ) + usize::from(
            flowy_core::fs::exists(dir.path("rejected-proc2")).unwrap_or(false),
        );
        if won == 1 && rej == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "dual process race did not settle cleanly (won={won}, rej={rej})"
        );
        thread::sleep(Duration::from_millis(10));
    }
    atomic_write_durable(&dir.path("release.barrier"), b"1").expect("release");
    assert!(c1.0.take().expect("c1").wait().expect("wait c1").success());
    assert!(c2.0.take().expect("c2").wait().expect("wait c2").success());

    let side_effects = fs::read_to_string(dir.path("side_effects.log"))
        .expect("read side_effects.log");
    assert_eq!(
        side_effects.lines().count(),
        1,
        "exactly one OS process may emit side effects, got: {side_effects:?}"
    );

    // Part B: OS hard kill (`Child::kill` -> TerminateProcess/SIGKILL; distinct from
    // physical power-loss testing since OS kernel still flushes page cache & releases locks).
    let mut doomed =
        spawn_child("pr1_child_hold_until_killed", &dir.0, "doomed");
    wait_for_file(&dir.path("killme.ready"), "killme.ready");

    // While doomed child is alive, parent is rejected.
    let parent_store = RuntimeStore::open(
        &db,
        BootId::new("boot-parent-takeover").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open parent store");
    assert!(matches!(
        parent_store.acquire_execution_authority(),
        Err(StoreError::HostExecutionLockHeld { .. })
    ));

    // Kill doomed child abruptly without clean_exit.
    let mut child = doomed.0.take().expect("doomed child");
    child.kill().expect("OS kill child");
    let _ = child.wait();

    // Parent immediately takes over lock and detects unclean predecessor exit.
    let (lease, report) = parent_store
        .acquire_execution_authority()
        .expect("takeover after OS kill");
    assert!(
        report.unclean_prev_host,
        "OS crash-kill must be detected as unclean_prev_host"
    );
    assert_eq!(
        report.previous_holder.expect("prev").state,
        HostExecutionState::Active
    );
    let survived = parent_store
        .get_intake(&ReceiptId::new("receipt-before-kill").expect("rid"))
        .expect("query survived row");
    assert!(
        survived.is_some(),
        "committed WAL+FULL intake row must survive OS crash-kill"
    );
    lease.mark_clean_exit(&parent_store).expect("clean exit");
}

// =========================================================================
// 搂5.1.3 Same-DB unified intake lifecycle, idempotency, race, blocked head, external ops
// =========================================================================

#[test]
fn unified_intake_full_lifecycle_idempotency_race_blocked_head_and_external_ops()
 {
    let dir = ScratchDir::new("intake-lifecycle");
    let db = dir.path("runtime.sqlite");
    let store = Arc::new(
        RuntimeStore::open(
            &db,
            BootId::new("boot-lifecycle").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("open")
        .with_intake_clock(|| 0),
    );
    let (lease, _) = store.acquire_execution_authority().expect("lease");
    let lease = Arc::new(lease);

    // Seed a real RouterTask (board_task_id) and RouterAssignment (assignment_id)
    // to prove foreign-key integration & clear separation of all 5 IDs.
    let rt_scope = RouterTaskScope {
        root_session_id: "root-main".to_owned(),
        scope_key: "scope-work".to_owned(),
    };
    let tasks = store
        .save_router_tasks(
            &rt_scope,
            "src-1",
            None,
            &[RouterTaskDraft {
                item_key: "item-1".to_owned(),
                title: "Build report".to_owned(),
                acceptance: "Verified".to_owned(),
                depends_on: Vec::new(),
            }],
        )
        .expect("create router task");
    let board_task_id = tasks[0].task_id.clone();
    let assignments = store
        .prepare_assignments(
            &rt_scope,
            &board_task_id,
            1,
            &[AssignmentDraft {
                slot_key: "slot-a".to_owned(),
                required: true,
                operation_key: "assign-op-1".to_owned(),
                grant_id: "grant-1".to_owned(),
                origin_id: "origin-1".to_owned(),
                fingerprint: ContentDigest::from_bytes(b"req-1"),
            }],
        )
        .expect("prepare assignment");
    let assignment = assignments[0].clone();

    // 1. UserInput accepted unbound (session_id=None, assigned_slot=None), idempotent replay,
    //    and same-key different-payload conflict rejection.
    let ui_draft = sample_draft(
        "receipt-ui-1",
        IntakeKind::UserInput,
        "scope-chat",
        "req-ui-1",
        "hello flowy",
        1_000,
    );
    let first = store
        .accept_intake(&lease, &ui_draft)
        .expect("accept user_input");
    let rev_after_first = store.visible_revision().expect("rev");
    assert!(matches!(first, AcceptOutcome::Accepted(_)));
    assert!(first.record().session_id.is_none());
    assert!(first.record().assigned_slot.is_none());
    assert_eq!(
        store
            .get_intake_payload(&first.record().receipt_id)
            .expect("payload")
            .as_deref(),
        Some("hello flowy")
    );

    // Identical replay returns original receipt without bumping revision.
    let mut replay_draft = ui_draft.clone();
    replay_draft.receipt_id = ReceiptId::new("receipt-ui-dup").expect("id");
    let replayed = store
        .accept_intake(&lease, &replay_draft)
        .expect("idempotent replay");
    assert!(matches!(replayed, AcceptOutcome::Replayed(_)));
    assert_eq!(replayed.record().receipt_id, first.record().receipt_id);
    assert_eq!(store.visible_revision().expect("rev"), rev_after_first);

    // Same key + different payload -> PayloadConflict!
    let mut conflict_draft = ui_draft;
    conflict_draft.receipt_id =
        ReceiptId::new("receipt-ui-conflict").expect("id");
    conflict_draft.payload_body = "mutated payload".to_owned();
    assert!(matches!(
        store.accept_intake(&lease, &conflict_draft),
        Err(StoreError::PayloadConflict { .. })
    ));

    // 2. Blocked-head skip without mutating blocked head row!
    let mut head = sample_draft(
        "receipt-work-head",
        IntakeKind::Work,
        "scope-work",
        "req-work-head",
        r#"{"step":"blocked-head"}"#,
        1_010,
    );
    head.priority = 10;
    store.accept_intake(&lease, &head).expect("accept head");

    let mut second = sample_draft(
        "receipt-work-second",
        IntakeKind::Work,
        "scope-work",
        "req-work-second",
        r#"{"step":"ready-second"}"#,
        1_020,
    );
    second.board_task_id = Some(board_task_id.clone());
    second.assignment_id = Some(assignment.assignment_id.clone());
    second.operation_key =
        Some(OperationKey::new("op-work-second").expect("op"));
    let revision = store.visible_revision().expect("revision");
    for (board, assignment, wrong_root) in [
        (false, true, false),
        (true, false, true),
        (true, true, false),
    ] {
        let mut foreign = second.clone();
        if !board {
            foreign.board_task_id = None;
        }
        if !assignment {
            foreign.assignment_id = None;
        }
        if wrong_root {
            foreign.root_session_id = "root-other".into();
        } else {
            foreign.scope_key = "scope-other".into();
        }
        assert!(
            matches!(
                store.accept_intake(&lease, &foreign),
                Err(StoreError::IntakeConflict { .. })
            ),
            "foreign association accepted"
        );
        assert!(
            store
                .get_intake(&foreign.receipt_id)
                .expect("read")
                .is_none()
        );
        assert_eq!(store.visible_revision().expect("revision"), revision);
    }
    let peer = store
        .save_router_tasks(
            &rt_scope,
            "src-peer",
            None,
            &[RouterTaskDraft {
                item_key: "peer".to_owned(),
                title: "Peer".to_owned(),
                acceptance: "Verified".to_owned(),
                depends_on: Vec::new(),
            }],
        )
        .expect("create peer task");
    let mut mismatch = second.clone();
    mismatch.board_task_id = Some(peer[0].task_id.clone());
    assert!(matches!(
        store.accept_intake(&lease, &mismatch),
        Err(StoreError::IntakeConflict { .. })
    ));
    assert!(matches!(
        store.accept_intake(&lease, &second),
        Err(StoreError::IntakeConflict { .. })
    ));
    let reserved = store
        .reserve_assignment(&rt_scope, &assignment, "sess-worker-1", 1)
        .expect("reserve");
    let bound = store
        .bind_assignment(
            &rt_scope,
            &reserved,
            &WorkQueueItem {
                task_id: TaskId::new(second.receipt_id.as_str())
                    .expect("task id"),
                session_id: SessionId::new("sess-worker-1").expect("session"),
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: second.priority,
                assigned_slot: None,
                payload_json: second.payload_body.clone(),
                created_at_ms: second.now_ms,
                updated_at_ms: second.now_ms,
            },
            None,
            "[]",
        )
        .expect("bind");
    let published = store
        .publish_assignment(&rt_scope, &bound)
        .expect("publish");

    // Ready list returns head first, then second, without loading payloads.
    let ready = store
        .list_ready_intake(IntakeKind::Work, 1_050, 10)
        .expect("list ready");
    assert_eq!(ready.len(), 2);
    assert_eq!(ready[0].receipt_id.as_str(), "receipt-work-head");
    assert_eq!(ready[1].receipt_id.as_str(), "receipt-work-second");

    // Guard blocked head row with SQLite BEFORE UPDATE trigger.
    let raw = open_raw_sqlite(&db);
    raw.execute_batch(
        "CREATE TRIGGER guard_blocked_intake_head
         BEFORE UPDATE ON unified_intake
         WHEN OLD.receipt_id = 'receipt-work-head'
         BEGIN
             SELECT RAISE(ABORT, 'blocked head row must never be mutated');
         END;",
    )
    .expect("install guard trigger");
    drop(raw);

    // Concurrent claim race (4 threads racing on receipt-work-second) -> succeeds strictly ONCE!
    let barrier = Arc::new(Barrier::new(4));
    let won_claims = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for idx in 0..4_u8 {
        let s = Arc::clone(&store);
        let l = Arc::clone(&lease);
        let b = Arc::clone(&barrier);
        let w = Arc::clone(&won_claims);
        let scope = rt_scope.clone();
        let plan = published.clone();
        handles.push(thread::spawn(move || {
            b.wait();
            let outcome = s
                .claim_work_assignment(
                    &l,
                    &scope,
                    &plan,
                    &IntakeClaimRequest {
                        receipt_id: ReceiptId::new("receipt-work-second")
                            .expect("rid"),
                        submission_id: Some(format!("sub-race-{idx}")),
                        slot: Some(WorkSlotId::new(idx).expect("slot")),
                        session_id: Some(
                            SessionId::new("sess-worker-1").expect("sid"),
                        ),
                        lease_until_ms: 5_000,
                        now_ms: 1_100,
                    },
                )
                .expect("claim call");
            if let IntakeClaimOutcome::Claimed(rec) = outcome {
                w.fetch_add(1, Ordering::SeqCst);
                Some(*rec)
            } else {
                None
            }
        }));
    }
    let winners: Vec<_> = handles
        .into_iter()
        .filter_map(|h| h.join().expect("join"))
        .collect();
    assert_eq!(won_claims.load(Ordering::SeqCst), 1);
    assert_eq!(winners.len(), 1);
    let claimed = winners[0].clone();
    assert_eq!(claimed.status, IntakeStatus::Claimed);
    let attempt1 = claimed.attempt_id.clone().expect("attempt1");

    // Verify blocked head stayed Queued untouched.
    let head_after = store
        .get_intake(&ReceiptId::new("receipt-work-head").expect("rid"))
        .expect("get head")
        .expect("head exists");
    assert_eq!(head_after.status, IntakeStatus::Queued);
    assert_eq!(head_after.updated_at_ms, 1_010);

    // 3. Bind -> Renew -> Lease Expiry Reclaim -> Re-claim -> External Op Unknown -> Settle.
    let running = store
        .bind_intake_execution(
            &lease,
            &claimed.receipt_id,
            &attempt1,
            &SessionId::new("sess-worker-1").expect("sid"),
            claimed.submission_id.as_deref().expect("submission"),
            1_200,
        )
        .expect("bind");
    assert_eq!(running.status, IntakeStatus::Running);

    let renewed = store
        .renew_intake_lease(
            &lease,
            &IntakeLeaseRenewRequest {
                receipt_id: running.receipt_id.clone(),
                attempt_id: attempt1.clone(),
                goal_rev: running.goal_rev,
                auth_epoch: running.auth_epoch,
                stop_epoch: running.stop_epoch,
                lease_until_ms: 8_000,
                now_ms: 1_500,
            },
        )
        .expect("renew");
    assert_eq!(renewed.lease_until_ms, Some(8_000));

    // Wrong attempt_id rejected on renew.
    assert!(matches!(
        store.renew_intake_lease(
            &lease,
            &IntakeLeaseRenewRequest {
                receipt_id: running.receipt_id.clone(),
                attempt_id: AttemptId::new("att-wrong").expect("aid"),
                goal_rev: running.goal_rev,
                auth_epoch: running.auth_epoch,
                stop_epoch: running.stop_epoch,
                lease_until_ms: 9_000,
                now_ms: 1_600,
            },
        ),
        Err(StoreError::IntakeConflict { .. })
    ));

    // Expire lease & reclaim back to Queued -> old attempt1 cannot settle!
    let requeued = store
        .reclaim_expired_lease(
            &lease,
            &running.receipt_id,
            Some(9_000),
            3,
            8_500,
        )
        .expect("reclaim expired");
    assert_eq!(requeued.status, IntakeStatus::Queued);
    assert!(requeued.assigned_slot.is_none());

    assert!(matches!(
        store.settle_intake(
            &lease,
            &IntakeSettleRequest {
                receipt_id: running.receipt_id.clone(),
                attempt_id: attempt1,
                goal_rev: 1,
                auth_epoch: 1,
                stop_epoch: 0,
                terminal_status: IntakeStatus::Completed,
                delivery_path: None,
                delivery_sha256: None,
                error_summary: None,
                followup_key: None,
                now_ms: 8_600,
            },
        ),
        Err(StoreError::IntakeConflict { .. })
    ));

    // Second attempt claims at t=9_100, records external op intent, blocks blind retry,
    // marks unknown with evidence, and verifies NeedsVerification.
    let retry = store
        .assignment(&rt_scope, &published.assignment_id)
        .expect("retry");
    let IntakeClaimOutcome::Claimed(claimed2) = store
        .claim_work_assignment(
            &lease,
            &rt_scope,
            &retry,
            &IntakeClaimRequest {
                receipt_id: running.receipt_id,
                submission_id: Some("sub-2".to_owned()),
                slot: Some(WorkSlotId::new(1).expect("slot")),
                session_id: Some(SessionId::new("sess-worker-1").expect("sid")),
                lease_until_ms: 15_000,
                now_ms: 9_100,
            },
        )
        .expect("claim attempt2")
    else {
        panic!("expected second claim to succeed");
    };
    let claimed2 = *claimed2;
    let attempt2 = claimed2.attempt_id.clone().expect("issued attempt");
    assert_eq!(claimed2.attempts, 2);

    let op_key = OperationKey::new("op-ext-email-1").expect("op_key");
    let op_draft = ExternalOpIntentDraft {
        op_key: op_key.clone(),
        receipt_id: claimed2.receipt_id.clone(),
        assignment_id: claimed2.assignment_id.clone(),
        attempt_id: attempt2.clone(),
        action_kind: "send_webhook".to_owned(),
        target_summary: "https://example.invalid/hook".to_owned(),
        args_digest: ContentDigest::from_bytes(b"payload-args"),
        now_ms: 9_200,
    };
    let intent = store
        .record_external_op_intent(&lease, &op_draft)
        .expect("record intent");
    assert_eq!(intent.state, ExternalOpState::Intent);

    // Blind retry with same stable op_key is strictly forbidden!
    assert!(matches!(
        store.record_external_op_intent(&lease, &op_draft),
        Err(StoreError::InvalidOperationState { .. })
    ));

    let unknown = store
        .mark_external_op_unknown(
            &lease,
            &op_key,
            &claimed2.receipt_id,
            &attempt2,
            "http_timeout_after_request_dispatch_tx_id=abc",
            9_300,
        )
        .expect("mark unknown");
    assert_eq!(unknown.state, ExternalOpState::Unknown);
    assert_eq!(
        unknown.reconciliation_evidence.as_deref(),
        Some("http_timeout_after_request_dispatch_tx_id=abc")
    );
    let after_unknown = store
        .get_intake(&claimed2.receipt_id)
        .expect("get")
        .expect("row");
    assert_eq!(after_unknown.status, IntakeStatus::NeedsVerification);
    assert!(after_unknown.assigned_slot.is_none());

    // Explicit reconciliation settles unknown op -> ConfirmedNotApplied.
    let reconciled = store
        .settle_external_op(
            &lease,
            &ExternalOpSettleRequest {
                op_key,
                receipt_id: claimed2.receipt_id,
                attempt_id: attempt2,
                state: ExternalOpState::ConfirmedNotApplied,
                remote_id: None,
                reconciliation_evidence: None,
                reconciliation_proof: Some(ExternalOpReconciliationProof {
                    source: "webhook_provider_lookup".to_owned(),
                    reference: "lookup-tx-9400".to_owned(),
                    summary: "provider_query_confirmed_absent".to_owned(),
                }),
                now_ms: 9_400,
            },
        )
        .expect("reconcile op");
    assert_eq!(reconciled.state, ExternalOpState::ConfirmedNotApplied);

    // 4. Revision invalidation & Auth revocation reject old attempts cleanly.
    let mut rev_item = sample_draft(
        "receipt-rev-old",
        IntakeKind::Work,
        &rt_scope.scope_key,
        "req-rev-1",
        "old goal rev",
        10_000,
    );
    rev_item.board_task_id = Some(board_task_id.clone());
    rev_item.goal_rev = 1;
    store.accept_intake(&lease, &rev_item).expect("accept rev");
    let invalidated = store
        .invalidate_intake_for_revision(&lease, &board_task_id, 2, 10_100)
        .expect("invalidate rev");
    assert_eq!(invalidated, 1);
    assert_eq!(
        store
            .get_intake(&rev_item.receipt_id)
            .expect("get")
            .expect("row")
            .status,
        IntakeStatus::Cancelled
    );

    let auth_item = sample_draft(
        "receipt-auth-1",
        IntakeKind::UserInput,
        "scope-auth-rev",
        "req-auth-1",
        "before revoke",
        10_200,
    );
    store
        .accept_intake(&lease, &auth_item)
        .expect("accept auth");
    let ctrl = store
        .revoke_scope_auth_epoch(&lease, "root-main", "scope-auth-rev", 10_300)
        .expect("revoke auth");
    assert_eq!(ctrl.auth_epoch, 2);
    assert_eq!(
        store
            .get_intake(&auth_item.receipt_id)
            .expect("get")
            .expect("row")
            .status,
        IntakeStatus::Cancelled
    );

    // 5. Settlement with downstream followup key in the same transaction.
    let IntakeClaimOutcome::Claimed(ui_claimed) = store
        .claim_intake(
            &lease,
            &IntakeClaimRequest {
                receipt_id: first.record().receipt_id.clone(),
                submission_id: Some("sub-ui-1".to_owned()),
                slot: None,
                session_id: Some(SessionId::new("sess-router-1").expect("sid")),
                lease_until_ms: 20_000,
                now_ms: 11_000,
            },
        )
        .expect("claim ui")
    else {
        panic!("expected ui claim");
    };
    let ui_claimed = *ui_claimed;
    let ui_attempt = ui_claimed.attempt_id.clone().expect("issued attempt");
    let settled = store
        .settle_intake(
            &lease,
            &IntakeSettleRequest {
                receipt_id: ui_claimed.receipt_id.clone(),
                attempt_id: ui_attempt.clone(),
                goal_rev: 1,
                auth_epoch: 1,
                stop_epoch: 0,
                terminal_status: IntakeStatus::Completed,
                delivery_path: Some("out/summary.md".to_owned()),
                delivery_sha256: Some(ContentDigest::from_bytes(b"summary")),
                error_summary: None,
                followup_key: Some("followup-ui-1".to_owned()),
                now_ms: 11_500,
            },
        )
        .expect("settle ui");
    assert_eq!(settled.status, IntakeStatus::Completed);
    assert!(
        store
            .is_followup_consumed("followup-ui-1")
            .expect("followup")
    );
    // Duplicate/late settle rejected.
    assert!(matches!(
        store.settle_intake(
            &lease,
            &IntakeSettleRequest {
                receipt_id: ui_claimed.receipt_id,
                attempt_id: ui_attempt,
                goal_rev: 1,
                auth_epoch: 1,
                stop_epoch: 0,
                terminal_status: IntakeStatus::Failed,
                delivery_path: None,
                delivery_sha256: None,
                error_summary: Some("late".to_owned()),
                followup_key: None,
                now_ms: 11_600,
            },
        ),
        Err(StoreError::IntakeConflict { .. })
    ));

    let raw = open_raw_sqlite(&db);
    raw.execute_batch("DROP TRIGGER guard_blocked_intake_head;")
        .expect("drop trigger");
    drop(raw);
    let lease = Arc::try_unwrap(lease).expect("unique lease");
    lease.mark_clean_exit(&store).expect("clean exit");
}

// =========================================================================
// 搂5.1.4 Stop scope & crash/restart recovery
// =========================================================================

#[test]
fn persist_stop_scope_cancels_all_four_states_preserves_evidence_and_allows_post_stop_inputs()
 {
    let dir = ScratchDir::new("stop-scope");
    let db = dir.path("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::new("boot-stop-1").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open")
    .with_intake_clock(|| 0);
    let (lease, _) = store.acquire_execution_authority().expect("lease");

    // Seed all 4 non-terminal states: Prepared, Queued, Claimed, Running.
    let mut d_prep = sample_draft(
        "receipt-stop-prep",
        IntakeKind::Work,
        "scope-s",
        "k-prep",
        "prepared body",
        1_000,
    );
    d_prep.initial_status = IntakeStatus::Prepared;
    store.accept_intake(&lease, &d_prep).expect("accept prep");

    let d_queued = sample_draft(
        "receipt-stop-queued",
        IntakeKind::Work,
        "scope-s",
        "k-queued",
        "queued body",
        1_010,
    );
    store
        .accept_intake(&lease, &d_queued)
        .expect("accept queued");

    let d_claimed = sample_draft(
        "receipt-stop-claimed",
        IntakeKind::Work,
        "scope-s",
        "k-claimed",
        "claimed body",
        1_020,
    );
    store
        .accept_intake(&lease, &d_claimed)
        .expect("accept claimed");
    let _ = store
        .claim_intake(
            &lease,
            &IntakeClaimRequest {
                receipt_id: d_claimed.receipt_id.clone(),
                submission_id: Some("sub-claimed".to_owned()),
                slot: Some(WorkSlotId::new(0).expect("slot 0")),
                session_id: Some(SessionId::new("sess-c").expect("sid")),
                lease_until_ms: 9_000,
                now_ms: 1_030,
            },
        )
        .expect("claim");

    // Also seed two RouterTasks + task_assignments in (root-main, scope-s):
    // 1. An unlinked Prepared assignment (no unified_intake row yet) -> must be cancelled.
    // 2. A Bound+Claimed assignment linked to receipt-stop-running with an in-flight external op -> must get outcome='uncertain'.
    let rt_scope = RouterTaskScope {
        root_session_id: "root-main".to_owned(),
        scope_key: "scope-s".to_owned(),
    };
    let created_tasks = store
        .save_router_tasks(
            &rt_scope,
            "plan-stop",
            None,
            &[
                RouterTaskDraft {
                    item_key: "stop-item-unlinked".to_owned(),
                    title: "Unlinked prepared task".to_owned(),
                    acceptance: "done".to_owned(),
                    depends_on: Vec::new(),
                },
                RouterTaskDraft {
                    item_key: "stop-item-inflight".to_owned(),
                    title: "In-flight bound task".to_owned(),
                    acceptance: "done".to_owned(),
                    depends_on: Vec::new(),
                },
            ],
        )
        .expect("save router tasks");
    let unlinked_assign = store
        .prepare_assignments(
            &rt_scope,
            &created_tasks[0].task_id,
            created_tasks[0].goal_rev,
            &[AssignmentDraft {
                slot_key: "slot-unlinked".to_owned(),
                required: true,
                operation_key: "op-stop-unlinked".to_owned(),
                grant_id: "g-stop".to_owned(),
                origin_id: "o-stop".to_owned(),
                fingerprint: ContentDigest::from_bytes(b"fp-unlinked"),
            }],
        )
        .expect("prepare unlinked");
    assert_eq!(unlinked_assign.len(), 1);

    let bound_prep = store
        .prepare_assignments(
            &rt_scope,
            &created_tasks[1].task_id,
            created_tasks[1].goal_rev,
            &[AssignmentDraft {
                slot_key: "slot-inflight".to_owned(),
                required: true,
                operation_key: "op-stop-inflight".to_owned(),
                grant_id: "g-stop".to_owned(),
                origin_id: "o-stop".to_owned(),
                fingerprint: ContentDigest::from_bytes(b"fp-inflight"),
            }],
        )
        .expect("prepare inflight");
    let reserved_row = store
        .reserve_assignment(&rt_scope, &bound_prep[0], "sess-r", 1)
        .expect("reserve inflight");
    let bound_row = store
        .bind_assignment(
            &rt_scope,
            &reserved_row,
            &WorkQueueItem {
                task_id: TaskId::new("receipt-stop-running").expect("tid"),
                session_id: SessionId::new("sess-r").expect("sid"),
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: 0,
                assigned_slot: None,
                payload_json: "{}".to_owned(),
                created_at_ms: 1_040,
                updated_at_ms: 1_040,
            },
            None,
            "{}",
        )
        .expect("bind inflight");
    let pub_row = store
        .publish_assignment(&rt_scope, &bound_row)
        .expect("publish inflight");
    let running_id = ReceiptId::new("receipt-stop-running").expect("rid");
    let IntakeClaimOutcome::Claimed(issued) = store
        .claim_work_assignment(
            &lease,
            &rt_scope,
            &pub_row,
            &IntakeClaimRequest {
                receipt_id: running_id.clone(),
                submission_id: Some("sub-running".to_owned()),
                slot: Some(WorkSlotId::new(1).expect("slot 1")),
                session_id: Some(SessionId::new("sess-r").expect("sid")),
                lease_until_ms: 9_000,
                now_ms: 1_050,
            },
        )
        .expect("claim running")
    else {
        panic!("expected claim")
    };
    let att_running = issued.attempt_id.expect("issued attempt");
    store
        .bind_intake_execution(
            &lease,
            &running_id,
            &att_running,
            &SessionId::new("sess-r").expect("sid"),
            "sub-running",
            1_060,
        )
        .expect("bind running");

    let op_key = OperationKey::new("op-inflight-stop").expect("op");
    store
        .record_external_op_intent(
            &lease,
            &ExternalOpIntentDraft {
                op_key: op_key.clone(),
                receipt_id: running_id.clone(),
                assignment_id: Some(pub_row.assignment_id),
                attempt_id: att_running.clone(),
                action_kind: "create_remote_ticket".to_owned(),
                target_summary: "ticket#42".to_owned(),
                args_digest: ContentDigest::from_bytes(b"ticket-args"),
                now_ms: 1_070,
            },
        )
        .expect("record inflight op");

    // Atomic stop scope persistence (NOTE: measures durable stop-scope write,
    // NOT real-time executor/process freeze latency which belongs to PR4).
    let stop_report = store
        .persist_stop_scope(&lease, "root-main", "scope-s", 2_000)
        .expect("persist stop scope");
    assert_eq!(stop_report.new_stop_epoch, 1);
    assert_eq!(stop_report.cancelled_intake_count, 4);
    assert_eq!(stop_report.cancelled_assignment_count, 2);
    assert_eq!(stop_report.cancelled_work_queue_count, 1);
    assert_eq!(stop_report.preserved_unresolved_ops, 1);

    for rid in [
        &d_prep.receipt_id,
        &d_queued.receipt_id,
        &d_claimed.receipt_id,
    ] {
        let row = store.get_intake(rid).expect("get").expect("exists");
        assert_eq!(row.status, IntakeStatus::Cancelled);
        assert!(row.assigned_slot.is_none());
        assert!(row.lease_until_ms.is_none());
    }
    // Receipt with in-flight external op transitions to NeedsVerification so
    // restart recovery keeps surfacing it alongside the unresolved op.
    let running_after = store
        .get_intake(&running_id)
        .expect("get running")
        .expect("exists");
    assert_eq!(running_after.status, IntakeStatus::NeedsVerification);
    assert!(running_after.assigned_slot.is_none());
    assert!(running_after.lease_until_ms.is_none());

    // Linked assignment with in-flight external op must carry outcome='uncertain'
    // (blocking blind replacement) rather than 'cancelled'.
    let post_stop_assigns = store
        .task_assignments(&rt_scope, std::slice::from_ref(&created_tasks[1]))
        .expect("list assignments");
    assert_eq!(post_stop_assigns.len(), 1);
    assert_eq!(post_stop_assigns[0].phase, AssignmentPhase::Cancelled);
    assert_eq!(
        post_stop_assigns[0].outcome,
        Some(AssignmentOutcome::Uncertain),
        "in-flight external op must mark stopped assignment outcome=Uncertain"
    );
    let replace_err = store.replace_assignment(
        &rt_scope,
        &post_stop_assigns[0],
        &AssignmentDraft {
            slot_key: "slot-inflight".to_owned(),
            required: true,
            operation_key: "op-stop-inflight-retry".to_owned(),
            grant_id: "g-stop".to_owned(),
            origin_id: "o-stop".to_owned(),
            fingerprint: ContentDigest::from_bytes(b"fp-inflight-2"),
        },
    );
    assert!(
        replace_err.is_err(),
        "Uncertain assignment must block blind replacement until reconciled"
    );
    // Unlinked prepared assignment in the same scope was also cancelled.
    let unlinked_after = store
        .task_assignments(&rt_scope, std::slice::from_ref(&created_tasks[0]))
        .expect("list unlinked");
    assert_eq!(unlinked_after[0].phase, AssignmentPhase::Cancelled);

    // Old items cannot promote, renew, or late-settle.
    assert!(
        store
            .promote_prepared_intake(&lease, &d_prep.receipt_id, 2_100)
            .is_err()
    );
    assert!(
        store
            .renew_intake_lease(
                &lease,
                &IntakeLeaseRenewRequest {
                    receipt_id: running_id.clone(),
                    attempt_id: att_running.clone(),
                    goal_rev: 1,
                    auth_epoch: 1,
                    stop_epoch: 0,
                    lease_until_ms: 12_000,
                    now_ms: 2_100,
                },
            )
            .is_err()
    );
    assert!(
        store
            .settle_intake(
                &lease,
                &IntakeSettleRequest {
                    receipt_id: running_id.clone(),
                    attempt_id: att_running.clone(),
                    goal_rev: 1,
                    auth_epoch: 1,
                    stop_epoch: 0,
                    terminal_status: IntakeStatus::Completed,
                    delivery_path: None,
                    delivery_sha256: None,
                    error_summary: None,
                    followup_key: None,
                    now_ms: 2_100,
                },
            )
            .is_err()
    );

    // Unresolved external op converted to Unknown with preserved reconciliation evidence.
    let op_after = store
        .get_external_op(&op_key)
        .expect("get op")
        .expect("op exists");
    assert_eq!(op_after.state, ExternalOpState::Unknown);
    assert_eq!(
        op_after.reconciliation_evidence.as_deref(),
        Some("stopped_while_in_flight")
    );

    // Independent post-stop new input in the SAME scope gets stop_epoch=1 and runs cleanly!
    let post_stop = sample_draft(
        "receipt-post-stop-new",
        IntakeKind::Work,
        "scope-s",
        "k-post-stop",
        "fresh user command after stop",
        2_200,
    );
    let accepted_new = store
        .accept_intake(&lease, &post_stop)
        .expect("accept post-stop");
    assert_eq!(accepted_new.record().stop_epoch, 1);
    let IntakeClaimOutcome::Claimed(claimed_new) = store
        .claim_intake(
            &lease,
            &IntakeClaimRequest {
                receipt_id: post_stop.receipt_id,
                submission_id: Some("sub-post-stop".to_owned()),
                slot: Some(WorkSlotId::new(0).expect("slot 0 freed")),
                session_id: Some(SessionId::new("sess-new").expect("sid")),
                lease_until_ms: 10_000,
                now_ms: 2_250,
            },
        )
        .expect("claim post-stop")
    else {
        panic!("post-stop input must claim cleanly");
    };
    let claimed_new = *claimed_new;
    let att_new = claimed_new.attempt_id.clone().expect("issued attempt");
    let settled_new = store
        .settle_intake(
            &lease,
            &IntakeSettleRequest {
                receipt_id: claimed_new.receipt_id,
                attempt_id: att_new,
                goal_rev: 1,
                auth_epoch: 1,
                stop_epoch: 1,
                terminal_status: IntakeStatus::Completed,
                delivery_path: None,
                delivery_sha256: None,
                error_summary: None,
                followup_key: None,
                now_ms: 2_300,
            },
        )
        .expect("settle post-stop");
    assert_eq!(settled_new.status, IntakeStatus::Completed);

    // Restart: reopen store and inspect indexed restart snapshot.
    lease.mark_clean_exit(&store).expect("clean exit");
    drop(store);

    let reopened = RuntimeStore::open_existing(
        &db,
        BootId::new("boot-stop-2").expect("boot2"),
        HostImmutableConfig::default(),
    )
    .expect("reopen")
    .expect("exists")
    .with_intake_clock(|| 0);
    let snapshot = reopened
        .query_intake_after_restart(3_000)
        .expect("restart snapshot");
    assert_eq!(
        snapshot.active_or_pending.len(),
        1,
        "only the NeedsVerification receipt with an unresolved external op may remain visible; cancelled pre-stop tasks must not resurrect"
    );
    assert_eq!(snapshot.active_or_pending[0].receipt_id, running_id);
    assert_eq!(
        snapshot.active_or_pending[0].status,
        IntakeStatus::NeedsVerification
    );
    assert_eq!(snapshot.unresolved_external_ops.len(), 1);
    assert_eq!(snapshot.unresolved_external_ops[0].op_key, op_key);
    assert_eq!(
        reopened
            .get_session_control_state("root-main", "scope-s")
            .expect("ctrl")
            .stop_epoch,
        1
    );

    // Reconcile the unknown external op as ConfirmedNotApplied -> re-recording with
    // mismatched args_digest fails, while identical args_digest on a fresh active attempt succeeds.
    let (lease2, _) = reopened
        .acquire_execution_authority()
        .expect("reacquire lease");
    reopened
        .settle_external_op(
            &lease2,
            &ExternalOpSettleRequest {
                op_key: op_key.clone(),
                receipt_id: running_id,
                attempt_id: att_running,
                state: ExternalOpState::ConfirmedNotApplied,
                remote_id: None,
                reconciliation_evidence: None,
                reconciliation_proof: Some(ExternalOpReconciliationProof {
                    source: "ticket_provider_query".to_owned(),
                    reference: "reconcile-3100".to_owned(),
                    summary: "provider confirmed absent".to_owned(),
                }),
                now_ms: 3_100,
            },
        )
        .expect("confirm not applied");
    let retry_draft = sample_draft(
        "receipt-reconciled-retry",
        IntakeKind::Work,
        "scope-s",
        "k-reconciled-retry",
        "reconciled retry",
        3_200,
    );
    reopened
        .accept_intake(&lease2, &retry_draft)
        .expect("accept retry");
    let IntakeClaimOutcome::Claimed(issued) = reopened
        .claim_intake(
            &lease2,
            &IntakeClaimRequest {
                receipt_id: retry_draft.receipt_id.clone(),
                submission_id: Some("sub-retry".to_owned()),
                slot: Some(WorkSlotId::new(0).expect("slot 0")),
                session_id: Some(SessionId::new("sess-retry").expect("sid")),
                lease_until_ms: 10_000,
                now_ms: 3_250,
            },
        )
        .expect("claim retry")
    else {
        panic!("expected claim")
    };
    let att_retry = issued.attempt_id.expect("issued attempt");
    assert!(
        reopened
            .record_external_op_intent(
                &lease2,
                &ExternalOpIntentDraft {
                    op_key: op_key.clone(),
                    receipt_id: retry_draft.receipt_id.clone(),
                    assignment_id: None,
                    attempt_id: att_retry.clone(),
                    action_kind: "create_remote_ticket".to_owned(),
                    target_summary: "ticket#42".to_owned(),
                    args_digest: ContentDigest::from_bytes(b"drifted-args"),
                    now_ms: 3_260,
                },
            )
            .is_err(),
        "drifted args_digest on ConfirmedNotApplied retry must be rejected"
    );
    let re_intent = reopened
        .record_external_op_intent(
            &lease2,
            &ExternalOpIntentDraft {
                op_key,
                receipt_id: retry_draft.receipt_id,
                assignment_id: None,
                attempt_id: att_retry,
                action_kind: "create_remote_ticket".to_owned(),
                target_summary: "ticket#42".to_owned(),
                args_digest: ContentDigest::from_bytes(b"ticket-args"),
                now_ms: 3_270,
            },
        )
        .expect("ConfirmedNotApplied with identical args_digest may re-enter intent");
    assert_eq!(re_intent.state, ExternalOpState::Intent);
    lease2.mark_clean_exit(&reopened).expect("clean exit 2");
}

// =========================================================================
// 搂5.2 v7->v8 migration, interrupted v8 rollback, disk-full, lock contention
// =========================================================================

#[test]
fn v7_upgrade_interrupted_v8_rolls_back_and_fences_stale_v7_writers() {
    let dir = ScratchDir::new("v7-to-v8");
    let db = dir.path("runtime.sqlite");

    // Build an authentic v7 database using unmodified v1..v7 schema SQL.
    let conn = open_raw_sqlite(&db);
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(7_i64),
    )
    .expect("register v7 fn");
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
        .expect("pragmas");
    conn.execute_batch(include_str!("../src/schema/v1_initial.sql"))
        .expect("v1");
    conn.execute_batch(
        "ALTER TABLE verify_reports ADD COLUMN target_path TEXT;",
    )
    .expect("v2");
    conn.execute_batch(include_str!(
        "../src/schema/v3_cas_roots_and_indexes.sql"
    ))
    .expect("v3");
    conn.execute_batch(include_str!("../src/schema/v4_wal_rollback_pins.sql"))
        .expect("v4");
    conn.execute_batch(
        "ALTER TABLE wal_rollback_pins ADD COLUMN writer_protocol INTEGER NOT NULL DEFAULT 4 CHECK (writer_protocol >= 4);
         ALTER TABLE mutation_wal ADD COLUMN writer_protocol INTEGER NOT NULL DEFAULT 4 CHECK (writer_protocol >= 4);",
    )
    .expect("v5 cols");
    conn.execute_batch(include_str!("../src/schema/v5_writer_protocol.sql"))
        .expect("v5");
    conn.execute_batch(include_str!("../src/schema/v6_router_tasks.sql"))
        .expect("v6");
    conn.execute_batch(include_str!("../src/schema/v7_task_assignments.sql"))
        .expect("v7");
    conn.execute_batch(
        "INSERT INTO schema_meta VALUES (1, 7, 7, 100);
         INSERT INTO schema_migrations VALUES
            (1,'v1_initial',1), (2,'v2_verify_report_target_path',2),
            (3,'v3_cas_roots_and_indexes',3), (4,'v4_wal_rollback_pins',4),
            (5,'v5_writer_protocol',5), (6,'v6_router_tasks',6),
            (7,'v7_task_assignments',7);
         INSERT INTO work_queue VALUES('v7-work','sess-v7',NULL,'queued',0,NULL,'{}',10,10);
         INSERT INTO router_tasks VALUES
            ('board-v7','root-v7','home','plan','k1','src',lower(hex(zeroblob(32))),
             'V7 Task','Done','[]','plan_only','open',0,1,1,1);
         INSERT INTO task_assignments(assignment_id,task_id,goal_rev,slot_key,required,
             operation_key,grant_id,origin_id,request_digest)
         VALUES('assign-v7','board-v7',1,'slot-1',1,'op-v7','g1','o1',lower(hex(zeroblob(32))));",
    )
    .expect("seed v7 rows");

    // Interrupt v8 migration mid-transaction -> must roll back completely to v7.
    conn.execute_batch(
        "CREATE TRIGGER interrupt_v8 BEFORE INSERT ON schema_migrations WHEN NEW.version = 8
         BEGIN SELECT RAISE(ABORT, 'v8 interrupted'); END;",
    )
    .expect("install interrupt_v8");
    let err = RuntimeStore::open(
        &db,
        BootId::new("boot-v8-fail").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect_err("interrupted v8 must fail");
    assert!(err.to_string().contains("v8 interrupted"), "{err:?}");

    let cur_ver: i64 = conn
        .query_row(
            "SELECT current_version FROM schema_meta WHERE id=1",
            [],
            |r| r.get(0),
        )
        .expect("read ver");
    assert_eq!(cur_ver, 7);
    let has_intake: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='unified_intake'",
            [],
            |r| r.get(0),
        )
        .expect("check table");
    assert_eq!(
        has_intake, 0,
        "interrupted v8 must leave zero partial tables"
    );
    // v7 writer still works after rolled-back migration.
    assert_eq!(
        conn.execute(
            "UPDATE work_queue SET priority = 2 WHERE task_id='v7-work'",
            []
        )
        .expect("v7 still writable"),
        1
    );

    // Drop trigger -> upgrade through v8 to v9.
    conn.execute_batch("DROP TRIGGER interrupt_v8;")
        .expect("drop");
    let upgraded = RuntimeStore::open(
        &db,
        BootId::new("boot-v8-ok").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("upgrade v7 -> v9");
    assert_eq!(upgraded.schema_metadata().current_version, 9);
    assert_eq!(
        upgraded
            .get_work_item(&TaskId::new("v7-work").expect("tid"))
            .expect("get")
            .expect("preserved")
            .priority,
        2
    );

    assert!(matches!(
        upgraded.acquire_execution_authority(),
        Err(StoreError::ExecutionAuthorityRequired { .. })
    ));
    // Stale open v7 connection is fenced out from writing to v7 and v8 tables!
    for stmt in [
        "UPDATE work_queue SET priority = 3 WHERE task_id='v7-work'",
        "UPDATE router_tasks SET title = 'mutated' WHERE task_id='board-v7'",
        "UPDATE task_assignments SET row_rev = 2 WHERE assignment_id='assign-v7'",
        "UPDATE runtime_revisions SET visible_revision = 99 WHERE singleton_id=1",
    ] {
        let e = conn
            .execute(stmt, [])
            .expect_err("v7 writer must be fenced");
        assert!(
            e.to_string().contains("v8 store writer"),
            "unexpected error for {stmt}: {e}"
        );
    }
    drop(conn);
    drop(upgraded);
}

#[test]
fn simulated_disk_full_and_outer_busy_contention_fail_safely_with_zero_fake_receipts()
 {
    let dir = ScratchDir::new("faults-disk-lock");
    let db = dir.path("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::new("boot-faults").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open");
    let (lease, _) = store.acquire_execution_authority().expect("lease");

    // 1. Simulated disk full via PRAGMA max_page_count on a real temp SQLite file.
    let small_db = dir.path("diskfull.sqlite");
    let small_store = RuntimeStore::open(
        &small_db,
        BootId::new("boot-diskfull").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open diskfull");
    let (small_lease, _) = small_store
        .acquire_execution_authority()
        .expect("lease small");
    // Enforce max_page_count directly on SQLite connection via an overflow write transaction:
    let big_body = "Z".repeat(256 * 1024);
    let raw_check = open_raw_sqlite(&small_db);
    let pages_now: i64 = raw_check
        .query_row("PRAGMA page_count;", [], |r| r.get(0))
        .expect("pages");
    raw_check
        .execute_batch(&format!("PRAGMA max_page_count = {};", pages_now + 1))
        .expect("set max_page_count");
    let full_err = raw_check
        .execute("CREATE TABLE overflow_probe (b TEXT)", [])
        .and_then(|_| {
            raw_check
                .execute("INSERT INTO overflow_probe VALUES (?1)", [&big_body])
        })
        .expect_err("must hit SQLITE_FULL");
    let mapped = StoreError::from_sqlite_for_path(&small_db, full_err);
    assert!(
        matches!(mapped, StoreError::DiskFull),
        "SQLITE_FULL must map to StoreError::DiskFull, got {mapped:?}"
    );
    drop(raw_check);

    // Ensure zero fake receipts exist in small_store and integrity remains ok.
    assert_eq!(
        small_store
            .list_ready_intake(IntakeKind::UserInput, 10_000, 10)
            .expect("list")
            .len(),
        0
    );
    small_lease
        .mark_clean_exit(&small_store)
        .expect("clean exit");

    // 2. Outer OS SQLite `BEGIN IMMEDIATE` contention within busy_timeout (250ms -> succeeds)
    //    vs passive checkpoint under long reader (busy=true -> release -> busy=false).
    let outer = open_raw_sqlite(&db);
    outer
        .execute_batch("PRAGMA busy_timeout = 5000; BEGIN IMMEDIATE;")
        .expect("outer begin immediate");
    let releaser = thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        outer.execute_batch("COMMIT;").expect("outer commit");
    });

    let start = Instant::now();
    let res = store.accept_intake(
        &lease,
        &sample_draft(
            "receipt-after-busy",
            IntakeKind::UserInput,
            "scope-busy",
            "req-busy-1",
            "waited for outer lock",
            5_000,
        ),
    );
    releaser.join().expect("join releaser");
    assert!(
        res.is_ok(),
        "short outer lock must succeed within busy_timeout: {res:?}"
    );
    assert!(
        start.elapsed() >= Duration::from_millis(180),
        "must have genuinely waited on outer SQLite lock"
    );

    // 3. Long reader impact on passive WAL checkpoint.
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture normalizes path via windows_extended_path"
    )]
    let reader = Connection::open_with_flags(
        windows_extended_path(&db),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open reader");
    reader
        .execute_batch("BEGIN; SELECT COUNT(*) FROM unified_intake;")
        .expect("start long reader");
    for i in 0..30 {
        store
            .accept_intake(
                &lease,
                &sample_draft(
                    &format!("receipt-wal-frame-{i}"),
                    IntakeKind::UserInput,
                    "scope-wal",
                    &format!("req-wal-{i}"),
                    &"w".repeat(4096),
                    6_000 + i,
                ),
            )
            .expect("write wal frame");
    }
    let blocked_cp = store
        .checkpoint_passive_if_needed(0)
        .expect("checkpoint under long reader");
    assert!(blocked_cp.executed);
    assert!(
        blocked_cp.busy
            || blocked_cp.checkpointed_frames < blocked_cp.log_frames,
        "long reader must prevent full WAL truncation: {blocked_cp:?}"
    );
    reader.execute_batch("COMMIT;").expect("end long reader");
    drop(reader);

    let clean_cp = store
        .checkpoint_passive_if_needed(0)
        .expect("checkpoint after reader exit");
    assert!(clean_cp.executed);
    assert!(
        !clean_cp.busy,
        "checkpoint must clear once long reader exits: {clean_cp:?}"
    );
    lease.mark_clean_exit(&store).expect("clean exit");
}

#[test]
fn r10_claim_interrupted_v9_rolls_back_then_fences_stale_v8() {
    let dir = ScratchDir::new("r10-v9");
    let db = dir.path("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::generate(),
        HostImmutableConfig::default(),
    )
    .unwrap();
    drop(store);
    let conn = open_raw_sqlite(&db);
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(8_i64),
    )
    .unwrap();
    let triggers=conn.prepare("SELECT name FROM sqlite_master WHERE type='trigger' AND name GLOB 'v9_*'").unwrap()
        .query_map([],|r|r.get::<_,String>(0)).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
    for name in triggers {
        conn.execute_batch(&format!("DROP TRIGGER {name}")).unwrap();
    }
    conn.execute_batch("DROP TABLE receipt_snapshots; DROP INDEX work_by_session; DELETE FROM schema_migrations WHERE version=9;
        UPDATE schema_meta SET current_version=8,min_reader_version=8;
        CREATE TRIGGER interrupt_v9 BEFORE INSERT ON schema_migrations WHEN NEW.version=9 BEGIN SELECT RAISE(ABORT,'interrupt v9');END;").unwrap();
    let open = || {
        RuntimeStore::open(
            &db,
            BootId::generate(),
            HostImmutableConfig::default(),
        )
    };
    assert!(open().unwrap_err().to_string().contains("interrupt v9"));
    assert_eq!(
        conn.query_row("SELECT current_version FROM schema_meta", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        8
    );
    assert_eq!(
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name='receipt_snapshots'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    conn.execute_batch("DROP TRIGGER interrupt_v9;").unwrap();
    let store = open().unwrap();
    assert_eq!(store.schema_metadata().min_reader_version, 9);
    for sql in [
        "UPDATE runtime_revisions SET visible_revision=2",
        "INSERT INTO work_queue VALUES('stale','s',NULL,'queued',0,NULL,'{}',1,1)",
    ] {
        assert!(
            conn.execute(sql, [])
                .unwrap_err()
                .to_string()
                .contains("v9 store writer")
        );
    }
}

#[test]
fn r10_claim_full_queue_rollback_releases_slot_and_fences_retry()
-> Result<(), StoreError> {
    let dir = ScratchDir::new("r10-full");
    let db = dir.path("runtime.sqlite");
    let store = RuntimeStore::open(
        &db,
        BootId::generate(),
        HostImmutableConfig::default(),
    )?
    .with_intake_clock(|| 1);
    let (lease, _) = store.acquire_execution_authority()?;
    let mut draft =
        sample_draft("work", IntakeKind::Work, "home", "req", "body", 1);
    draft.session_id = Some(SessionId::new("worker")?);
    store.accept_intake(&lease, &draft)?;
    let req = IntakeClaimRequest {
        receipt_id: draft.receipt_id.clone(),
        session_id: draft.session_id.clone(),
        submission_id: Some("sub".into()),
        slot: Some(WorkSlotId::new(0)?),
        lease_until_ms: 1000,
        now_ms: 2,
    };
    let IntakeClaimOutcome::Claimed(first) =
        store.claim_intake(&lease, &req)?
    else {
        panic!("first claim")
    };
    let id = &draft.receipt_id;
    let attempt = first.attempt_id.as_ref().expect("issued attempt");
    assert!(
        store
            .reconcile_pending_work(&lease, id, IntakeStatus::Completed)
            .is_err()
    );
    for i in 0..16 {
        let key = format!("queued-{i}");
        store.accept_intake(
            &lease,
            &sample_draft(&key, IntakeKind::Work, "home", &key, "body", 1),
        )?;
    }
    store.rollback_unstarted_intake(&lease, id, attempt)?;
    assert_eq!(store.pending_work_count()?, 16);
    assert_eq!(store.list_running_work_items()?, [] as [WorkQueueItem; 0]);
    assert_eq!(
        store.get_intake(id)?.expect("receipt").status,
        IntakeStatus::Failed
    );
    assert!(matches!(
        store.requeue_failed_work(&lease, id, attempt),
        Err(StoreError::QueueFull { .. })
    ));
    let other = ReceiptId::new("queued-0")?;
    store.reconcile_pending_work(&lease, &other, IntakeStatus::Cancelled)?;
    assert!(
        store
            .reconcile_pending_work(&lease, &other, IntakeStatus::Completed)
            .is_err()
    );
    store.requeue_failed_work(&lease, id, attempt)?;
    let IntakeClaimOutcome::Claimed(second) =
        store.claim_intake(&lease, &req)?
    else {
        panic!("retry")
    };
    assert_ne!(first.attempt_id, second.attempt_id);
    assert!(
        store
            .rollback_unstarted_intake(&lease, id, attempt)
            .is_err()
    );
    assert_eq!(store.get_intake(id)?.expect("unchanged"), *second);
    lease.mark_clean_exit(&store)?;
    Ok(())
}
