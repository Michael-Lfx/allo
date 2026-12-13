//! Black-box integration tests for immutable CAS storage, quota isolation, GC,
//! and 5-step crash-resumable rollback execution.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use flowy_agent_store::{
    BootId, CasStore, CheckOutcome, ContentDigest,
    DEFAULT_ROLLBACK_RESERVE_BYTES, DEFAULT_TOTAL_QUOTA_BYTES,
    HostImmutableConfig, NamedCheckOutcome, QuotaReservationKind,
    RollbackError, RollbackExecutor, RollbackPlanState, RollbackStepOutcome,
    RunId, RuntimeStore, StoreError, TaskId, VerifyReportRecord,
    WalIntentState, WalSeq,
};
use flowy_core::persistence::atomic_write_durable;

struct ScratchWorkspace(PathBuf);

#[expect(clippy::expect_used, reason = "integration test helper")]
impl ScratchWorkspace {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-cas-rb-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch workspace");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn open_stack(
        &self,
        boot: &str,
    ) -> (Arc<RuntimeStore>, CasStore, RollbackExecutor) {
        let store = Arc::new(
            RuntimeStore::open(
                self.path("runtime.sqlite3"),
                BootId::new(boot).expect("valid boot"),
                HostImmutableConfig::default(),
            )
            .expect("open runtime store"),
        );
        let cas = CasStore::for_workspace(&self.0, Arc::clone(&store))
            .expect("open cas");
        let exec = RollbackExecutor::new(cas.clone());
        (store, cas, exec)
    }
}

impl Drop for ScratchWorkspace {
    fn drop(&mut self) {
        // Clear read-only flags inside workspace root & .flowy/cas so Windows temp cleanup succeeds.
        #[cfg(windows)]
        {
            let cas_dir = self.0.join(".flowy").join("cas");
            for dir in [&cas_dir, &self.0] {
                if let Ok(entries) = fs::read_dir(dir) {
                    for entry in entries.flatten() {
                        if let Ok(meta) = entry.metadata() {
                            let mut perms = meta.permissions();
                            if perms.readonly() {
                                #[expect(
                                    clippy::permissions_set_readonly_false,
                                    reason = "Windows test teardown clears read-only test files before remove_dir_all"
                                )]
                                perms.set_readonly(false);
                                let _ =
                                    fs::set_permissions(entry.path(), perms);
                            }
                        }
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn apply_committed_edit(
    exec: &RollbackExecutor,
    task_id: &TaskId,
    target: &std::path::Path,
    new_bytes: &[u8],
) -> WalSeq {
    let wal = exec
        .record_prepared_mutation(task_id, target, None)
        .expect("record prepared mutation");
    atomic_write_durable(target, new_bytes).expect("atomic write durable");
    let after = ContentDigest::from_bytes(new_bytes);
    exec.commit_mutation(task_id, wal.wal_seq, after)
        .expect("commit mutation");
    wal.wal_seq
}

#[test]
fn cas_backup_is_readonly_immutable_and_never_hardlinks_mutable_source() {
    let ws = ScratchWorkspace::new("no-hardlink");
    let (_, cas, _) = ws.open_stack("boot-1");

    let doc = ws.path("budget.xlsx");
    fs::write(&doc, b"v0-original-workbook").expect("write original");

    let rec = cas
        .backup_file(&doc, QuotaReservationKind::RollbackPinned)
        .expect("backup file");
    let cas_path = cas.object_path(&rec.digest);
    assert!(flowy_core::fs::exists(&cas_path).unwrap_or(false));
    assert!(
        fs::metadata(&cas_path)
            .expect("cas meta")
            .permissions()
            .readonly(),
        "CAS object must be marked read-only"
    );

    // Mutate the original source file IN-PLACE (simulating Excel / O_TRUNC edit).
    let mut handle = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&doc)
        .expect("reopen source for in-place write");
    handle
        .write_all(b"v1-in-place-overwrite")
        .expect("in-place write");
    drop(handle);

    // Immutable CAS snapshot must remain byte-for-byte intact.
    assert_eq!(
        fs::read(&cas_path).expect("read cas"),
        b"v0-original-workbook"
    );
    assert_eq!(
        cas.verify_object(&rec.digest).expect("verify cas"),
        b"v0-original-workbook".len() as u64
    );

    // Hostile: symlink source must fail closed.
    let link = ws.path("escape-link.xlsx");
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&doc, &link);
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_file(&doc, &link);
    if link_res.is_ok() {
        assert!(
            cas.backup_file(&link, QuotaReservationKind::Regular)
                .is_err(),
            "symlink source must be rejected fail-closed"
        );
    }
}

#[test]
fn cas_gc_runs_refcount_valve_before_capacity_valve_and_protects_pinned() {
    let ws = ScratchWorkspace::new("gc-valves");
    let (_, cas, _) = ws.open_stack("boot-gc");

    let stale = cas
        .store_bytes(
            b"unreferenced-blob-payload",
            QuotaReservationKind::Regular,
        )
        .expect("store stale");
    let live = cas
        .store_bytes(b"live-referenced-blob", QuotaReservationKind::Regular)
        .expect("store live");
    let pinned = cas
        .store_bytes(
            b"rollback-pinned-blob",
            QuotaReservationKind::RollbackPinned,
        )
        .expect("store pinned");

    assert_eq!(cas.release_ref(&stale.digest).expect("release stale"), 0);

    // Run GC with 0-byte capacity watermark: Phase 1 must collect `stale` ONLY,
    // while `live` (ref_count=1) and `pinned` (rollback reserve) stay protected.
    let report = cas.collect_garbage(0).expect("collect garbage");
    assert_eq!(report.unreferenced_reclaimed, 1);
    assert_eq!(report.reclaimed_bytes, stale.byte_len);
    assert_eq!(report.retained_protected_objects, 2);
    assert_eq!(report.remaining_over_capacity_bytes, live.byte_len);

    assert!(
        !flowy_core::fs::exists(cas.object_path(&stale.digest))
            .unwrap_or(false)
    );
    assert!(cas.get_object(&stale.digest).expect("query").is_none());
    assert!(
        flowy_core::fs::exists(cas.object_path(&live.digest)).unwrap_or(false)
    );
    assert!(
        flowy_core::fs::exists(cas.object_path(&pinned.digest))
            .unwrap_or(false)
    );

    assert!(
        cas.release_rollback_pin(&pinned.digest)
            .expect("release pin")
    );
    assert!(
        !flowy_core::fs::exists(cas.object_path(&pinned.digest))
            .unwrap_or(false)
    );
    assert_eq!(cas.quota_snapshot().expect("snap").used_rollback_bytes, 0);
}

#[test]
fn five_edits_and_crash_at_third_prepared_intent_rollback_with_zero_false_positives()
 {
    let ws = ScratchWorkspace::new("five-edits-crash");

    // Part A: 5 sequential committed edits on the same file, partial + full undo.
    {
        let (_, _, exec) = ws.open_stack("boot-a");
        let task = TaskId::new("task-5-edits").expect("valid");
        let file = ws.path("report.md");
        fs::write(&file, b"version-0").expect("seed v0");

        for step in 1_u64..=5 {
            let seq = apply_committed_edit(
                &exec,
                &task,
                &file,
                format!("version-{step}").as_bytes(),
            );
            assert_eq!(seq, WalSeq::new(step));
        }
        assert_eq!(fs::read(&file).expect("read v5"), b"version-5");

        let partial = exec
            .plan_rollback(&task, WalSeq::new(2))
            .expect("plan rollback to seq 2");
        let report_partial =
            exec.execute_plan(&partial.plan_id).expect("exec partial");
        assert_eq!(report_partial.plan.state, RollbackPlanState::Completed);
        assert_eq!(report_partial.steps_executed, 3);
        assert_eq!(fs::read(&file).expect("read v2"), b"version-2");

        let full = exec
            .plan_rollback(&task, WalSeq::ZERO)
            .expect("plan rollback to 0");
        let report_full = exec.execute_plan(&full.plan_id).expect("exec full");
        assert_eq!(report_full.plan.state, RollbackPlanState::Completed);
        assert_eq!(fs::read(&file).expect("read v0"), b"version-0");
    }

    // Part B: 2 committed edits + 3rd edit hard-killed right at Prepared intent (before rename).
    let crash_task = TaskId::new("task-crash-3rd").expect("valid");
    let crash_file = ws.path("sheet.csv");
    fs::write(&crash_file, b"row-0").expect("seed crash file");
    {
        let (_, _, exec) = ws.open_stack("boot-b1");
        apply_committed_edit(&exec, &crash_task, &crash_file, b"row-1");
        apply_committed_edit(&exec, &crash_task, &crash_file, b"row-2");
        let prep3 = exec
            .record_prepared_mutation(&crash_task, &crash_file, None)
            .expect("record 3rd prepared intent");
        assert_eq!(prep3.wal_seq, WalSeq::new(3));
        assert_eq!(prep3.intent_state, WalIntentState::Prepared);
        // Simulate abrupt process kill before disk write / commit.
    }

    // Restart with a fresh BootId and rollback cleanly with 0 false positives.
    {
        let (store, _, exec) = ws.open_stack("boot-b2");
        let plan = exec
            .plan_rollback(&crash_task, WalSeq::ZERO)
            .expect("plan post-crash rollback");
        let report = exec
            .execute_plan(&plan.plan_id)
            .expect("execute post-crash");
        assert_eq!(report.plan.state, RollbackPlanState::Completed);
        assert_eq!(report.steps_executed, 3);
        assert_eq!(fs::read(&crash_file).expect("read restored"), b"row-0");
        let wal = store.list_mutation_wal(&crash_task).expect("list wal");
        assert!(
            wal.iter()
                .all(|e| e.intent_state == WalIntentState::RolledBack),
            "all 3 WAL entries must transition to rolled_back"
        );
    }

    // Part C: 3rd edit crashes AFTER disk rename landed but BEFORE commit_mutation ran.
    let post_rename_task =
        TaskId::new("task-crash-post-rename").expect("valid");
    let post_file = ws.path("post.csv");
    fs::write(&post_file, b"orig").expect("seed");
    {
        let (_, _, exec) = ws.open_stack("boot-c1");
        apply_committed_edit(&exec, &post_rename_task, &post_file, b"edit-1");
        apply_committed_edit(&exec, &post_rename_task, &post_file, b"edit-2");
        let _prep3 = exec
            .record_prepared_mutation(&post_rename_task, &post_file, None)
            .expect("record prepared 3");
        atomic_write_durable(&post_file, b"edit-3-uncommitted")
            .expect("write 3");
        // Killed before commit_mutation!
    }
    {
        let (store, cas, exec) = ws.open_stack("boot-c2");
        let plan = exec
            .plan_rollback(&post_rename_task, WalSeq::ZERO)
            .expect("plan");
        // Ordinary undo MUST fail closed when post-rename crash left no verified after_sha256.
        let ordinary_err = exec.execute_plan(&plan.plan_id).expect_err(
            "unverified post-rename Prepared must fail closed on ordinary undo",
        );
        assert!(
            matches!(
                ordinary_err,
                RollbackError::PreparedContentUnverified { .. }
            ),
            "expected PreparedContentUnverified, got {ordinary_err:?}"
        );
        assert_eq!(
            fs::read(&post_file).expect("unverified bytes preserved"),
            b"edit-3-uncommitted"
        );
        assert_eq!(
            store.list_mutation_wal(&post_rename_task).expect("wal")[2]
                .intent_state,
            WalIntentState::Prepared
        );

        // Explicit conflict-preserving recovery saves current bytes to a sibling copy,
        // restores original pre-image, and frees rollback quota cleanly to 0 B.
        let recovery_plan = exec
            .plan_rollback(&post_rename_task, WalSeq::ZERO)
            .expect("plan recovery");
        let report = exec
            .execute_plan_preserving_conflicts(&recovery_plan.plan_id)
            .expect("conflict-preserving rollback");
        assert_eq!(report.plan.state, RollbackPlanState::Completed);
        assert_eq!(report.preserved_copies.len(), 1);
        assert_eq!(
            fs::read(&report.preserved_copies[0].copy_path)
                .expect("read preserved conflict copy"),
            b"edit-3-uncommitted"
        );
        assert_eq!(fs::read(&post_file).expect("restored"), b"orig");
        assert_eq!(cas.quota_snapshot().expect("quota").used_rollback_bytes, 0);
    }
}

#[test]
fn full_regular_quota_at_99_percent_still_rolls_back_via_isolated_reserve() {
    let ws = ScratchWorkspace::new("quota-99");
    let (store, cas, exec) = ws.open_stack("boot-quota");

    let regular_cap =
        DEFAULT_TOTAL_QUOTA_BYTES - DEFAULT_ROLLBACK_RESERVE_BYTES;
    let almost_full = regular_cap.saturating_sub(16);
    store
        .with_short_write_tx(|tx| {
            tx.reserve_quota_bytes(
                QuotaReservationKind::Regular,
                almost_full,
                1_000,
            )
        })
        .expect("fill 99.9999% regular quota");

    let snap = cas.quota_snapshot().expect("snapshot");
    assert_eq!(snap.available_regular_bytes(), 16);
    assert_eq!(
        snap.available_rollback_bytes(),
        DEFAULT_ROLLBACK_RESERVE_BYTES
    );

    // Regular write exceeding remaining 16 bytes fails closed with QuotaExceeded.
    let regular_err = cas
        .store_bytes(&[b'x'; 128], QuotaReservationKind::Regular)
        .expect_err("regular write must fail closed when regular quota full");
    assert!(matches!(regular_err, StoreError::QuotaExceeded { .. }));

    // Rollback-pinned backup and full rollback succeed via isolated rollback_reserve_bytes.
    let task = TaskId::new("task-quota-rb").expect("valid");
    let doc = ws.path("important.docx");
    let original = vec![b'A'; 4096];
    let updated = vec![b'B'; 4096];
    fs::write(&doc, &original).expect("seed doc");

    apply_committed_edit(&exec, &task, &doc, &updated);
    assert_eq!(fs::read(&doc).expect("updated"), updated);

    let plan = exec
        .plan_rollback(&task, WalSeq::ZERO)
        .expect("plan rollback");
    let report = exec.execute_plan(&plan.plan_id).expect("execute rollback");
    assert_eq!(report.plan.state, RollbackPlanState::Completed);
    assert_eq!(fs::read(&doc).expect("restored"), original);
}

#[test]
fn three_file_mid_rollback_crash_resumes_cleanly_after_restart_and_detects_external_tamper()
 {
    let ws = ScratchWorkspace::new("three-file-resume");
    let task = TaskId::new("task-3-files").expect("valid");
    let f1 = ws.path("alpha.txt");
    let f2 = ws.path("beta.txt");
    let f3 = ws.path("gamma.txt");
    let created = ws.path("new_file.txt");

    fs::write(&f1, b"alpha-v0").expect("seed f1");
    fs::write(&f2, b"beta-v0").expect("seed f2");
    fs::write(&f3, b"gamma-v0").expect("seed f3");

    let plan_id = {
        let (_, _, exec) = ws.open_stack("boot-r1");
        apply_committed_edit(&exec, &task, &f1, b"alpha-v1");
        apply_committed_edit(&exec, &task, &f2, b"beta-v1");
        apply_committed_edit(&exec, &task, &f3, b"gamma-v1");
        apply_committed_edit(&exec, &task, &created, b"created-v1");
        assert!(flowy_core::fs::exists(&created).unwrap_or(false));

        let plan = exec.plan_rollback(&task, WalSeq::ZERO).expect("plan");
        // Step 1: removes newly created file (seq 4).
        let s1 = exec.execute_next_step(&plan.plan_id).expect("step 1");
        assert!(
            matches!(s1, RollbackStepOutcome::Stepped { wal_seq, .. } if wal_seq == WalSeq::new(4))
        );
        assert!(!flowy_core::fs::exists(&created).unwrap_or(false));

        // Step 2: restores gamma.txt (seq 3).
        let s2 = exec.execute_next_step(&plan.plan_id).expect("step 2");
        assert!(
            matches!(s2, RollbackStepOutcome::Stepped { wal_seq, .. } if wal_seq == WalSeq::new(3))
        );
        assert_eq!(fs::read(&f3).expect("gamma restored"), b"gamma-v0");

        // Simulate crash AFTER beta.txt (seq 2) was already renamed on disk, BEFORE SQLite Step 5 ran!
        atomic_write_durable(&f2, b"beta-v0")
            .expect("simulate post-rename crash on f2");
        plan.plan_id
    };

    // Restart process under a new BootId and resume incomplete rollback plans.
    {
        let (_, _, exec) = ws.open_stack("boot-r2");
        let incomplete = exec.list_incomplete_plans().expect("list incomplete");
        assert_eq!(incomplete.len(), 1);
        assert_eq!(incomplete[0].plan_id, plan_id);
        assert_eq!(incomplete[0].state, RollbackPlanState::InProgress);
        assert_eq!(incomplete[0].current_wal_seq, WalSeq::new(2));

        let resumed = exec.resume_incomplete_plans().expect("resume plans");
        assert_eq!(resumed.len(), 1);
        assert_eq!(resumed[0].plan.state, RollbackPlanState::Completed);
        assert_eq!(resumed[0].steps_executed, 2);
        // Only f1 required disk rewrite; f2 was idempotently recognized as already restored!
        assert_eq!(resumed[0].files_mutated, 1);

        assert_eq!(
            exec.list_incomplete_plans().expect("none left"),
            Vec::new()
        );
        assert_eq!(fs::read(&f1).expect("f1"), b"alpha-v0");
        assert_eq!(fs::read(&f2).expect("f2"), b"beta-v0");
        assert_eq!(fs::read(&f3).expect("f3"), b"gamma-v0");
        assert!(!flowy_core::fs::exists(&created).unwrap_or(false));
    }

    // Hostile: external user edit after commit must fail closed without clobbering user bytes.
    {
        let (_, _, exec) = ws.open_stack("boot-r3");
        let tamper_task = TaskId::new("task-tamper").expect("valid");
        let target = ws.path("manual.txt");
        fs::write(&target, b"base").expect("seed");
        apply_committed_edit(&exec, &tamper_task, &target, b"agent-edit");
        fs::write(&target, b"user-manual-edit").expect("external edit");

        let plan = exec
            .plan_rollback(&tamper_task, WalSeq::ZERO)
            .expect("plan");
        let err = exec
            .execute_plan(&plan.plan_id)
            .expect_err("external modification must fail closed");
        assert!(matches!(
            err,
            RollbackError::TargetModifiedExternally { .. }
        ));
        assert_eq!(fs::read(&target).expect("preserved"), b"user-manual-edit");
        assert_eq!(
            exec.get_plan(&plan.plan_id)
                .expect("query")
                .expect("exists")
                .state,
            RollbackPlanState::Failed
        );
    }
}

#[test]
fn cas_mixed_regular_and_rollback_pin_release_in_both_orders_leaves_zero_quota_leak()
 {
    let ws = ScratchWorkspace::new("mixed-pin-orders");
    let (_, cas, _) = ws.open_stack("boot-mixed");

    // Order A: Regular store -> RollbackPinned promotion -> release_rollback_pin -> release_ref -> GC.
    let payload_a = b"shared-payload-order-a";
    let reg_a = cas
        .store_bytes(payload_a, QuotaReservationKind::Regular)
        .expect("store regular a");
    let pin_a = cas
        .store_bytes(payload_a, QuotaReservationKind::RollbackPinned)
        .expect("promote pin a");
    assert_eq!(reg_a.digest, pin_a.digest);
    assert_eq!(pin_a.ref_count, 2);
    assert!(pin_a.pinned_for_rollback);
    let snap = cas.quota_snapshot().expect("snap after promotion");
    assert_eq!(snap.used_regular_bytes, 0);
    assert_eq!(snap.used_rollback_bytes, payload_a.len() as u64);

    // Release rollback pin FIRST (ref_count 2 -> 1, stays on disk), then release regular ref (1 -> 0).
    assert!(!cas.release_rollback_pin(&pin_a.digest).expect("rel pin a"));
    assert_eq!(cas.release_ref(&reg_a.digest).expect("rel reg a"), 0);
    let gc_a = cas.collect_garbage(0).expect("gc order a");
    assert_eq!(gc_a.unreferenced_reclaimed, 1);
    assert_eq!(gc_a.reclaimed_bytes, payload_a.len() as u64);
    assert!(
        !flowy_core::fs::exists(cas.object_path(&pin_a.digest))
            .unwrap_or(false)
    );
    let snap_after_a = cas.quota_snapshot().expect("snap after gc a");
    assert_eq!(snap_after_a.used_regular_bytes, 0);
    assert_eq!(snap_after_a.used_rollback_bytes, 0);

    // Order B: Regular store -> RollbackPinned promotion -> release_ref -> release_rollback_pin.
    let payload_b = b"shared-payload-order-b";
    let reg_b = cas
        .store_bytes(payload_b, QuotaReservationKind::Regular)
        .expect("store regular b");
    let pin_b = cas
        .store_bytes(payload_b, QuotaReservationKind::RollbackPinned)
        .expect("promote pin b");
    assert_eq!(cas.release_ref(&reg_b.digest).expect("rel reg b"), 1);
    assert!(cas.release_rollback_pin(&pin_b.digest).expect("rel pin b"));
    assert!(
        !flowy_core::fs::exists(cas.object_path(&pin_b.digest))
            .unwrap_or(false)
    );
    let snap_after_b = cas.quota_snapshot().expect("snap after order b");
    assert_eq!(snap_after_b.used_regular_bytes, 0);
    assert_eq!(snap_after_b.used_rollback_bytes, 0);
}

#[test]
fn rollback_and_cas_reject_traversal_unc_device_and_ancestor_junction() {
    let ws = ScratchWorkspace::new("lexical-and-junction");
    let (_, cas, exec) = ws.open_stack("boot-hostile");
    let task = TaskId::new("task-hostile-paths").expect("task");

    for bad in [
        ws.path("sub/../escape.txt"),
        ws.path("./dot.txt"),
        PathBuf::from(r"\\attacker-smb\share\doc.xlsx"),
        PathBuf::from("//attacker-smb/share/doc.xlsx"),
        PathBuf::from(r"\??\C:\Windows\win.ini"),
        PathBuf::from(r"\\.\C:\Windows\win.ini"),
        ws.path("CON.txt"),
        ws.path("CONIN$"),
        ws.path("CON:stream"),
    ] {
        let err = exec
            .record_prepared_mutation(&task, &bad, None)
            .expect_err("hostile lexical path must fail closed before I/O");
        assert!(
            matches!(err, RollbackError::UnsafeTargetPath(..)),
            "expected UnsafeTargetPath for '{}', got {err:?}",
            bad.display()
        );
    }

    // Ancestor symlink (Unix) or NTFS junction (Windows, no Developer Mode needed).
    let outside = ScratchWorkspace::new("outside-junc");
    let outside_doc = outside.path("target.xlsx");
    fs::write(&outside_doc, b"outside-secret").expect("seed outside");
    let link_dir = ws.path("junc-parent");
    #[cfg(unix)]
    let created = std::os::unix::fs::symlink(&outside.0, &link_dir).is_ok();
    #[cfg(windows)]
    let created = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_dir)
            .arg(&outside.0)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success())
    };
    assert!(created, "must create ancestor symlink or NTFS junction");

    let via_junc = link_dir.join("target.xlsx");
    assert!(
        cas.backup_file(&via_junc, QuotaReservationKind::RollbackPinned)
            .is_err(),
        "CasStore::backup_file must reject ancestor junction/symlink"
    );
    let rb_err = exec
        .record_prepared_mutation(&task, &via_junc, None)
        .expect_err("RollbackExecutor must reject ancestor junction/symlink");
    assert!(matches!(rb_err, RollbackError::UnsafeTargetPath(..)));
}

#[test]
fn cas_concurrent_store_and_gc_preserve_disk_before_db_invariant() {
    let ws = ScratchWorkspace::new("concurrent-gc-store");
    let (_, cas, _) = ws.open_stack("boot-conc");
    let payload = b"shared-concurrent-cas-payload-v1";
    let digest = ContentDigest::from_bytes(payload);

    let cas_writer = cas.clone();
    let cas_gc = cas.clone();
    let writer = std::thread::spawn(move || {
        for _ in 0..40 {
            let rec = cas_writer
                .store_bytes(payload, QuotaReservationKind::Regular)
                .expect("concurrent store_bytes");
            assert!(
                flowy_core::fs::is_file(cas_writer.object_path(&rec.digest)),
                "CAS file must exist on disk whenever DB row is committed"
            );
            let _ = cas_writer.release_ref(&rec.digest).expect("release ref");
        }
    });
    let reaper = std::thread::spawn(move || {
        for _ in 0..40 {
            let _ = cas_gc.collect_garbage(0).expect("concurrent gc");
        }
    });
    writer.join().expect("writer thread");
    reaper.join().expect("reaper thread");

    // Re-storing after concurrent GC leaves both DB row and verified disk file intact.
    let final_rec = cas
        .store_bytes(payload, QuotaReservationKind::RollbackPinned)
        .expect("final store_bytes");
    assert_eq!(final_rec.digest, digest);
    assert_eq!(
        cas.verify_object(&digest).expect("verify final cas object"),
        payload.len() as u64
    );
}

#[test]
fn post_rollback_save_verify_report_stays_fresh_and_ignores_rolled_back_wal() {
    let ws = ScratchWorkspace::new("post-rb-save-verify");
    let (store, _, exec) = ws.open_stack("boot-post-rb");

    // 1. Full rollback (`seq 1` -> `RolledBack`): a new `wal_seq = 0` verify
    //    report (both path-scoped and unbound) must persist Fresh, never
    //    `SubsequentWalWrite` poisoned by the rolled-back row.
    let task_full = TaskId::new("task-post-rb-full").expect("task id");
    let f1 = ws.path("deck.pptx");
    fs::write(&f1, b"v0-bytes").expect("seed f1");
    let seq1 = apply_committed_edit(&exec, &task_full, &f1, b"v1-bytes");
    assert_eq!(seq1, WalSeq::new(1));

    let plan_full = exec
        .plan_rollback(&task_full, WalSeq::ZERO)
        .expect("plan full rollback");
    exec.execute_plan(&plan_full.plan_id)
        .expect("exec full rollback");
    assert_eq!(fs::read(&f1).expect("read f1"), b"v0-bytes");

    let f1_str = f1.to_string_lossy();
    let rec_scoped = VerifyReportRecord {
        run_id: RunId::new("run-post-rb-scoped").expect("run id"),
        task_id: task_full,
        artifact_sha256: ContentDigest::from_bytes(b"v0-bytes"),
        wal_seq: WalSeq::ZERO,
        outcomes: vec![NamedCheckOutcome {
            check_name: "ooxml_zip".to_owned(),
            outcome: CheckOutcome::Pass,
        }],
        stale_reason: None,
    };
    let saved_scoped = store
        .with_short_write_tx(|tx| {
            tx.save_verify_report_for_path(
                &rec_scoped,
                Some(f1_str.as_ref()),
                200,
            )
        })
        .expect("save post-rollback scoped report");
    assert!(
        saved_scoped.stale_reason.is_none() && saved_scoped.is_fully_passed(),
        "post-rollback path-scoped report must stay Fresh, got {saved_scoped:?}"
    );

    let rec_unbound = VerifyReportRecord {
        run_id: RunId::new("run-post-rb-unbound").expect("run id"),
        ..rec_scoped
    };
    let saved_unbound = store
        .with_short_write_tx(|tx| tx.save_verify_report(&rec_unbound, 201))
        .expect("save post-rollback unbound report");
    assert!(
        saved_unbound.stale_reason.is_none() && saved_unbound.is_fully_passed(),
        "post-rollback unbound report with zero active WAL rows must stay Fresh, got {saved_unbound:?}"
    );

    // 2. Partial rollback (`seq 1` Committed, `seq 2` -> `RolledBack`): a new
    //    report bound to `wal_seq = 1` must ignore rolled-back `seq 2`.
    let task_partial = TaskId::new("task-post-rb-partial").expect("task id");
    let f2 = ws.path("sheet.xlsx");
    fs::write(&f2, b"s0").expect("seed f2");
    assert_eq!(
        apply_committed_edit(&exec, &task_partial, &f2, b"s1"),
        WalSeq::new(1)
    );
    assert_eq!(
        apply_committed_edit(&exec, &task_partial, &f2, b"s2"),
        WalSeq::new(2)
    );
    let plan_partial = exec
        .plan_rollback(&task_partial, WalSeq::new(1))
        .expect("plan partial rollback");
    exec.execute_plan(&plan_partial.plan_id)
        .expect("exec partial rollback");
    assert_eq!(fs::read(&f2).expect("read f2"), b"s1");

    let f2_str = f2.to_string_lossy();
    let rec_seq1 = VerifyReportRecord {
        run_id: RunId::new("run-post-rb-seq1").expect("run id"),
        task_id: task_partial,
        artifact_sha256: ContentDigest::from_bytes(b"s1"),
        wal_seq: WalSeq::new(1),
        outcomes: vec![NamedCheckOutcome {
            check_name: "ooxml_zip".to_owned(),
            outcome: CheckOutcome::Pass,
        }],
        stale_reason: None,
    };
    let saved_seq1 = store
        .with_short_write_tx(|tx| {
            tx.save_verify_report_for_path(
                &rec_seq1,
                Some(f2_str.as_ref()),
                300,
            )
        })
        .expect("save post-partial-rollback seq1 report");
    assert!(
        saved_seq1.stale_reason.is_none() && saved_seq1.is_fully_passed(),
        "report bound to active seq 1 must ignore rolled-back seq 2, got {saved_seq1:?}"
    );
}

#[test]
fn resume_incomplete_plans_report_surfaces_completed_and_failed_tasks() {
    let ws = ScratchWorkspace::new("resume-report-partial");
    let (_, _, exec) = ws.open_stack("boot-resume-rep");

    let task_ok = TaskId::new("task-resume-ok").expect("task ok");
    let f_ok = ws.path("ok.txt");
    fs::write(&f_ok, b"ok-v0").expect("seed ok");
    apply_committed_edit(&exec, &task_ok, &f_ok, b"ok-v1");
    exec.plan_rollback(&task_ok, WalSeq::ZERO).expect("plan ok");

    let task_partial =
        TaskId::new("task-resume-partial").expect("task partial");
    let f_a = ws.path("a.txt");
    let f_b = ws.path("b.txt");
    fs::write(&f_a, b"a-v0").expect("seed a");
    fs::write(&f_b, b"b-v0").expect("seed b");
    apply_committed_edit(&exec, &task_partial, &f_a, b"a-v1");
    apply_committed_edit(&exec, &task_partial, &f_b, b"b-v1");
    fs::write(&f_a, b"a-external-tamper").expect("tamper a");
    exec.plan_rollback(&task_partial, WalSeq::ZERO)
        .expect("plan partial");

    let outcome = exec
        .resume_incomplete_plans_report()
        .expect("resume incomplete plans report");
    assert_eq!(outcome.completed.len(), 1);
    assert_eq!(outcome.completed[0].plan.task_id, task_ok);
    assert_eq!(outcome.failed_task_ids, vec![task_partial.clone()]);
    let affected: Vec<TaskId> = outcome.affected_task_ids().cloned().collect();
    assert_eq!(affected, vec![task_ok, task_partial]);
    assert_eq!(fs::read(&f_ok).expect("f_ok"), b"ok-v0");
    assert_eq!(fs::read(&f_b).expect("f_b"), b"b-v0");
    assert_eq!(fs::read(&f_a).expect("f_a"), b"a-external-tamper");
}

#[test]
fn publish_staged_repairs_zero_byte_and_corrupted_blobs_and_rejects_symlinks_fail_closed()
 {
    let ws = ScratchWorkspace::new("publish-staged-integrity");
    let (_, cas, exec) = ws.open_stack("boot-publish-integrity");

    // 1. Pre-existing 0-byte read-only CAS blob -> publish_staged detects and atomically repairs it.
    let zero_payload = b"original-workbook-payload-for-zero-repair";
    let zero_digest = ContentDigest::from_bytes(zero_payload);
    let zero_dst = cas.object_path(&zero_digest);
    fs::write(&zero_dst, b"").expect("seed 0-byte corrupt dst");
    {
        let mut perms = fs::metadata(&zero_dst).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&zero_dst, perms).expect("set readonly");
    }

    let repaired_zero = cas
        .store_bytes(zero_payload, QuotaReservationKind::RollbackPinned)
        .expect("store_bytes must repair pre-existing 0-byte dst");
    assert_eq!(repaired_zero.digest, zero_digest);
    assert_eq!(
        fs::read(&zero_dst).expect("read repaired zero dst"),
        zero_payload
    );
    assert_eq!(
        cas.verify_object(&zero_digest).expect("verify repaired"),
        zero_payload.len() as u64
    );
    assert!(
        fs::metadata(&zero_dst)
            .expect("repaired meta")
            .permissions()
            .readonly(),
        "repaired CAS object must remain read-only"
    );

    // Rollback against a file whose pre-existing CAS slot was 0-byte also repairs and restores cleanly.
    let target_doc = ws.path("repaired-doc.txt");
    let orig_bytes = b"rollback-source-bytes-v0";
    let orig_digest = ContentDigest::from_bytes(orig_bytes);
    fs::write(&target_doc, orig_bytes).expect("seed target doc");
    fs::write(cas.object_path(&orig_digest), b"")
        .expect("poison cas slot with 0-byte blob");
    let task = TaskId::new("task-zero-repair-rb").expect("valid task");
    apply_committed_edit(&exec, &task, &target_doc, b"mutated-v1");
    let plan = exec.plan_rollback(&task, WalSeq::ZERO).expect("plan");
    let rb = exec
        .execute_plan(&plan.plan_id)
        .expect("rollback succeeds via repaired CAS blob");
    assert_eq!(rb.plan.state, RollbackPlanState::Completed);
    assert_eq!(fs::read(&target_doc).expect("restored doc"), orig_bytes);

    // 2. Pre-existing same-length tampered read-only blob -> SHA-256 mismatch triggers atomic repair.
    let tamper_payload = b"same-length-verified-payload-v1";
    let tamper_digest = ContentDigest::from_bytes(tamper_payload);
    let tamper_dst = cas.object_path(&tamper_digest);
    let mut bad_bytes = tamper_payload.to_vec();
    bad_bytes[0] ^= 0xff;
    assert_eq!(bad_bytes.len(), tamper_payload.len());
    fs::write(&tamper_dst, &bad_bytes).expect("seed tampered same-len dst");
    {
        let mut perms = fs::metadata(&tamper_dst).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&tamper_dst, perms).expect("set readonly");
    }

    let repaired_tamper = cas
        .store_bytes(tamper_payload, QuotaReservationKind::Regular)
        .expect("store_bytes must repair same-length tampered dst");
    assert_eq!(repaired_tamper.digest, tamper_digest);
    assert_eq!(
        fs::read(&tamper_dst).expect("read repaired tamper dst"),
        tamper_payload
    );
    assert_eq!(
        cas.verify_object(&tamper_digest).expect("verify tamper"),
        tamper_payload.len() as u64
    );

    // 3. Hostile: directory / junction / symlink at `dst` MUST fail closed without clobbering target.
    let dir_payload = b"directory-collision-payload";
    let dir_digest = ContentDigest::from_bytes(dir_payload);
    let dir_dst = cas.object_path(&dir_digest);
    fs::create_dir(&dir_dst).expect("seed hostile directory at dst");
    assert!(
        cas.store_bytes(dir_payload, QuotaReservationKind::Regular)
            .is_err(),
        "directory at CAS dst must fail closed"
    );
    assert!(
        cas.get_object(&dir_digest).expect("q dir").is_none(),
        "failed publish must not persist cas_objects row"
    );
    assert!(
        flowy_core::fs::is_dir(&dir_dst),
        "directory at dst must not be deleted"
    );
    fs::remove_dir(&dir_dst).expect("cleanup dir dst");

    let outside = ScratchWorkspace::new("outside-cas-dst-target");
    let outside_dir = outside.path("target-dir");
    fs::create_dir_all(&outside_dir).expect("create outside dir");
    let outside_secret = outside_dir.join("secret.txt");
    fs::write(&outside_secret, b"outside-must-remain-intact")
        .expect("seed outside secret");

    let junc_payload = b"junction-symlink-collision-payload";
    let junc_digest = ContentDigest::from_bytes(junc_payload);
    let junc_dst = cas.object_path(&junc_digest);
    #[cfg(unix)]
    let junc_created =
        std::os::unix::fs::symlink(&outside_dir, &junc_dst).is_ok();
    #[cfg(windows)]
    let junc_created = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junc_dst)
            .arg(&outside_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success())
    };
    assert!(junc_created, "must create symlink or NTFS junction at dst");
    assert!(
        cas.store_bytes(junc_payload, QuotaReservationKind::Regular)
            .is_err(),
        "symlink/junction at CAS dst must fail closed"
    );
    assert!(
        cas.get_object(&junc_digest).expect("q junc").is_none(),
        "rejected symlink/junction must not create cas_objects row"
    );
    assert_eq!(
        fs::read(&outside_secret).expect("outside secret intact"),
        b"outside-must-remain-intact"
    );
    #[cfg(windows)]
    let _ = fs::remove_dir(&junc_dst);
    #[cfg(unix)]
    let _ = fs::remove_file(&junc_dst);

    // Also test file symlink at `dst` when OS permissions allow file symlinks.
    let file_link_payload = b"file-symlink-collision-payload";
    let file_link_digest = ContentDigest::from_bytes(file_link_payload);
    let file_link_dst = cas.object_path(&file_link_digest);
    #[cfg(unix)]
    let file_link_res =
        std::os::unix::fs::symlink(&outside_secret, &file_link_dst);
    #[cfg(windows)]
    let file_link_res =
        std::os::windows::fs::symlink_file(&outside_secret, &file_link_dst);
    if file_link_res.is_ok() {
        assert!(
            cas.store_bytes(file_link_payload, QuotaReservationKind::Regular)
                .is_err(),
            "file symlink at CAS dst must fail closed"
        );
        assert!(cas.get_object(&file_link_digest).expect("q fl").is_none());
        assert_eq!(
            fs::read(&outside_secret).expect("outside secret untouched"),
            b"outside-must-remain-intact"
        );
        let _ = fs::remove_file(&file_link_dst);
    }

    // 4. Leftover `.stage.<other_pid>.0.tmp` file does not block reopen/store/GC and
    //    must NOT be blindly deleted by GC without cross-process liveness/lock proof.
    let other_pid = std::process::id().wrapping_add(1);
    let other_tmp =
        ws.0.join(".flowy")
            .join("cas")
            .join(format!(".stage.{other_pid}.0.tmp"));
    fs::write(&other_tmp, b"interrupted-partial-stage")
        .expect("seed other-pid stage tmp");
    drop(exec);
    drop(cas);

    let (_, cas_reopened, _) = ws.open_stack("boot-publish-reopen");
    let fresh = cas_reopened
        .store_bytes(
            b"fresh-after-interrupted-stage",
            QuotaReservationKind::Regular,
        )
        .expect("store after interrupted tmp");
    assert_eq!(
        cas_reopened
            .verify_object(&fresh.digest)
            .expect("verify fresh"),
        fresh.byte_len
    );
    let _ = cas_reopened
        .collect_garbage(0)
        .expect("gc without blind sweep");
    assert!(
        flowy_core::fs::exists(&other_tmp).unwrap_or(false),
        "other-pid .stage.*.tmp must not be blindly deleted without cross-process exclusion"
    );
    let _ = fs::remove_file(&other_tmp);
}

#[test]
fn cross_workspace_shared_sha256_isolation_and_ref_idempotency() {
    let db_dir = ScratchWorkspace::new("xws-shared-db");
    let ws_a = ScratchWorkspace::new("xws-shared-a");
    let ws_b = ScratchWorkspace::new("xws-shared-b");
    let store = Arc::new(
        RuntimeStore::open(
            db_dir.path("shared_runtime.sqlite3"),
            BootId::new("boot-xws-iso").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("open shared store"),
    );
    let cas_a =
        CasStore::for_workspace(&ws_a.0, Arc::clone(&store)).expect("cas_a");
    let cas_b =
        CasStore::for_workspace(&ws_b.0, Arc::clone(&store)).expect("cas_b");

    // 1. Both workspaces store IDENTICAL content (Regular).
    let shared_bytes = b"identical-payload-across-two-workspaces";
    let rec_a = cas_a
        .store_bytes(shared_bytes, QuotaReservationKind::Regular)
        .expect("store in ws_a");
    let rec_b = cas_b
        .store_bytes(shared_bytes, QuotaReservationKind::Regular)
        .expect("store in ws_b");
    assert_eq!(rec_a.digest, rec_b.digest);
    assert_eq!(rec_b.ref_count, 2);
    assert!(
        flowy_core::fs::exists(cas_a.object_path(&rec_a.digest))
            .unwrap_or(false)
    );
    assert!(
        flowy_core::fs::exists(cas_b.object_path(&rec_b.digest))
            .unwrap_or(false)
    );
    assert_eq!(
        cas_a.quota_snapshot().expect("snap").used_regular_bytes,
        shared_bytes.len() as u64
    );

    // Release from ws_a + duplicate releases MUST be idempotent and NEVER steal ws_b's ref!
    assert_eq!(cas_a.release_ref(&rec_a.digest).expect("rel a 1"), 1);
    assert_eq!(cas_a.release_ref(&rec_a.digest).expect("rel a dup 2"), 1);
    assert_eq!(cas_a.release_ref(&rec_a.digest).expect("rel a dup 3"), 1);

    // GC on ws_a deletes ONLY ws_a's disk blob while keeping ws_b's blob and global metadata row!
    let gc_a = cas_a.collect_garbage(0).expect("gc ws_a");
    assert_eq!(gc_a.unreferenced_reclaimed, 1);
    assert_eq!(gc_a.retained_protected_objects, 1);
    assert!(
        !flowy_core::fs::exists(cas_a.object_path(&rec_a.digest))
            .unwrap_or(false),
        "ws_a blob must be removed after ws_a release + GC"
    );
    assert!(
        flowy_core::fs::exists(cas_b.object_path(&rec_b.digest))
            .unwrap_or(false),
        "ws_b blob MUST remain intact while ws_b still holds a ref"
    );
    assert_eq!(
        cas_b.verify_object(&rec_b.digest).expect("verify ws_b"),
        shared_bytes.len() as u64
    );
    assert_eq!(
        cas_b
            .get_object(&rec_b.digest)
            .expect("q")
            .expect("global row preserved")
            .ref_count,
        1
    );

    // Duplicate release on ws_a AFTER ws_a GC still must NOT steal ws_b's ref!
    assert_eq!(cas_a.release_ref(&rec_a.digest).expect("rel a post-gc"), 1);

    // Release from ws_b (with duplicate release safety) + GC cleans ws_b blob and global row.
    assert_eq!(cas_b.release_ref(&rec_b.digest).expect("rel b 1"), 0);
    assert_eq!(cas_b.release_ref(&rec_b.digest).expect("rel b dup 2"), 0);
    let gc_b = cas_b.collect_garbage(0).expect("gc ws_b");
    assert_eq!(gc_b.unreferenced_reclaimed, 1);
    assert_eq!(gc_b.reclaimed_bytes, shared_bytes.len() as u64);
    assert!(
        !flowy_core::fs::exists(cas_b.object_path(&rec_b.digest))
            .unwrap_or(false)
    );
    assert!(cas_b.get_object(&rec_b.digest).expect("q final").is_none());
    let snap_after_reg = cas_b.quota_snapshot().expect("snap final");
    assert_eq!(snap_after_reg.used_regular_bytes, 0);
    assert_eq!(snap_after_reg.used_rollback_bytes, 0);

    // 2. Cross-workspace mixed Regular (ws_a) + RollbackPinned (ws_b):
    //    ws_a releases WITHOUT running ws_a GC first, then ws_b releases its rollback pin,
    //    then ws_a runs GC -> ZERO orphan disk blob in ws_a and ZERO quota leak!
    let mixed_bytes = b"cross-workspace-mixed-regular-and-rollback-pin";
    let mix_a = cas_a
        .store_bytes(mixed_bytes, QuotaReservationKind::Regular)
        .expect("mix a");
    let mix_b = cas_b
        .store_bytes(mixed_bytes, QuotaReservationKind::RollbackPinned)
        .expect("mix b");
    assert_eq!(mix_a.digest, mix_b.digest);
    assert_eq!(cas_a.release_ref(&mix_a.digest).expect("rel mix a"), 1);
    // Duplicate release_rollback_pin from ws_b: first reclaims ws_b blob, second is no-op.
    assert!(
        cas_b
            .release_rollback_pin(&mix_b.digest)
            .expect("rel pin mix b")
    );
    assert!(
        !cas_b
            .release_rollback_pin(&mix_b.digest)
            .expect("dup rel pin mix b")
    );
    assert!(
        !flowy_core::fs::exists(cas_b.object_path(&mix_b.digest))
            .unwrap_or(false)
    );
    // ws_a's disk blob is still cleaned up cleanly when ws_a runs GC, and global metadata + quota hit 0!
    let gc_mix_a = cas_a.collect_garbage(0).expect("gc mix a");
    assert_eq!(gc_mix_a.unreferenced_reclaimed, 1);
    assert_eq!(gc_mix_a.reclaimed_bytes, mixed_bytes.len() as u64);
    assert!(
        !flowy_core::fs::exists(cas_a.object_path(&mix_a.digest))
            .unwrap_or(false)
    );
    assert!(cas_a.get_object(&mix_a.digest).expect("q mix").is_none());
    let snap_after_mix = cas_a.quota_snapshot().expect("snap mix");
    assert_eq!(snap_after_mix.used_regular_bytes, 0);
    assert_eq!(snap_after_mix.used_rollback_bytes, 0);

    // 3. Duplicate `release_rollback_pin` on same-workspace mixed Regular + RollbackPinned
    //    must NEVER steal the live Regular ref or unlink the live blob.
    let dup_pin_bytes = b"same-ws-mixed-dup-release-rollback-pin";
    let dp_reg = cas_a
        .store_bytes(dup_pin_bytes, QuotaReservationKind::Regular)
        .expect("dp reg");
    let dp_pin = cas_a
        .store_bytes(dup_pin_bytes, QuotaReservationKind::RollbackPinned)
        .expect("dp pin");
    assert_eq!(dp_reg.digest, dp_pin.digest);
    assert!(
        !cas_a
            .release_rollback_pin(&dp_pin.digest)
            .expect("rel pin 1")
    );
    assert!(
        !cas_a
            .release_rollback_pin(&dp_pin.digest)
            .expect("dup rel pin 2 must be no-op")
    );
    assert_eq!(
        cas_a
            .get_object(&dp_pin.digest)
            .expect("q dp")
            .expect("live regular row preserved")
            .ref_count,
        1
    );
    assert!(
        flowy_core::fs::exists(cas_a.object_path(&dp_pin.digest))
            .unwrap_or(false)
    );
    assert_eq!(
        cas_a
            .collect_garbage(0)
            .expect("gc dp")
            .unreferenced_reclaimed,
        0
    );
    assert!(
        flowy_core::fs::exists(cas_a.object_path(&dp_pin.digest))
            .unwrap_or(false)
    );
    assert_eq!(cas_a.release_ref(&dp_reg.digest).expect("rel dp reg"), 0);
    assert_eq!(
        cas_a
            .collect_garbage(0)
            .expect("gc dp final")
            .unreferenced_reclaimed,
        1
    );
    assert!(
        !flowy_core::fs::exists(cas_a.object_path(&dp_pin.digest))
            .unwrap_or(false)
    );

    // 4. Cross-workspace Regular(A) + RollbackPinned(B): calling `cas_a.release_rollback_pin`
    //    must return Ok(false) and preserve BOTH A's Regular ref/blob AND B's RollbackPinned ref.
    let cross_guard_bytes = b"cross-ws-regular-a-cannot-release-b-pin";
    let cg_a = cas_a
        .store_bytes(cross_guard_bytes, QuotaReservationKind::Regular)
        .expect("cg a");
    let cg_b = cas_b
        .store_bytes(cross_guard_bytes, QuotaReservationKind::RollbackPinned)
        .expect("cg b");
    assert_eq!(cg_a.digest, cg_b.digest);
    assert!(
        !cas_a
            .release_rollback_pin(&cg_a.digest)
            .expect("cas_a has no rollback pin to release")
    );
    assert_eq!(
        cas_a
            .get_object(&cg_a.digest)
            .expect("q cg")
            .expect("exists")
            .ref_count,
        2
    );
    assert!(
        flowy_core::fs::exists(cas_a.object_path(&cg_a.digest))
            .unwrap_or(false)
    );
    assert!(
        flowy_core::fs::exists(cas_b.object_path(&cg_b.digest))
            .unwrap_or(false)
    );
    assert_eq!(cas_a.release_ref(&cg_a.digest).expect("rel cg a"), 1);
    assert_eq!(
        cas_a
            .collect_garbage(0)
            .expect("gc cg a")
            .unreferenced_reclaimed,
        1
    );
    assert!(
        !flowy_core::fs::exists(cas_a.object_path(&cg_a.digest))
            .unwrap_or(false)
    );
    assert!(
        flowy_core::fs::exists(cas_b.object_path(&cg_b.digest))
            .unwrap_or(false)
    );
    assert!(cas_b.release_rollback_pin(&cg_b.digest).expect("rel cg b"));
    assert!(
        !flowy_core::fs::exists(cas_b.object_path(&cg_b.digest))
            .unwrap_or(false)
    );
    assert!(cas_b.get_object(&cg_b.digest).expect("q cg end").is_none());

    // 5. Duplicate `release_ref` on same-workspace mixed Regular + RollbackPinned
    //    must NEVER erode the active rollback pin or let GC delete the pinned blob.
    let dup_ref_bytes = b"same-ws-mixed-dup-release-ref-protects-pin";
    let dr_reg = cas_a
        .store_bytes(dup_ref_bytes, QuotaReservationKind::Regular)
        .expect("dr reg");
    let dr_pin = cas_a
        .store_bytes(dup_ref_bytes, QuotaReservationKind::RollbackPinned)
        .expect("dr pin");
    assert_eq!(dr_reg.digest, dr_pin.digest);
    assert_eq!(cas_a.release_ref(&dr_reg.digest).expect("rel dr 1"), 1);
    assert_eq!(
        cas_a
            .release_ref(&dr_reg.digest)
            .expect("dup rel dr 2 must not erode pin"),
        1
    );
    assert_eq!(
        cas_a
            .release_ref(&dr_reg.digest)
            .expect("dup rel dr 3 must not erode pin"),
        1
    );
    assert_eq!(
        cas_a
            .collect_garbage(0)
            .expect("gc dr")
            .unreferenced_reclaimed,
        0
    );
    assert!(
        flowy_core::fs::exists(cas_a.object_path(&dr_pin.digest))
            .unwrap_or(false),
        "pinned blob must survive duplicate release_ref + GC"
    );
    assert!(
        cas_a
            .release_rollback_pin(&dr_pin.digest)
            .expect("rel dr pin")
    );
    assert!(
        !flowy_core::fs::exists(cas_a.object_path(&dr_pin.digest))
            .unwrap_or(false)
    );
    let snap_final = cas_a.quota_snapshot().expect("snap final all");
    assert_eq!(snap_final.used_regular_bytes, 0);
    assert_eq!(snap_final.used_rollback_bytes, 0);
}

#[test]
fn cas_v3_root_ref_api_canonical_key_empty_blob_and_integrity_error_variant() {
    let db_dir = ScratchWorkspace::new("v3-api-db");
    let ws_a = ScratchWorkspace::new("v3-api-a");
    let ws_b = ScratchWorkspace::new("v3-api-b");
    let store = Arc::new(
        RuntimeStore::open(
            db_dir.path("runtime.sqlite3"),
            BootId::new("boot-v3-api").expect("valid boot"),
            HostImmutableConfig::default(),
        )
        .expect("open shared store"),
    );

    // 1. Canonical cas_root_key maps alternate path spellings for the same dir to one root row.
    let cas_a1 =
        CasStore::for_workspace(&ws_a.0, Arc::clone(&store)).expect("cas_a1");
    let dotted_cas = ws_a.0.join(".").join(".flowy").join("cas");
    let cas_a2 =
        CasStore::open(dotted_cas, Arc::clone(&store)).expect("cas_a2");
    assert_eq!(cas_a1.cas_root_key(), cas_a2.cas_root_key());

    #[cfg(windows)]
    {
        let raw_dir = ws_a.0.join(".flowy").join("cas");
        let canon = fs::canonicalize(&raw_dir).expect("canonicalize win cas");
        let cas_a_verbatim = CasStore::open(canon, Arc::clone(&store))
            .expect("open verbatim cas");
        assert_eq!(cas_a1.cas_root_key(), cas_a_verbatim.cas_root_key());

        let slashed =
            PathBuf::from(raw_dir.to_string_lossy().replace('\\', "/"));
        let cas_a_slashed = CasStore::open(slashed, Arc::clone(&store))
            .expect("open forward-slash cas");
        assert_eq!(cas_a1.cas_root_key(), cas_a_slashed.cas_root_key());

        let upper_case =
            PathBuf::from(raw_dir.to_string_lossy().to_uppercase());
        let cas_a_upper = CasStore::open(upper_case, Arc::clone(&store))
            .expect("open uppercase cas alias");
        assert_eq!(cas_a1.cas_root_key(), cas_a_upper.cas_root_key());
    }

    let cas_b =
        CasStore::for_workspace(&ws_b.0, Arc::clone(&store)).expect("cas_b");
    assert_ne!(cas_a1.cas_root_key(), cas_b.cas_root_key());

    let shared = b"root-ref-api-tracked-payload";
    let rec1 = cas_a1
        .store_bytes(shared, QuotaReservationKind::Regular)
        .expect("store a1");
    let rec2 = cas_a2
        .store_bytes(shared, QuotaReservationKind::RollbackPinned)
        .expect("store a2");
    let rec3 = cas_b
        .store_bytes(shared, QuotaReservationKind::RollbackPinned)
        .expect("store b");
    assert_eq!(rec1.digest, rec2.digest);
    assert_eq!(rec1.digest, rec3.digest);

    let root_a = cas_a1
        .get_root_ref(&rec1.digest)
        .expect("q root a")
        .expect("root a exists");
    assert_eq!(root_a.ref_count, 2);
    assert_eq!(root_a.rollback_pin_count, 1);
    let root_b = cas_b
        .get_root_ref(&rec1.digest)
        .expect("q root b")
        .expect("root b exists");
    assert_eq!(root_b.ref_count, 1);
    assert_eq!(root_b.rollback_pin_count, 1);
    assert_eq!(
        cas_a1.list_object_roots(&rec1.digest).expect("list").len(),
        2
    );

    // 2. Hostile non-regular dst returns structured StoreError::CasIntegrityFailed.
    let bad_payload = b"integrity-variant-payload";
    let bad_digest = ContentDigest::from_bytes(bad_payload);
    let bad_dst = cas_a1.object_path(&bad_digest);
    fs::create_dir(&bad_dst).expect("seed dir");
    let err = cas_a1
        .store_bytes(bad_payload, QuotaReservationKind::Regular)
        .expect_err("dir dst must return CasIntegrityFailed");
    assert!(
        matches!(err, StoreError::CasIntegrityFailed { .. }),
        "expected CasIntegrityFailed, got {err:?}"
    );
    fs::remove_dir(&bad_dst).expect("cleanup dir");

    // 3. Legitimate 0-byte empty payload deduplicates cleanly and repairs if tampered.
    let empty_rec = cas_a1
        .store_bytes(b"", QuotaReservationKind::Regular)
        .expect("store empty");
    let empty_dst = cas_a1.object_path(&empty_rec.digest);
    assert_eq!(
        cas_a1.verify_object(&empty_rec.digest).expect("verify 0"),
        0
    );
    let empty_dedup = cas_a1
        .store_bytes(b"", QuotaReservationKind::Regular)
        .expect("dedup empty");
    assert_eq!(empty_dedup.ref_count, 2);
    // Tamper the 0-byte blob with non-empty bytes -> next store repairs it back to 0 bytes.
    {
        let mut perms = fs::metadata(&empty_dst).expect("meta").permissions();
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "test clears read-only attribute to tamper the CAS blob before verifying atomic repair"
        )]
        perms.set_readonly(false);
        fs::set_permissions(&empty_dst, perms).expect("clear ro");
    }
    fs::write(&empty_dst, b"tampered-non-empty").expect("tamper empty dst");
    let empty_repaired = cas_a1
        .store_bytes(b"", QuotaReservationKind::Regular)
        .expect("repair tampered empty dst");
    assert_eq!(empty_repaired.ref_count, 3);
    assert_eq!(
        cas_a1
            .verify_object(&empty_rec.digest)
            .expect("verify repaired empty"),
        0
    );

    // 4. Hostile UNC / device / traversal / relative CAS roots fail closed in CasStore::open.
    for hostile in [
        PathBuf::from(r"\\attacker-smb\share\.flowy\cas"),
        PathBuf::from("//attacker-smb/share/.flowy/cas"),
        PathBuf::from(r"\??\C:\Windows\cas"),
        PathBuf::from(r"\\.\C:\cas"),
        PathBuf::from("rel/cas"),
        PathBuf::from("relative_cas"),
        ws_a.0.join("..").join("escape-cas"),
    ] {
        let open_err = CasStore::open(hostile, Arc::clone(&store))
            .expect_err("hostile CAS root must fail closed");
        assert!(
            matches!(open_err, StoreError::InvalidCapabilityPath { .. }),
            "expected InvalidCapabilityPath, got {open_err:?}"
        );
    }
}

const TWO_PROC_CAS_DIR_ENV: &str = "FLOWY_CAS_TWO_PROC_CAS_DIR";
const TWO_PROC_READY_ENV: &str = "FLOWY_CAS_TWO_PROC_READY";
const TWO_PROC_RELEASE_ENV: &str = "FLOWY_CAS_TWO_PROC_RELEASE";
const TWO_PROC_PAYLOAD: &[u8] =
    b"live-other-process-in-flight-cas-stage-payload";

struct ChildReapGuard(Option<std::process::Child>);

impl Drop for ChildReapGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
#[ignore = "child subprocess entry point invoked by two_process_gc_never_deletes_live_other_process_stage_tmp"]
fn two_process_gc_child_stage_writer() {
    use std::time::{Duration, Instant};

    let cas_dir = PathBuf::from(
        std::env::var_os(TWO_PROC_CAS_DIR_ENV)
            .expect("child requires FLOWY_CAS_TWO_PROC_CAS_DIR"),
    );
    let ready_path = PathBuf::from(
        std::env::var_os(TWO_PROC_READY_ENV)
            .expect("child requires FLOWY_CAS_TWO_PROC_READY"),
    );
    let release_path = PathBuf::from(
        std::env::var_os(TWO_PROC_RELEASE_ENV)
            .expect("child requires FLOWY_CAS_TWO_PROC_RELEASE"),
    );

    let child_pid = std::process::id();
    let stage_tmp = cas_dir.join(format!(".stage.{child_pid}.0.tmp"));
    let mut handle = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&stage_tmp)
        .expect("child create active stage tmp");
    handle
        .write_all(TWO_PROC_PAYLOAD)
        .expect("child write stage payload");
    handle.sync_all().expect("child sync stage payload");

    // Signal parent that this separate OS process holds an active `.stage.<pid>.0.tmp`.
    atomic_write_durable(&ready_path, child_pid.to_string().as_bytes())
        .expect("child signal ready");

    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(10));
    while !flowy_core::fs::exists(&release_path).unwrap_or(false) {
        assert!(
            Instant::now() < deadline,
            "child timed out waiting for parent release signal"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    drop(handle);
    let observed = fs::read(&stage_tmp)
        .expect("child stage tmp must still exist after concurrent parent GC");
    assert_eq!(observed, TWO_PROC_PAYLOAD);
    fs::remove_file(&stage_tmp).expect("child clean own stage tmp");
}

#[test]
fn two_process_gc_never_deletes_live_other_process_stage_tmp() {
    use std::time::{Duration, Instant};

    let ws = ScratchWorkspace::new("two-proc-gc");
    let (store, cas, _) = ws.open_stack("boot-two-proc-parent");
    let cas_dir = ws.0.join(".flowy").join("cas");
    let ready_path = ws.path("child.ready");
    let release_path = ws.path("child.release");

    // Seed one unreferenced blob so parent GC actually executes disk unlinks during the test.
    let unref = cas
        .store_bytes(
            b"parent-unreferenced-blob-for-gc",
            QuotaReservationKind::Regular,
        )
        .expect("store unref");
    assert_eq!(cas.release_ref(&unref.digest).expect("rel unref"), 0);

    let exe = std::env::current_exe().expect("resolve current test binary");
    let child = std::process::Command::new(exe)
        .args([
            "--exact",
            "two_process_gc_child_stage_writer",
            "--ignored",
            "--nocapture",
        ])
        .env(TWO_PROC_CAS_DIR_ENV, &cas_dir)
        .env(TWO_PROC_READY_ENV, &ready_path)
        .env(TWO_PROC_RELEASE_ENV, &release_path)
        .spawn()
        .expect("spawn real child process");
    let mut child_guard = ChildReapGuard(Some(child));

    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(10));
    while !flowy_core::fs::exists(&ready_path).unwrap_or(false) {
        let child_ref = child_guard.0.as_mut().expect("child handle");
        if let Some(exited) =
            child_ref.try_wait().expect("poll child before ready")
        {
            panic!("child exited prematurely before signaling ready: {exited}");
        }
        assert!(
            Instant::now() < deadline,
            "parent timed out waiting for child ready signal"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    let child_pid: u32 = fs::read_to_string(&ready_path)
        .expect("read child pid")
        .trim()
        .parse()
        .expect("parse child pid");
    assert_ne!(
        child_pid,
        std::process::id(),
        "two-process regression must exercise a distinct OS PID"
    );

    let child_stage_tmp = cas_dir.join(format!(".stage.{child_pid}.0.tmp"));
    assert!(
        flowy_core::fs::exists(&child_stage_tmp).unwrap_or(false),
        "child active stage tmp must exist before GC"
    );

    // Run both single-root and multi-root GC while the child OS process is alive.
    let gc_single = cas.collect_garbage(0).expect("parent single-root gc");
    assert_eq!(gc_single.unreferenced_reclaimed, 1);
    assert!(
        !flowy_core::fs::exists(cas.object_path(&unref.digest))
            .unwrap_or(false)
    );
    let _ = CasStore::collect_garbage_across_roots(
        &store,
        std::slice::from_ref(&cas_dir),
        0,
    )
    .expect("parent multi-root gc");

    // Verify child process is STILL alive and its `.stage.<child_pid>.0.tmp` survived intact.
    let child_ref = child_guard.0.as_mut().expect("child handle");
    assert!(
        child_ref.try_wait().expect("poll child after gc").is_none(),
        "child process must remain alive throughout parent GC"
    );
    assert!(
        flowy_core::fs::exists(&child_stage_tmp).unwrap_or(false),
        "parent GC must NEVER delete another live process's .stage.<pid>.0.tmp"
    );
    assert_eq!(
        fs::read(&child_stage_tmp).expect("read surviving child tmp"),
        TWO_PROC_PAYLOAD
    );

    // Release child and verify clean exit.
    atomic_write_durable(&release_path, b"go").expect("signal child release");
    let status = child_guard
        .0
        .take()
        .expect("child handle")
        .wait()
        .expect("wait child exit");
    assert!(
        status.success(),
        "child process must verify its surviving stage tmp and exit cleanly: {status}"
    );
    assert!(!flowy_core::fs::exists(&child_stage_tmp).unwrap_or(false));
}

const REPUBLISH_BYTES: &[u8] = b"shared cross-root rollback";
const WRITER_WS: &str = "FLOWY_CAS_REPUBLISH_WORKSPACE";

fn seed_shared_roots(
    a: &ScratchWorkspace,
    b: &ScratchWorkspace,
) -> Result<(CasStore, CasStore, ContentDigest), StoreError> {
    let (store, first, _) = a.open_stack("boot-parent");
    let second = CasStore::for_workspace(&b.0, store)?;
    let digest = first
        .store_bytes(REPUBLISH_BYTES, QuotaReservationKind::Regular)?
        .digest;
    second.store_bytes(REPUBLISH_BYTES, QuotaReservationKind::Regular)?;
    assert_eq!(first.release_ref(&digest)?, 1);
    Ok((first, second, digest))
}

// Called inside a write transaction on a different connection. The contender
// cannot finish its SQL until we observe its CAS lock and release the transaction.
fn wait_for_cas_lock(ws: &ScratchWorkspace) -> std::io::Result<()> {
    use std::time::{Duration, Instant};
    let probe = flowy_core::fs::open(ws.path("runtime.sqlite3-cas.lock"))?;
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(3));
    loop {
        match probe.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            result => result?,
        }
        probe.unlock()?;
        assert!(
            Instant::now() < deadline,
            "contender never acquired CAS lock"
        );
        std::thread::yield_now();
    }
}

fn verify_republished_roots(
    a: &ScratchWorkspace,
    b: &ScratchWorkspace,
    d: &ContentDigest,
) -> Result<(), Box<dyn std::error::Error>> {
    let (store, first, _) = a.open_stack("boot-verify");
    let second = CasStore::for_workspace(&b.0, store)?;
    let len = REPUBLISH_BYTES.len() as u64;
    let global = first.get_object(d)?.ok_or("missing object")?;
    assert_eq!(global.ref_count, 2);
    assert!(global.pinned_for_rollback);
    for (cas, pins) in [(&first, 1), (&second, 0)] {
        let row = cas.get_root_ref(d)?.ok_or("missing root row")?;
        assert_eq!((row.ref_count, row.rollback_pin_count), (1, pins));
        assert_eq!(cas.verify_object(d)?, len);
    }
    let quota = first.quota_snapshot()?;
    assert_eq!(
        (quota.used_regular_bytes, quota.used_rollback_bytes),
        (0, len)
    );
    assert!(first.release_rollback_pin(d)?);
    assert_eq!(second.verify_object(d)?, len);
    Ok(())
}

#[test]
fn gc_before_republish_across_independent_connections() {
    let a = ScratchWorkspace::new("gc-first-a");
    let b = ScratchWorkspace::new("gc-first-b");
    let (writer, other, digest) =
        seed_shared_roots(&a, &b).expect("seed roots");
    let (_, collector, _) = a.open_stack("boot-collector");
    let gc = writer
        .runtime_store()
        .with_short_write_tx(|_| {
            let handle =
                std::thread::spawn(move || collector.collect_garbage(0));
            wait_for_cas_lock(&a)?;
            Ok(handle)
        })
        .expect("unblock GC");
    writer
        .store_bytes(REPUBLISH_BYTES, QuotaReservationKind::RollbackPinned)
        .expect("republish A");
    assert_eq!(
        gc.join().expect("join").expect("GC").unreferenced_reclaimed,
        1
    );
    drop((writer, other));
    verify_republished_roots(&a, &b, &digest).expect("verify after reopen");
}

#[test]
#[ignore = "entry point for republish_before_gc_across_processes"]
fn republish_child_writer() {
    let ws =
        PathBuf::from(std::env::var_os(WRITER_WS).expect("child workspace"));
    let store = RuntimeStore::open(
        ws.join("runtime.sqlite3"),
        BootId::new("boot-child").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("independent connection");
    let writer = CasStore::for_workspace(&ws, Arc::new(store)).expect("writer");
    atomic_write_durable(&ws.join("ready"), b"ready").expect("ready");
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(10));
    while !flowy_core::fs::exists(ws.join("start")).expect("check start") {
        assert!(std::time::Instant::now() < deadline, "start timeout");
        std::thread::yield_now();
    }
    let record = writer
        .store_bytes(REPUBLISH_BYTES, QuotaReservationKind::RollbackPinned)
        .expect("republish A");
    assert_eq!(record.ref_count, 2);
    assert!(record.pinned_for_rollback);
}

#[test]
fn republish_before_gc_across_processes() {
    use std::time::{Duration, Instant};
    let a = ScratchWorkspace::new("publish-first-a");
    let b = ScratchWorkspace::new("publish-first-b");
    let (first, second, digest) =
        seed_shared_roots(&a, &b).expect("seed roots");
    let child =
        std::process::Command::new(std::env::current_exe().expect("exe"))
            .args([
                "--exact",
                "republish_child_writer",
                "--ignored",
                "--nocapture",
            ])
            .env(WRITER_WS, &a.0)
            .spawn()
            .expect("spawn");
    assert_ne!(child.id(), std::process::id());
    let mut guard = ChildReapGuard(Some(child));
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(10));
    while !flowy_core::fs::exists(a.path("ready")).expect("check ready") {
        assert!(Instant::now() < deadline, "child startup timeout");
        std::thread::sleep(Duration::from_millis(5));
    }
    first
        .runtime_store()
        .with_short_write_tx(|_| {
            atomic_write_durable(&a.path("start"), b"go")?;
            wait_for_cas_lock(&a)?;
            Ok(())
        })
        .expect("unblock publish");
    let gc = CasStore::collect_garbage_across_roots(
        first.runtime_store(),
        &[a.path(".flowy/cas"), b.path(".flowy/cas")],
        0,
    )
    .expect("GC");
    assert!(
        guard
            .0
            .take()
            .expect("child")
            .wait()
            .expect("join")
            .success()
    );
    assert_eq!(gc.unreferenced_reclaimed, 0);
    drop((first, second));
    verify_republished_roots(&a, &b, &digest).expect("verify after reopen");
}

#[test]
fn invalid_cas_lock_fails_closed_and_discards_staging() {
    let ws = ScratchWorkspace::new("blocked-lock");
    let (store, cas, _) = ws.open_stack("boot");
    let path = ws.path("runtime.sqlite3-cas.lock");
    fs::create_dir(&path).expect("obstruct lock");
    let d = ContentDigest::from_bytes(REPUBLISH_BYTES);
    assert!(
        cas.store_bytes(REPUBLISH_BYTES, QuotaReservationKind::Regular)
            .is_err()
    );
    assert!(cas.get_object(&d).expect("lookup").is_none());
    assert_eq!(
        fs::read_dir(ws.path(".flowy/cas"))
            .expect("read root")
            .count(),
        0
    );
    assert!(cas.collect_garbage(0).is_err());
    assert!(cas.release_rollback_pin(&d).is_err());
    assert!(
        CasStore::reconcile_unique_legacy_roots(
            &store,
            &[ws.path(".flowy/cas")]
        )
        .is_err()
    );
    fs::remove_dir(&path).expect("restore");
    cas.store_bytes(REPUBLISH_BYTES, QuotaReservationKind::Regular)
        .expect("retry");
}

#[test]
fn wal_cap_257th_entry_atomic_rollback_leaves_zero_quota_and_no_cas_blob() {
    let ws = ScratchWorkspace::new("pr4c1-wal-cap-atomic");
    let task = TaskId::new("task-cap-atomic").expect("valid task id");
    let path = ws.path("doc.txt");
    let payload = b"v0-original";
    let digest = ContentDigest::from_bytes(payload);
    {
        let (store, cas, exec) = ws.open_stack("cap-atomic-boot");
        for _ in 0..256 {
            let w = exec
                .record_prepared_mutation(&task, &path, None)
                .expect("fill empty wal slot");
            exec.abort_prepared_mutation(&task, w.wal_seq)
                .expect("abort empty wal slot");
        }
        assert_eq!(cas.quota_snapshot().expect("quota").used_rollback_bytes, 0);

        fs::write(&path, payload).expect("seed existing file");
        let err = exec
            .record_prepared_mutation(&task, &path, None)
            .expect_err("257th WAL entry must fail with WalCapReached");
        assert!(
            matches!(
                err,
                RollbackError::Store(StoreError::WalCapReached { .. })
            ),
            "expected WalCapReached, got {err:?}"
        );

        let wal = store.list_mutation_wal(&task).expect("list wal");
        assert_eq!(wal.len(), 256);
        assert!(wal.iter().all(|entry| entry.before_sha256.is_none()));
        assert_eq!(
            cas.quota_snapshot().expect("quota").used_rollback_bytes,
            0,
            "failed 257th WAL must leave zero rollback quota charged"
        );
        assert!(
            cas.get_object(&digest).expect("get object").is_none(),
            "failed 257th WAL must roll back cas_objects insert"
        );
        assert!(
            cas.get_root_ref(&digest).expect("get root").is_none(),
            "failed 257th WAL must roll back cas_object_roots insert"
        );
        assert!(
            !flowy_core::fs::exists(cas.object_path(&digest)).unwrap_or(false),
            "newly published CAS disk blob must be removed on tx rollback"
        );
    }

    let (_, cas, _) = ws.open_stack("cap-atomic-reopen");
    cas.collect_garbage(0).expect("gc after reopen");
    assert_eq!(
        cas.quota_snapshot()
            .expect("quota after reopen")
            .used_rollback_bytes,
        0
    );
}

#[test]
fn wal_cap_257th_entry_reverts_regular_promotion_and_preserves_disk_blob() {
    let ws = ScratchWorkspace::new("pr4c1-cap-regular-promo");
    let task = TaskId::new("task-cap-promo").expect("valid task id");
    let path = ws.path("shared.txt");
    let payload = b"regular-shared-payload-bytes";
    let digest = ContentDigest::from_bytes(payload);

    let (_, cas, exec) = ws.open_stack("cap-promo-boot");
    let regular = cas
        .store_bytes(payload, QuotaReservationKind::Regular)
        .expect("store regular object");
    assert_eq!(regular.digest, digest);
    assert_eq!(regular.ref_count, 1);
    assert!(!regular.pinned_for_rollback);

    for _ in 0..256 {
        let w = exec
            .record_prepared_mutation(&task, &path, None)
            .expect("fill empty wal slot");
        exec.abort_prepared_mutation(&task, w.wal_seq)
            .expect("abort empty wal slot");
    }

    fs::write(&path, payload).expect("seed file matching regular digest");
    let err = exec
        .record_prepared_mutation(&task, &path, None)
        .expect_err("257th WAL entry must fail with WalCapReached");
    assert!(
        matches!(err, RollbackError::Store(StoreError::WalCapReached { .. })),
        "expected WalCapReached, got {err:?}"
    );

    let obj = cas
        .get_object(&digest)
        .expect("get object")
        .expect("existing regular object must survive tx rollback");
    assert_eq!(obj.ref_count, 1);
    assert!(
        !obj.pinned_for_rollback,
        "Regular -> RollbackPinned promotion must roll back cleanly"
    );
    let root = cas
        .get_root_ref(&digest)
        .expect("get root")
        .expect("existing regular root row must survive tx rollback");
    assert_eq!(root.ref_count, 1);
    assert_eq!(root.rollback_pin_count, 0);

    let snap = cas.quota_snapshot().expect("quota");
    assert_eq!(snap.used_regular_bytes, payload.len() as u64);
    assert_eq!(snap.used_rollback_bytes, 0);
    assert_eq!(
        cas.verify_object(&digest)
            .expect("existing ReusedHealthy disk blob must remain intact"),
        payload.len() as u64
    );
}

#[test]
fn public_release_rollback_pin_respects_live_wal_voucher_floor() {
    let ws = ScratchWorkspace::new("pr4c1-voucher-floor");
    let task = TaskId::new("task-voucher-floor").expect("valid task id");
    let path = ws.path("guarded.txt");
    let payload = b"guarded-by-wal-voucher";
    let digest = ContentDigest::from_bytes(payload);
    fs::write(&path, payload).expect("seed guarded file");

    let (_, cas, exec) = ws.open_stack("voucher-floor-boot");
    let wal = exec
        .record_prepared_mutation(&task, &path, None)
        .expect("record prepared mutation with v4 voucher");
    assert_eq!(wal.before_sha256, Some(digest));

    // Public release_rollback_pin MUST NOT steal a pin backed by a live WAL voucher.
    assert!(
        !cas.release_rollback_pin(&digest)
            .expect("public release must not error on FK")
    );
    let root_after_blocked = cas
        .get_root_ref(&digest)
        .expect("get root")
        .expect("root row must remain protected");
    assert_eq!(root_after_blocked.ref_count, 1);
    assert_eq!(root_after_blocked.rollback_pin_count, 1);
    assert_eq!(
        cas.quota_snapshot().expect("quota").used_rollback_bytes,
        payload.len() as u64
    );
    assert_eq!(
        cas.verify_object(&digest)
            .expect("disk blob must stay readable"),
        payload.len() as u64
    );

    // Adding one manual unvouchered rollback pin allows public release to decrement ONLY that manual pin.
    let manual = cas
        .store_bytes(payload, QuotaReservationKind::RollbackPinned)
        .expect("store manual rollback pin");
    assert_eq!(manual.ref_count, 2);
    assert_eq!(
        cas.get_root_ref(&digest)
            .expect("get root")
            .expect("root")
            .rollback_pin_count,
        2
    );

    assert!(
        !cas.release_rollback_pin(&digest)
            .expect("release manual pin only")
    );
    let root_after_manual =
        cas.get_root_ref(&digest).expect("get root").expect("root");
    assert_eq!(root_after_manual.ref_count, 1);
    assert_eq!(root_after_manual.rollback_pin_count, 1);

    // A second public release hits the live WAL voucher floor and is a strict no-op.
    assert!(
        !cas.release_rollback_pin(&digest)
            .expect("second public release blocked by voucher floor")
    );
    let root_final =
        cas.get_root_ref(&digest).expect("get root").expect("root");
    assert_eq!(root_final.ref_count, 1);
    assert_eq!(root_final.rollback_pin_count, 1);
    assert_eq!(
        cas.verify_object(&digest).expect("blob still intact"),
        payload.len() as u64
    );
}

#[test]
fn wal_cap_failure_preserves_restored_blob_for_existing_owner() {
    let ws = ScratchWorkspace::new("wal-cap-restore");
    let (_, cas, exec) = ws.open_stack("restore");
    let first = TaskId::new("task-owner").unwrap();
    let path = ws.path("original.txt");
    let data = b"owner-original";
    fs::write(&path, data).unwrap();
    apply_committed_edit(&exec, &first, &path, b"edited");
    let digest = ContentDigest::from_bytes(data);
    let other = TaskId::new("task-limit").unwrap();
    let target = ws.path("next.txt");
    for _ in 0..256 {
        let row = exec
            .record_prepared_mutation(&other, &target, None)
            .unwrap();
        exec.abort_prepared_mutation(&other, row.wal_seq).unwrap();
    }
    let quota = cas.quota_snapshot().unwrap();
    fs::write(&target, data).unwrap();
    fs::rename(
        cas.object_path(&digest),
        ws.path(".flowy/cas/simulate-missing"),
    )
    .unwrap();
    let err = exec
        .record_prepared_mutation(&other, &target, None)
        .unwrap_err();
    assert!(matches!(
        err,
        RollbackError::Store(StoreError::WalCapReached { .. })
    ));
    assert_eq!(cas.quota_snapshot().unwrap(), quota);
    let owner = cas.get_root_ref(&digest).unwrap().unwrap();
    assert_eq!((owner.ref_count, owner.rollback_pin_count), (1, 1));
    cas.verify_object(&digest).unwrap();
    let plan = exec.plan_rollback(&first, WalSeq::ZERO).unwrap();
    exec.execute_plan(&plan.plan_id).unwrap();
    assert_eq!(fs::read(path).unwrap(), data);
}

#[test]
fn voucher_failure_retains_local_and_unattributed_repairs_only() {
    let ws = ScratchWorkspace::new("failed-voucher");
    let other = ScratchWorkspace::new("other-root");
    let (store, cas, exec) = ws.open_stack("failed-voucher");
    let sibling =
        CasStore::for_workspace(&other.0, Arc::clone(&store)).unwrap();
    let db = flowy_core::persistence::windows_extended_path(
        &ws.path("runtime.sqlite3"),
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture uses windows_extended_path"
    )]
    let raw = rusqlite::Connection::open(db).unwrap();
    enable_fixture_writer_version(&raw);
    raw.execute_batch("CREATE TRIGGER fail_voucher BEFORE INSERT ON wal_rollback_pins BEGIN SELECT RAISE(ABORT,'injected voucher failure'); END;").unwrap();
    let path = ws.path("file.txt");
    let task = TaskId::new("rejected").unwrap();
    let data = b"same content";
    let digest = ContentDigest::from_bytes(data);
    fs::write(&path, data).unwrap();
    sibling
        .store_bytes(data, QuotaReservationKind::Regular)
        .unwrap();
    let reject = || {
        let quota = cas.quota_snapshot().unwrap();
        let err = exec
            .record_prepared_mutation(&task, &path, None)
            .unwrap_err();
        assert!(
            err.to_string().contains("injected voucher failure"),
            "{err:?}"
        );
        assert_eq!(cas.quota_snapshot().unwrap(), quota);
        assert_eq!(store.list_mutation_wal(&task).unwrap().len(), 0);
        sibling.verify_object(&digest).unwrap();
    };
    reject();
    assert!(!flowy_core::fs::exists(cas.object_path(&digest)).unwrap());
    cas.store_bytes(data, QuotaReservationKind::Regular)
        .unwrap();
    fs::rename(cas.object_path(&digest), ws.path(".flowy/cas/missing"))
        .unwrap();
    reject();
    cas.verify_object(&digest).unwrap();
    let owner = cas.get_root_ref(&digest).unwrap().unwrap();
    assert_eq!((owner.ref_count, owner.rollback_pin_count), (1, 0));
    raw.execute(
        "UPDATE cas_objects SET ref_count=ref_count+1 WHERE sha256=?1",
        [digest.to_hex()],
    )
    .unwrap();
    cas.release_ref(&digest).unwrap();
    fs::rename(
        cas.object_path(&digest),
        ws.path(".flowy/cas/missing-again"),
    )
    .unwrap();
    reject();
    cas.verify_object(&digest).unwrap();
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn open_isolated_sqlite(db_path: &std::path::Path) -> rusqlite::Connection {
    let os_path = flowy_core::persistence::windows_extended_path(db_path);
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture normalizes path via windows_extended_path"
    )]
    let conn =
        rusqlite::Connection::open(os_path).expect("open isolated sqlite");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");
    enable_fixture_writer_version(&conn);
    conn
}

#[expect(clippy::expect_used, reason = "integration test fixture helper")]
fn enable_fixture_writer_version(conn: &rusqlite::Connection) {
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION)),
    )
    .expect("register fixture writer version");
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn count_wal_vouchers(
    conn: &rusqlite::Connection,
    task_id: Option<&str>,
) -> i64 {
    match task_id {
        Some(tid) => conn
            .query_row(
                "SELECT COUNT(*) FROM wal_rollback_pins WHERE task_id = ?1",
                [tid],
                |row| row.get(0),
            )
            .expect("count task vouchers"),
        None => conn
            .query_row("SELECT COUNT(*) FROM wal_rollback_pins", [], |row| {
                row.get(0)
            })
            .expect("count all vouchers"),
    }
}

#[test]
fn post716_abort_must_preserve_only_live_same_digest_pin() {
    let ws = ScratchWorkspace::new("pr4c2-abort-shared-digest");
    let a = TaskId::new("task-abort").expect("a");
    let b = TaskId::new("task-live").expect("b");
    let path = ws.path("a.txt");
    let other = ws.path("b.txt");
    fs::write(&path, b"shared").expect("seed a");
    fs::write(&other, b"shared").expect("seed b");
    let d = ContentDigest::from_bytes(b"shared");
    {
        let (store, cas, exec) = ws.open_stack("abort-start");
        let w = exec
            .record_prepared_mutation(&a, &path, None)
            .expect("prep a");
        apply_committed_edit(&exec, &b, &other, b"v1");

        let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
        assert_eq!(count_wal_vouchers(&conn, None), 2);
        assert_eq!(
            cas.get_root_ref(&d)
                .expect("root")
                .expect("row")
                .rollback_pin_count,
            2
        );
        drop(conn);

        exec.abort_prepared_mutation(&a, w.wal_seq)
            .expect("abort a");
        assert!(matches!(
            exec.abort_prepared_mutation(&a, w.wal_seq),
            Err(RollbackError::MutationNotPrepared(..))
        ));
        assert_eq!(
            store.list_mutation_wal(&a).expect("wal a")[0].intent_state,
            WalIntentState::Failed
        );
    }

    let (_, cas, exec) = ws.open_stack("abort-reboot");
    cas.collect_garbage(0).expect("gc after reboot");
    let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
    assert_eq!(count_wal_vouchers(&conn, Some(a.as_str())), 0);
    assert_eq!(count_wal_vouchers(&conn, Some(b.as_str())), 1);
    let row = cas.get_root_ref(&d).expect("root").expect("live");
    let obj = cas.get_object(&d).expect("obj").expect("live obj");
    let snap = cas.quota_snapshot().expect("quota");
    assert_eq!((row.ref_count, row.rollback_pin_count), (1, 1));
    assert_eq!(obj.ref_count, 1);
    assert_eq!((snap.used_regular_bytes, snap.used_rollback_bytes), (0, 6));
    cas.verify_object(&d).expect("live blob readable for b");

    let plan = exec.plan_rollback(&b, WalSeq::ZERO).expect("plan b");
    exec.execute_plan(&plan.plan_id).expect("undo b");
    assert_eq!(fs::read(&other).expect("read b"), b"shared");
    cas.collect_garbage(0).expect("gc after undo");

    let after = cas.quota_snapshot().expect("quota after");
    assert_eq!(count_wal_vouchers(&conn, None), 0);
    assert!(cas.get_root_ref(&d).expect("root gone").is_none());
    assert!(cas.get_object(&d).expect("obj gone").is_none());
    assert!(!flowy_core::fs::exists(cas.object_path(&d)).expect("exists"));
    assert_eq!(
        (after.used_regular_bytes, after.used_rollback_bytes),
        (0, 0)
    );
}

#[test]
fn post716_partial_then_full_undo_must_release_only_consumed_entries() {
    let ws = ScratchWorkspace::new("pr4c2-partial-full-undo");
    let task = TaskId::new("task-partial").expect("task");
    let path = ws.path("doc.txt");
    let d1 = ContentDigest::from_bytes(b"before");
    let d2 = ContentDigest::from_bytes(b"next");
    fs::write(&path, b"before").expect("seed");
    let (_, cas, exec) = ws.open_stack("partial");
    apply_committed_edit(&exec, &task, &path, b"next");
    apply_committed_edit(&exec, &task, &path, b"latest");

    let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
    assert_eq!(count_wal_vouchers(&conn, Some(task.as_str())), 2);
    let before = cas.quota_snapshot().expect("quota").used_rollback_bytes;
    assert_eq!(before, 10);

    let plan = exec
        .plan_rollback(&task, WalSeq::new(1))
        .expect("plan partial");
    exec.execute_plan(&plan.plan_id).expect("partial");
    assert_eq!(fs::read(&path).expect("read"), b"next");
    cas.collect_garbage(0).expect("gc partial");

    assert_eq!(count_wal_vouchers(&conn, Some(task.as_str())), 1);
    assert!(cas.get_root_ref(&d2).expect("d2 root").is_none());
    assert!(!flowy_core::fs::exists(cas.object_path(&d2)).expect("d2 gone"));
    assert_eq!(
        cas.get_root_ref(&d1)
            .expect("d1 root")
            .expect("d1 live")
            .rollback_pin_count,
        1
    );
    cas.verify_object(&d1).expect("d1 readable");
    let partial = cas.quota_snapshot().expect("quota").used_rollback_bytes;
    assert_eq!(partial, 6);

    let plan = exec.plan_rollback(&task, WalSeq::ZERO).expect("plan full");
    exec.execute_plan(&plan.plan_id).expect("full");
    exec.execute_plan(&plan.plan_id).expect("repeat");
    assert_eq!(fs::read(&path).expect("read"), b"before");
    drop((cas, exec, conn));

    let (_, cas, _) = ws.open_stack("reboot");
    cas.collect_garbage(0).expect("gc final");
    let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
    assert_eq!(count_wal_vouchers(&conn, None), 0);
    assert!(cas.get_root_ref(&d1).expect("d1 gone").is_none());
    assert!(cas.get_object(&d1).expect("d1 obj gone").is_none());
    assert!(!flowy_core::fs::exists(cas.object_path(&d1)).expect("d1 disk"));
    let after = cas.quota_snapshot().expect("quota").used_rollback_bytes;
    assert_eq!((before, partial, after), (10, 6, 0));
}

#[test]
fn wrong_root_resume_and_direct_execution_must_preserve_owner_plan() {
    let ws = ScratchWorkspace::new("pr4c2-wrong-root-os-keys");
    #[cfg(windows)]
    let (a, b) = (ws.path("team-\u{0130}"), ws.path("team-i\u{0307}"));
    #[cfg(not(windows))]
    let (a, b) = (ws.path("team\\client"), ws.path("team/client"));
    fs::create_dir_all(&a).expect("create a");
    fs::create_dir_all(&b).expect("create b");

    let (store, _, _) = ws.open_stack("boot-os-roots");
    let ca = CasStore::for_workspace(&a, Arc::clone(&store)).expect("ca");
    let cb = CasStore::for_workspace(&b, Arc::clone(&store)).expect("cb");
    assert_ne!(ca.cas_root_key(), cb.cas_root_key());
    let (ea, eb) =
        (RollbackExecutor::new(ca.clone()), RollbackExecutor::new(cb));

    let task = TaskId::new("task-owner-a").expect("task");
    let path = a.join("doc.txt");
    fs::write(&path, b"original").expect("seed");
    apply_committed_edit(&ea, &task, &path, b"edit");

    let p = ea.plan_rollback(&task, WalSeq::ZERO).expect("plan on a");

    // Batch resume from B must skip A's plan without marking it Failed or failed_task_ids.
    let report_b = eb.resume_incomplete_plans_report().expect("resume from b");
    assert_eq!(report_b.completed.len(), 0);
    assert_eq!(report_b.failed_task_ids.len(), 0);
    let plan_after_b_resume = ea
        .get_plan(&p.plan_id)
        .expect("query")
        .expect("plan exists");
    assert_eq!(plan_after_b_resume.state, RollbackPlanState::Planned);
    assert!(plan_after_b_resume.last_error.is_none());

    // Direct execution from B must reject BEFORE flipping Planned -> InProgress or touching target.
    assert!(eb.execute_next_step(&p.plan_id).is_err());
    let plan_after_b_direct = ea
        .get_plan(&p.plan_id)
        .expect("query")
        .expect("plan exists");
    assert_eq!(plan_after_b_direct.state, RollbackPlanState::Planned);
    assert!(plan_after_b_direct.last_error.is_none());
    assert_eq!(fs::read(&path).expect("target untouched"), b"edit");

    // Owner A completes its own plan and frees rollback quota cleanly to 0 B.
    let report_a = ea.resume_incomplete_plans_report().expect("resume from a");
    assert_eq!(report_a.completed.len(), 1);
    assert_eq!(report_a.failed_task_ids.len(), 0);
    assert_eq!(fs::read(&path).expect("target restored"), b"original");
    assert_eq!(ca.quota_snapshot().expect("quota").used_rollback_bytes, 0);
}

#[test]
fn abort_after_disk_replacement_must_reject_and_preserve_backup_for_undo() {
    let ws = ScratchWorkspace::new("pr4c2-abort-after-replace");
    let (st, cas, executor) = ws.open_stack("after-replace");
    let path = ws.path("doc.txt");
    fs::write(&path, b"before").expect("seed");
    let task = TaskId::new("task-after-replace").expect("task");
    let row = executor
        .record_prepared_mutation(&task, &path, None)
        .expect("record prepared");
    let digest = row.before_sha256.expect("before digest");

    // Simulate atomic_write_durable succeeding on rename before failing post-rename sync_dir.
    atomic_write_durable(&path, b"changed").expect("replace disk bytes");
    let aborted = executor.abort_prepared_mutation(&task, row.wal_seq);
    assert!(
        aborted.is_err(),
        "abort must fail closed after target bytes changed on disk"
    );

    let wal = st.list_mutation_wal(&task).expect("wal");
    assert_eq!(wal[0].intent_state, WalIntentState::Prepared);
    let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
    assert_eq!(count_wal_vouchers(&conn, Some(task.as_str())), 1);
    let root = cas.get_root_ref(&digest).expect("root").expect("live");
    assert_eq!((root.ref_count, root.rollback_pin_count), (1, 1));
    assert_eq!(cas.quota_snapshot().expect("quota").used_rollback_bytes, 6);
    cas.verify_object(&digest).expect("backup preserved");

    // Ordinary rollback fails closed when Prepared has no trusted after_sha256,
    // preserving disk bytes, WAL, voucher, backup, and rollback quota.
    let ordinary_plan = executor
        .plan_rollback(&task, WalSeq::ZERO)
        .expect("plan ordinary rollback");
    let ordinary_err = executor
        .execute_plan(&ordinary_plan.plan_id)
        .expect_err("unverified Prepared must fail closed on ordinary undo");
    assert!(
        matches!(
            ordinary_err,
            RollbackError::PreparedContentUnverified { .. }
        ),
        "expected PreparedContentUnverified, got {ordinary_err:?}"
    );
    assert_eq!(fs::read(&path).expect("bytes untouched"), b"changed");
    assert_eq!(
        st.list_mutation_wal(&task).expect("wal")[0].intent_state,
        WalIntentState::Prepared
    );
    assert_eq!(count_wal_vouchers(&conn, Some(task.as_str())), 1);
    assert_eq!(cas.quota_snapshot().expect("quota").used_rollback_bytes, 6);

    // Explicit conflict-preserving recovery saves current bytes to a sibling copy,
    // restores original bytes, and releases the pin to 0 B.
    let plan = executor
        .plan_rollback(&task, WalSeq::ZERO)
        .expect("plan rollback");
    let report = executor
        .execute_plan_preserving_conflicts(&plan.plan_id)
        .expect("execute conflict-preserving rollback");
    assert_eq!(report.preserved_copies.len(), 1);
    assert_eq!(
        fs::read(&report.preserved_copies[0].copy_path)
            .expect("preserved copy bytes"),
        b"changed"
    );
    assert_eq!(fs::read(&path).expect("restored"), b"before");
    assert_eq!(count_wal_vouchers(&conn, None), 0);
    assert!(cas.get_object(&digest).expect("obj gone").is_none());
    assert_eq!(cas.quota_snapshot().expect("quota").used_rollback_bytes, 0);
}

#[test]
fn cross_root_same_digest_mixed_manual_regular_and_legacy_release_isolation() {
    let db_dir = ScratchWorkspace::new("pr4c2-mixed-db");
    let ws_a = ScratchWorkspace::new("pr4c2-mixed-a");
    let ws_b = ScratchWorkspace::new("pr4c2-mixed-b");
    let db_path = db_dir.path("runtime.sqlite3");
    let store = Arc::new(
        RuntimeStore::open(
            &db_path,
            BootId::new("boot-pr4c2-mixed").expect("boot"),
            HostImmutableConfig::default(),
        )
        .expect("open store"),
    );
    let cas_a =
        CasStore::for_workspace(&ws_a.0, Arc::clone(&store)).expect("cas_a");
    let cas_b =
        CasStore::for_workspace(&ws_b.0, Arc::clone(&store)).expect("cas_b");
    let exec_a = RollbackExecutor::new(cas_a.clone());
    let exec_b = RollbackExecutor::new(cas_b.clone());

    // 1. Two workspaces share identical digest via v4 WAL vouchers.
    let shared = b"cross-ws-identical-payload";
    let d_shared = ContentDigest::from_bytes(shared);
    let file_a = ws_a.path("a.txt");
    let file_b = ws_b.path("b.txt");
    fs::write(&file_a, shared).expect("seed a");
    fs::write(&file_b, shared).expect("seed b");
    let ta = TaskId::new("task-xws-a").expect("ta");
    let tb = TaskId::new("task-xws-b").expect("tb");
    apply_committed_edit(&exec_a, &ta, &file_a, b"edit-a");
    apply_committed_edit(&exec_b, &tb, &file_b, b"edit-b");

    // Wrong root B cannot plan/execute/commit/abort A's task even with same digest locally.
    assert!(exec_b.plan_rollback(&ta, WalSeq::ZERO).is_err());

    // Roll back A: ONLY ws_a blob & root row removed; ws_b blob & global rollback charge stay.
    let pa = exec_a.plan_rollback(&ta, WalSeq::ZERO).expect("plan a");
    exec_a.execute_plan(&pa.plan_id).expect("undo a");
    assert_eq!(fs::read(&file_a).expect("read a"), shared);
    assert!(cas_a.get_root_ref(&d_shared).expect("ra").is_none());
    assert!(!flowy_core::fs::exists(cas_a.object_path(&d_shared)).expect("ea"));
    assert_eq!(
        cas_b
            .get_root_ref(&d_shared)
            .expect("rb")
            .expect("b live")
            .rollback_pin_count,
        1
    );
    cas_b.verify_object(&d_shared).expect("b blob intact");
    assert_eq!(
        cas_b.quota_snapshot().expect("q").used_rollback_bytes,
        shared.len() as u64
    );

    // Roll back B: global object & rollback quota settle cleanly to 0 B.
    let pb = exec_b.plan_rollback(&tb, WalSeq::ZERO).expect("plan b");
    exec_b.execute_plan(&pb.plan_id).expect("undo b");
    assert_eq!(fs::read(&file_b).expect("read b"), shared);
    assert!(cas_b.get_object(&d_shared).expect("obj gone").is_none());
    assert!(!flowy_core::fs::exists(cas_b.object_path(&d_shared)).expect("eb"));
    assert_eq!(cas_b.quota_snapshot().expect("q0").used_rollback_bytes, 0);

    // 2. Mixed manual pin + WAL pin on same root: public release takes manual only, undo takes WAL.
    let mix_manual = b"manual-plus-wal-pin";
    let d_mm = ContentDigest::from_bytes(mix_manual);
    let f_mm = ws_a.path("manual_mix.txt");
    fs::write(&f_mm, mix_manual).expect("seed mm");
    cas_a
        .store_bytes(mix_manual, QuotaReservationKind::RollbackPinned)
        .expect("manual pin");
    let t_mm = TaskId::new("task-mm").expect("t_mm");
    apply_committed_edit(&exec_a, &t_mm, &f_mm, b"mm-edited");
    assert!(!cas_a.release_rollback_pin(&d_mm).expect("rel manual"));
    assert!(
        !cas_a
            .release_rollback_pin(&d_mm)
            .expect("blocked by wal floor")
    );
    assert_eq!(
        cas_a
            .get_root_ref(&d_mm)
            .expect("mm root")
            .expect("mm")
            .rollback_pin_count,
        1
    );
    let p_mm = exec_a.plan_rollback(&t_mm, WalSeq::ZERO).expect("plan mm");
    exec_a.execute_plan(&p_mm.plan_id).expect("undo mm");
    assert!(cas_a.get_object(&d_mm).expect("mm gone").is_none());
    assert_eq!(cas_a.quota_snapshot().expect("q mm").used_rollback_bytes, 0);

    // 3. Mixed Regular + WAL pin (Order A: undo first -> demotes back to Regular pool, GC frees).
    let mix_reg = b"regular-plus-wal-a";
    let d_mr = ContentDigest::from_bytes(mix_reg);
    let f_mr = ws_a.path("reg_mix_a.txt");
    fs::write(&f_mr, mix_reg).expect("seed mr");
    cas_a
        .store_bytes(mix_reg, QuotaReservationKind::Regular)
        .expect("regular ref");
    let t_mr = TaskId::new("task-mr-a").expect("t_mr");
    apply_committed_edit(&exec_a, &t_mr, &f_mr, b"mr-edited");
    let p_mr = exec_a.plan_rollback(&t_mr, WalSeq::ZERO).expect("plan mr");
    exec_a.execute_plan(&p_mr.plan_id).expect("undo mr");
    let mr_root = cas_a.get_root_ref(&d_mr).expect("r").expect("regular live");
    assert_eq!((mr_root.ref_count, mr_root.rollback_pin_count), (1, 0));
    let mr_obj = cas_a.get_object(&d_mr).expect("o").expect("obj live");
    assert!(
        !mr_obj.pinned_for_rollback,
        "releasing the final rollback pin must demote remaining Regular ref back to regular quota"
    );
    let snap_mr = cas_a.quota_snapshot().expect("snap mr");
    assert_eq!(
        (snap_mr.used_regular_bytes, snap_mr.used_rollback_bytes),
        (mix_reg.len() as u64, 0)
    );
    cas_a.verify_object(&d_mr).expect("regular blob intact");
    assert_eq!(cas_a.release_ref(&d_mr).expect("release reg"), 0);
    cas_a.collect_garbage(0).expect("gc regular");
    let snap_mr_after = cas_a.quota_snapshot().expect("q mr 0");
    assert_eq!(
        (
            snap_mr_after.used_regular_bytes,
            snap_mr_after.used_rollback_bytes
        ),
        (0, 0)
    );

    // 4. Mixed Regular + WAL pin (Order B: release_ref first -> undo vacates immediately).
    let mix_reg_b = b"regular-plus-wal-b";
    let d_mrb = ContentDigest::from_bytes(mix_reg_b);
    let f_mrb = ws_a.path("reg_mix_b.txt");
    fs::write(&f_mrb, mix_reg_b).expect("seed mrb");
    cas_a
        .store_bytes(mix_reg_b, QuotaReservationKind::Regular)
        .expect("regular ref b");
    let t_mrb = TaskId::new("task-mr-b").expect("t_mrb");
    apply_committed_edit(&exec_a, &t_mrb, &f_mrb, b"mrb-edited");
    assert_eq!(cas_a.release_ref(&d_mrb).expect("release reg b"), 1);
    let p_mrb = exec_a
        .plan_rollback(&t_mrb, WalSeq::ZERO)
        .expect("plan mrb");
    exec_a.execute_plan(&p_mrb.plan_id).expect("undo mrb");
    assert!(cas_a.get_object(&d_mrb).expect("mrb gone").is_none());
    assert!(
        !flowy_core::fs::exists(cas_a.object_path(&d_mrb)).expect("mrb disk")
    );
    assert_eq!(
        cas_a.quota_snapshot().expect("q mrb 0").used_rollback_bytes,
        0
    );

    // 5. Mixed unattributed legacy ref + v4 WAL pin: undo consumes ONLY v4 voucher, keeps disk blob.
    let legacy_mix = b"unattributed-legacy-plus-v4";
    let d_leg = ContentDigest::from_bytes(legacy_mix);
    let f_leg = ws_a.path("legacy_mix.txt");
    fs::write(&f_leg, legacy_mix).expect("seed leg");
    let t_leg = TaskId::new("task-leg-mix").expect("t_leg");
    apply_committed_edit(&exec_a, &t_leg, &f_leg, b"leg-edited");
    let conn = open_isolated_sqlite(&db_path);
    conn.execute(
        "UPDATE cas_objects SET ref_count = ref_count + 1 WHERE sha256 = ?1",
        [d_leg.to_hex()],
    )
    .expect("seed 1 unattributed legacy ref");
    let p_leg = exec_a
        .plan_rollback(&t_leg, WalSeq::ZERO)
        .expect("plan leg");
    exec_a.execute_plan(&p_leg.plan_id).expect("undo leg");
    assert_eq!(count_wal_vouchers(&conn, Some(t_leg.as_str())), 0);
    let leg_root = cas_a.get_root_ref(&d_leg).expect("lr").expect("kept row");
    assert_eq!((leg_root.ref_count, leg_root.rollback_pin_count), (0, 0));
    assert_eq!(
        cas_a
            .get_object(&d_leg)
            .expect("lo")
            .expect("kept obj")
            .ref_count,
        1
    );
    cas_a
        .verify_object(&d_leg)
        .expect("unattributed legacy blob must stay readable fail-closed");

    // 6. Unvouchered new-file WAL + aborted Failed WAL rolled back together: zero error, zero over-release.
    let t_misc = TaskId::new("task-misc-unvouchered").expect("t_misc");
    let new_file = ws_a.path("created_new.txt");
    let w1 = exec_a
        .record_prepared_mutation(&t_misc, &new_file, None)
        .expect("prep new");
    exec_a
        .abort_prepared_mutation(&t_misc, w1.wal_seq)
        .expect("abort empty new");
    apply_committed_edit(&exec_a, &t_misc, &new_file, b"brand-new-file");
    let p_misc = exec_a
        .plan_rollback(&t_misc, WalSeq::ZERO)
        .expect("plan misc");
    exec_a.execute_plan(&p_misc.plan_id).expect("undo misc");
    assert!(!flowy_core::fs::exists(&new_file).expect("created removed"));
    assert_eq!(count_wal_vouchers(&conn, None), 0);
}

#[test]
fn small_rollback_reserve_exhaustion_reclaims_and_allows_rewrite_after_undo() {
    let ws = ScratchWorkspace::new("pr4c2-small-quota-reuse");
    let (_, cas, exec) = ws.open_stack("small-quota");
    let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
    conn.execute(
        "UPDATE quota_ledger SET total_limit_bytes = 64, rollback_reserve_bytes = 16 WHERE ledger_id = 1",
        [],
    )
    .expect("shrink isolated test rollback reserve to 16 B");

    let f1 = ws.path("first.txt");
    let f2 = ws.path("second.txt");
    fs::write(&f1, b"twelve-bytes").expect("seed 12B");
    fs::write(&f2, b"eight-by").expect("seed 8B");
    let t1 = TaskId::new("task-quota-1").expect("t1");
    let t2 = TaskId::new("task-quota-2").expect("t2");

    apply_committed_edit(&exec, &t1, &f1, b"v2");
    assert_eq!(cas.quota_snapshot().expect("q1").used_rollback_bytes, 12);

    // Reserve holds 12/16 B -> new 8 B backup must fail closed with QuotaExceeded.
    let err = exec
        .record_prepared_mutation(&t2, &f2, None)
        .expect_err("exhausted rollback reserve must reject write");
    assert!(matches!(
        err,
        RollbackError::Store(StoreError::QuotaExceeded { .. })
    ));
    assert_eq!(
        cas.quota_snapshot().expect("q1 still").used_rollback_bytes,
        12
    );

    // Legitimately undoing t1 reclaims the 12 B reserve so t2 can now back up and commit.
    let p1 = exec.plan_rollback(&t1, WalSeq::ZERO).expect("plan t1");
    exec.execute_plan(&p1.plan_id).expect("undo t1");
    assert_eq!(cas.quota_snapshot().expect("q0").used_rollback_bytes, 0);

    apply_committed_edit(&exec, &t2, &f2, b"v2-after-reclaim");
    assert_eq!(cas.quota_snapshot().expect("q2").used_rollback_bytes, 8);
    assert_eq!(count_wal_vouchers(&conn, Some(t2.as_str())), 1);
}

#[test]
fn ownership_edge_cases_nested_flowy_aliases_nonstandard_open_and_wrong_root_calls()
 {
    let ws = ScratchWorkspace::new("pr4c2-ownership-edges");
    let parent = ws.path("parent");
    let sub_incomplete = parent.join("sub_incomplete");
    let sub_nested = parent.join("sub_nested");
    let sibling = ws.path("sibling");
    let custom_cas_dir = ws.path("custom_cas_bucket");
    fs::create_dir_all(sub_incomplete.join(".flowy"))
        .expect("incomplete .flowy");
    fs::create_dir_all(&sub_nested).expect("sub_nested");
    fs::create_dir_all(&sibling).expect("sibling");

    let (store, _, _) = ws.open_stack("ownership-edges");
    let cas_parent =
        CasStore::for_workspace(&parent, Arc::clone(&store)).expect("parent");
    let cas_nested = CasStore::for_workspace(&sub_nested, Arc::clone(&store))
        .expect("nested");
    let cas_sibling =
        CasStore::for_workspace(&sibling, Arc::clone(&store)).expect("sibling");
    let cas_custom =
        CasStore::open(custom_cas_dir, Arc::clone(&store)).expect("custom");

    let exec_parent = RollbackExecutor::new(cas_parent);
    let exec_nested = RollbackExecutor::new(cas_nested.clone());
    let exec_sibling = RollbackExecutor::new(cas_sibling.clone());
    let exec_custom = RollbackExecutor::new(cas_custom.clone());

    // 1. Nested workspace plan is owned ONLY by sub_nested, NEVER by parent or custom.
    let nested_doc = sub_nested.join("inner.txt");
    fs::write(&nested_doc, b"nested-v0").expect("seed nested");
    let t_nested = TaskId::new("task-nested").expect("t_nested");
    apply_committed_edit(&exec_nested, &t_nested, &nested_doc, b"nested-v1");
    let p_nested = exec_nested
        .plan_rollback(&t_nested, WalSeq::ZERO)
        .expect("plan nested");

    assert!(exec_parent.execute_next_step(&p_nested.plan_id).is_err());
    assert!(exec_custom.execute_next_step(&p_nested.plan_id).is_err());
    assert_eq!(
        exec_parent
            .resume_incomplete_plans_report()
            .expect("parent resume")
            .completed
            .len(),
        0
    );
    assert_eq!(
        exec_custom
            .resume_incomplete_plans_report()
            .expect("custom resume")
            .completed
            .len(),
        0
    );
    assert_eq!(
        exec_nested
            .get_plan(&p_nested.plan_id)
            .expect("q")
            .expect("plan")
            .state,
        RollbackPlanState::Planned
    );

    // 2. Dotted alias of same physical workspace executes seamlessly.
    let dotted_nested_cas = sub_nested.join(".").join(".flowy").join("cas");
    let cas_nested_alias =
        CasStore::open(dotted_nested_cas, Arc::clone(&store)).expect("alias");
    assert_eq!(cas_nested_alias.cas_root_key(), cas_nested.cas_root_key());
    let exec_nested_alias = RollbackExecutor::new(cas_nested_alias);
    exec_nested_alias
        .execute_plan(&p_nested.plan_id)
        .expect("alias completes nested plan");
    assert_eq!(fs::read(&nested_doc).expect("read"), b"nested-v0");

    // 3. Incomplete inner `.flowy` (without `cas/`) stops parent ownership walk fail-closed
    //    both at prepare time (before any backup/WAL/quota) and if added later before commit.
    let inc_file = sub_incomplete.join("blocked.txt");
    fs::write(&inc_file, b"inner-12byte").expect("seed inner");
    let t_inc = TaskId::new("task-incomplete-inner").expect("t_inc");
    assert!(
        exec_parent
            .record_prepared_mutation(&t_inc, &inc_file, None)
            .is_err(),
        "inner .flowy without cas/ must reject prepare before charging quota or writing WAL"
    );
    assert_eq!(store.list_mutation_wal(&t_inc).expect("wal").len(), 0);

    let sub_late = parent.join("sub_late_flowy");
    fs::create_dir_all(&sub_late).expect("sub_late");
    let late_file = sub_late.join("late.txt");
    let t_late = TaskId::new("task-late-inner").expect("t_late");
    let w_late = exec_parent
        .record_prepared_mutation(&t_late, &late_file, None)
        .expect("record before inner .flowy existed");
    fs::create_dir_all(sub_late.join(".flowy")).expect("add inner .flowy");
    assert!(
        exec_parent
            .commit_mutation(
                &t_late,
                w_late.wal_seq,
                ContentDigest::from_bytes(b"x")
            )
            .is_err(),
        "inner .flowy created after prepare must still block commit fail-closed"
    );

    // 4. Wrong root cannot commit or abort a live Prepared entry even when holding same digest.
    let p_doc = parent.join("guarded.txt");
    fs::write(&p_doc, b"same-digest-bytes").expect("seed p");
    cas_sibling
        .store_bytes(b"same-digest-bytes", QuotaReservationKind::Regular)
        .expect("sibling holds same digest");
    let t_p = TaskId::new("task-parent-prep").expect("t_p");
    let w_p = exec_parent
        .record_prepared_mutation(&t_p, &p_doc, None)
        .expect("prep parent");
    assert!(
        exec_sibling
            .commit_mutation(&t_p, w_p.wal_seq, ContentDigest::from_bytes(b"x"))
            .is_err()
    );
    assert!(
        exec_sibling
            .abort_prepared_mutation(&t_p, w_p.wal_seq)
            .is_err()
    );
    exec_parent
        .abort_prepared_mutation(&t_p, w_p.wal_seq)
        .expect("owner aborts cleanly");

    // 5. New-file Prepared entry already written on disk must reject abort and allow explicit rollback.
    let created_doc = parent.join("newly_created.txt");
    let t_new = TaskId::new("task-new-after-write").expect("t_new");
    let w_new = exec_parent
        .record_prepared_mutation(&t_new, &created_doc, None)
        .expect("prep new");
    atomic_write_durable(&created_doc, b"created-before-sync-err")
        .expect("write new file");
    assert!(
        exec_parent
            .abort_prepared_mutation(&t_new, w_new.wal_seq)
            .is_err(),
        "abort must reject when new file already appeared on disk"
    );
    let p_new_ord = exec_parent
        .plan_rollback(&t_new, WalSeq::ZERO)
        .expect("plan new ordinary");
    assert!(
        matches!(
            exec_parent.execute_plan(&p_new_ord.plan_id),
            Err(RollbackError::PreparedContentUnverified { .. })
        ),
        "ordinary undo must refuse deleting unverified new-file Prepared entry"
    );
    assert_eq!(
        fs::read(&created_doc).expect("created file preserved"),
        b"created-before-sync-err"
    );
    let p_new = exec_parent
        .plan_rollback(&t_new, WalSeq::ZERO)
        .expect("plan new conflict-preserving");
    let rep_new = exec_parent
        .execute_plan_preserving_conflicts(&p_new.plan_id)
        .expect("conflict-preserving undo backs up and deletes created file");
    assert_eq!(rep_new.preserved_copies.len(), 1);
    assert_eq!(
        fs::read(&rep_new.preserved_copies[0].copy_path)
            .expect("read preserved new-file copy"),
        b"created-before-sync-err"
    );
    assert!(!flowy_core::fs::exists(&created_doc).expect("removed"));

    // 6. Non-standard `CasStore::open(custom_cas_dir)` owns its OWN vouchered plans, NOT unknown plans.
    let standalone_dir = ScratchWorkspace::new("pr4c2-custom-standalone");
    let custom_file = standalone_dir.path("standalone_doc.txt");
    let custom_orig = b"custom-v0";
    let custom_digest = ContentDigest::from_bytes(custom_orig);
    fs::write(&custom_file, custom_orig).expect("seed custom");
    let quota_before_custom = cas_custom
        .quota_snapshot()
        .expect("q before custom")
        .used_rollback_bytes;
    let t_custom = TaskId::new("task-custom").expect("t_custom");
    apply_committed_edit(&exec_custom, &t_custom, &custom_file, b"custom-v1");
    let p_custom = exec_custom
        .plan_rollback(&t_custom, WalSeq::ZERO)
        .expect("plan custom");
    exec_custom
        .execute_plan(&p_custom.plan_id)
        .expect("custom executes own vouchered plan");
    assert_eq!(fs::read(&custom_file).expect("read custom"), custom_orig);
    assert!(
        cas_custom
            .get_object(&custom_digest)
            .expect("custom obj gone")
            .is_none()
    );
    assert_eq!(
        cas_custom
            .quota_snapshot()
            .expect("q custom")
            .used_rollback_bytes,
        quota_before_custom
    );
}

#[test]
fn step5_sql_fault_injection_rolls_back_atomically_and_resumes_on_before() {
    let cases = [
        (
            "voucher_delete",
            "CREATE TRIGGER inject_step5_err BEFORE DELETE ON wal_rollback_pins \
             BEGIN SELECT RAISE(ABORT, 'injected voucher delete fault'); END;",
        ),
        (
            "root_delete",
            "CREATE TRIGGER inject_step5_err BEFORE DELETE ON cas_object_roots \
             BEGIN SELECT RAISE(ABORT, 'injected root delete fault'); END;",
        ),
        (
            "plan_save",
            "CREATE TRIGGER inject_step5_err BEFORE UPDATE ON rollback_plans \
             WHEN NEW.state = 'completed' \
             BEGIN SELECT RAISE(ABORT, 'injected plan save fault'); END;",
        ),
    ];

    for (label, trigger_sql) in cases {
        let ws = ScratchWorkspace::new(&format!("pr4c2-fault-{label}"));
        let (store, cas, exec) = ws.open_stack(&format!("boot-{label}"));
        let doc = ws.path("target.txt");
        let original = b"step5-atomic-original";
        let digest = ContentDigest::from_bytes(original);
        fs::write(&doc, original).expect("seed");
        let task = TaskId::new(format!("task-{label}")).expect("task");
        apply_committed_edit(&exec, &task, &doc, b"mutated");

        let plan = exec.plan_rollback(&task, WalSeq::ZERO).expect("plan");
        let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
        conn.execute_batch(trigger_sql).expect("install trigger");

        let err = exec
            .execute_next_step(&plan.plan_id)
            .expect_err("injected Step 5 fault must fail");
        assert!(
            err.to_string().contains("injected"),
            "[{label}] unexpected error: {err:?}"
        );

        // Step 4 restored disk to `before`, while Step 5 rolled back ALL SQLite mutations cleanly.
        assert_eq!(fs::read(&doc).expect("disk restored"), original);
        let mid_plan = exec
            .get_plan(&plan.plan_id)
            .expect("q plan")
            .expect("plan exists");
        assert_eq!(mid_plan.state, RollbackPlanState::InProgress);
        assert_eq!(mid_plan.current_wal_seq, WalSeq::new(1));
        assert_eq!(
            store.list_mutation_wal(&task).expect("wal")[0].intent_state,
            WalIntentState::Committed
        );
        assert_eq!(count_wal_vouchers(&conn, Some(task.as_str())), 1);
        let root = cas.get_root_ref(&digest).expect("root").expect("kept");
        assert_eq!((root.ref_count, root.rollback_pin_count), (1, 1));
        assert_eq!(
            cas.quota_snapshot().expect("q").used_rollback_bytes,
            original.len() as u64
        );
        cas.verify_object(&digest)
            .expect("blob preserved after fault");

        // Remove fault -> next step settles cleanly on already-restored `before` with zero double-write.
        conn.execute_batch("DROP TRIGGER inject_step5_err;")
            .expect("drop trigger");
        let step = exec
            .execute_next_step(&plan.plan_id)
            .expect("resume after fault");
        match step {
            RollbackStepOutcome::Stepped {
                plan: final_plan,
                disk_mutated,
                ..
            } => {
                assert_eq!(final_plan.state, RollbackPlanState::Completed);
                assert!(!disk_mutated);
            }
            RollbackStepOutcome::AlreadyCompleted(_) => {
                panic!("[{label}] expected Stepped completion")
            }
        }
        assert_eq!(count_wal_vouchers(&conn, None), 0);
        assert!(cas.get_object(&digest).expect("obj gone").is_none());
        assert_eq!(cas.quota_snapshot().expect("q0").used_rollback_bytes, 0);
    }
}

#[test]
fn dual_connection_barrier_serialization_for_execute_and_abort() {
    use std::sync::Barrier;

    // 1. Two independent connections race `execute_next_step` on the same 2-step plan.
    {
        let ws = ScratchWorkspace::new("pr4c2-race-exec");
        let db_path = ws.path("runtime.sqlite3");
        let doc = ws.path("race.txt");
        fs::write(&doc, b"v0-base").expect("seed");
        let (_, cas, exec) = ws.open_stack("race-setup");
        let task = TaskId::new("task-race-exec").expect("task");
        apply_committed_edit(&exec, &task, &doc, b"v1-mid");
        apply_committed_edit(&exec, &task, &doc, b"v2-top");
        let plan = exec.plan_rollback(&task, WalSeq::ZERO).expect("plan");
        drop((cas, exec));

        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for idx in 0..2 {
            let db = db_path.clone();
            let root = ws.0.clone();
            let pid = plan.plan_id.clone();
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let st = Arc::new(
                    RuntimeStore::open(
                        &db,
                        BootId::new(format!("race-exec-{idx}")).expect("boot"),
                        HostImmutableConfig::default(),
                    )
                    .expect("open conn"),
                );
                let c = CasStore::for_workspace(&root, st).expect("cas");
                let e = RollbackExecutor::new(c);
                b.wait();
                let mut stepped = 0_usize;
                for _ in 0..500 {
                    match e.execute_next_step(&pid) {
                        Ok(RollbackStepOutcome::Stepped { .. }) => stepped += 1,
                        Ok(RollbackStepOutcome::AlreadyCompleted(_)) => break,
                        Err(RollbackError::Io(err))
                            if err.kind() == std::io::ErrorKind::WouldBlock =>
                        {
                            std::thread::sleep(
                                std::time::Duration::from_millis(2),
                            );
                        }
                        Err(err) => panic!("unexpected step error: {err:?}"),
                    }
                }
                stepped
            }));
        }
        let total_steps: usize = handles
            .into_iter()
            .map(|h| h.join().expect("thread join"))
            .sum();
        assert_eq!(total_steps, 2, "each WAL step must execute exactly once");
        assert_eq!(fs::read(&doc).expect("restored"), b"v0-base");
        let (_, cas_check, _) = ws.open_stack("race-verify");
        let conn = open_isolated_sqlite(&db_path);
        assert_eq!(count_wal_vouchers(&conn, None), 0);
        assert_eq!(
            cas_check.quota_snapshot().expect("q0").used_rollback_bytes,
            0
        );
    }

    // 2. Two independent connections race `abort_prepared_mutation` vs `plan_rollback`+`execute_plan`.
    {
        let ws = ScratchWorkspace::new("pr4c2-race-abort-vs-undo");
        let db_path = ws.path("runtime.sqlite3");
        let doc = ws.path("prep.txt");
        fs::write(&doc, b"orig-prep").expect("seed");
        let (_, cas, exec) = ws.open_stack("race-abort-setup");
        let task = TaskId::new("task-race-abort").expect("task");
        let wal = exec
            .record_prepared_mutation(&task, &doc, None)
            .expect("prep");
        drop((cas, exec));

        let barrier = Arc::new(Barrier::new(2));
        let db1 = db_path.clone();
        let root1 = ws.0.clone();
        let t1 = task.clone();
        let seq = wal.wal_seq;
        let b1 = Arc::clone(&barrier);
        let h_abort = std::thread::spawn(move || {
            let st = Arc::new(
                RuntimeStore::open(
                    &db1,
                    BootId::new("race-abort").expect("boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open"),
            );
            let e = RollbackExecutor::new(
                CasStore::for_workspace(&root1, st).expect("cas"),
            );
            b1.wait();
            e.abort_prepared_mutation(&t1, seq).is_ok()
        });

        let db2 = db_path.clone();
        let root2 = ws.0.clone();
        let t2 = task;
        let b2 = Arc::clone(&barrier);
        let h_undo = std::thread::spawn(move || {
            let st = Arc::new(
                RuntimeStore::open(
                    &db2,
                    BootId::new("race-undo").expect("boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open"),
            );
            let e = RollbackExecutor::new(
                CasStore::for_workspace(&root2, Arc::clone(&st)).expect("cas"),
            );
            b2.wait();
            if let Ok(Some(excl)) = st.try_lock_writer_exclusive() {
                if let Ok(plan) =
                    e.plan_rollback_with_guard(&t2, WalSeq::ZERO, &excl)
                {
                    e.execute_plan_with_guard(&plan.plan_id, &excl).is_ok()
                } else {
                    false
                }
            } else {
                false
            }
        });

        let abort_ok = h_abort.join().expect("join abort");
        let undo_ok = h_undo.join().expect("join undo");
        assert!(abort_ok || undo_ok, "at least one path must settle cleanly");
        assert_eq!(fs::read(&doc).expect("file intact"), b"orig-prep");

        let (_, cas_check, _) = ws.open_stack("race-abort-verify");
        let conn = open_isolated_sqlite(&db_path);
        assert_eq!(count_wal_vouchers(&conn, None), 0);
        assert_eq!(
            cas_check.quota_snapshot().expect("q0").used_rollback_bytes,
            0
        );
        let fk_errors: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_foreign_key_check;",
                [],
                |r| r.get(0),
            )
            .expect("fk check");
        assert_eq!(fk_errors, 0);
    }
}

#[test]
fn l2_hardening_missing_wal_wrong_root_commit_race_and_nonstandard_open_lifecycle()
 {
    use std::sync::Barrier;

    // 1. Standard wrong root B cannot mutate A's missing-WAL or `current <= target` Planned plans.
    {
        let ws = ScratchWorkspace::new("pr4c2-l2-wrong-root-missing");
        let db_path = ws.path("runtime.sqlite3");
        let a = ws.path("ws-a");
        let b = ws.path("ws-b");
        fs::create_dir_all(&a).expect("a");
        fs::create_dir_all(&b).expect("b");
        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("boot-l2-1").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("open"),
        );
        let ea = RollbackExecutor::new(
            CasStore::for_workspace(&a, Arc::clone(&store)).expect("ca"),
        );
        let eb = RollbackExecutor::new(
            CasStore::for_workspace(&b, Arc::clone(&store)).expect("cb"),
        );
        let task = TaskId::new("task-a-gap").expect("tid");
        let doc = a.join("doc.txt");
        fs::write(&doc, b"v0").expect("seed");
        apply_committed_edit(&ea, &task, &doc, b"v1");

        // Seed a `Planned` plan whose WAL range (target=1, current=2) references a missing WAL row
        // (`wal_seq=2` absent): wrong root B MUST NOT flip `Planned -> InProgress/Failed`.
        let conn = open_isolated_sqlite(&db_path);
        enable_fixture_writer_version(&conn);
        conn.execute(
            "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms)
             VALUES ('rb-gap-a', ?1, 1, 2, 'planned', NULL, 100)",
            [task.as_str()],
        )
        .expect("seed missing-wal gap plan");
        assert!(eb.execute_next_step("rb-gap-a").is_err());
        let still_planned =
            ea.get_plan("rb-gap-a").expect("q").expect("exists");
        assert_eq!(still_planned.state, RollbackPlanState::Planned);
        assert!(still_planned.last_error.is_none());

        // Seed a `Planned` plan with `current_wal_seq == target_wal_seq` belonging to A:
        // wrong root B MUST NOT transition it to Completed.
        let task2 = TaskId::new("task-a-noop").expect("tid2");
        let doc2 = a.join("doc2.txt");
        fs::write(&doc2, b"v0").expect("seed2");
        apply_committed_edit(&ea, &task2, &doc2, b"v1");
        conn.execute(
            "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms)
             VALUES ('rb-noop-a', ?1, 1, 1, 'planned', NULL, 100)",
            [task2.as_str()],
        )
        .expect("seed planned noop");
        assert!(eb.execute_next_step("rb-noop-a").is_err());
        assert_eq!(
            ea.get_plan("rb-noop-a").expect("q2").expect("p2").state,
            RollbackPlanState::Planned
        );
        // Owner A can still settle its own plan cleanly.
        assert!(matches!(
            ea.execute_next_step("rb-noop-a").expect("owner completes"),
            RollbackStepOutcome::AlreadyCompleted(p) if p.state == RollbackPlanState::Completed
        ));
    }

    // 2. Dual-connection barrier race: `commit_mutation` vs `execute_next_step` never split-brains.
    {
        let ws = ScratchWorkspace::new("pr4c2-l2-commit-vs-exec");
        let db_path = ws.path("runtime.sqlite3");
        let doc = ws.path("doc.txt");
        fs::write(&doc, b"orig-h0").expect("seed");
        let (_, cas, exec) = ws.open_stack("boot-commit-race");
        let task = TaskId::new("task-commit-race").expect("tid");
        let wal = exec
            .record_prepared_mutation(&task, &doc, None)
            .expect("prep");
        atomic_write_durable(&doc, b"new-h1").expect("write h1");
        exec.record_prepared_written_digest(
            &task,
            wal.wal_seq,
            ContentDigest::from_bytes(b"new-h1"),
        )
        .expect("record trusted post-write digest");
        let plan = exec.plan_rollback(&task, WalSeq::ZERO).expect("plan");
        drop((cas, exec));

        let barrier = Arc::new(Barrier::new(2));
        let db1 = db_path.clone();
        let root1 = ws.0.clone();
        let t1 = task;
        let seq = wal.wal_seq;
        let b1 = Arc::clone(&barrier);
        let h_commit = std::thread::spawn(move || {
            let st = Arc::new(
                RuntimeStore::open(
                    &db1,
                    BootId::new("race-commit").expect("boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open"),
            );
            let e = RollbackExecutor::new(
                CasStore::for_workspace(&root1, st).expect("cas"),
            );
            b1.wait();
            e.commit_mutation(&t1, seq, ContentDigest::from_bytes(b"new-h1"))
        });

        let db2 = db_path;
        let root2 = ws.0.clone();
        let pid = plan.plan_id;
        let b2 = Arc::clone(&barrier);
        let h_exec = std::thread::spawn(move || {
            let st = Arc::new(
                RuntimeStore::open(
                    &db2,
                    BootId::new("race-exec").expect("boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open"),
            );
            let e = RollbackExecutor::new(
                CasStore::for_workspace(&root2, st).expect("cas"),
            );
            b2.wait();
            let mut last_res = Err(RollbackError::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "not attempted",
            )));
            for _ in 0..500 {
                match e.execute_next_step(&pid) {
                    Err(RollbackError::Io(err))
                        if err.kind() == std::io::ErrorKind::WouldBlock =>
                    {
                        last_res = Err(RollbackError::Io(err));
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    other => {
                        last_res = other;
                        break;
                    }
                }
            }
            last_res
        });

        let commit_res = h_commit.join().expect("join commit");
        let exec_res = h_exec.join().expect("join exec");
        assert!(
            commit_res.is_err(),
            "commit_mutation MUST fail closed while an active rollback plan exists"
        );
        assert!(
            exec_res.is_ok(),
            "execute_next_step must complete rollback cleanly: {exec_res:?}"
        );
        assert_eq!(fs::read(&doc).expect("restored"), b"orig-h0");
        let (_, cas_check, _) = ws.open_stack("verify-commit-race");
        assert_eq!(
            cas_check.quota_snapshot().expect("q0").used_rollback_bytes,
            0
        );
    }

    // 3. Non-standard `CasStore::open`: partial -> full undo, abort -> retry -> undo, and abort-vs-plan race.
    {
        let db_dir = ScratchWorkspace::new("pr4c2-l2-custom-db");
        let custom_cas = ScratchWorkspace::new("pr4c2-l2-custom-cas");
        let work_dir = ScratchWorkspace::new("pr4c2-l2-custom-work");
        let db_path = db_dir.path("runtime.sqlite3");
        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("boot-custom-life").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("open"),
        );
        let cas = CasStore::open(custom_cas.0.clone(), Arc::clone(&store))
            .expect("open custom");
        let exec = RollbackExecutor::new(cas.clone());

        // 3a. Partial -> full undo on non-standard CasStore::open (10 -> 6 -> 0 B).
        let doc1 = work_dir.path("partial.txt");
        fs::write(&doc1, b"before").expect("seed");
        let t_part = TaskId::new("task-custom-partial").expect("tp");
        apply_committed_edit(&exec, &t_part, &doc1, b"next");
        apply_committed_edit(&exec, &t_part, &doc1, b"latest");
        assert_eq!(cas.quota_snapshot().expect("q10").used_rollback_bytes, 10);
        let p_part = exec
            .plan_rollback(&t_part, WalSeq::new(1))
            .expect("plan partial");
        exec.execute_plan(&p_part.plan_id).expect("exec partial");
        assert_eq!(cas.quota_snapshot().expect("q6").used_rollback_bytes, 6);
        let p_full = exec
            .plan_rollback(&t_part, WalSeq::ZERO)
            .expect("plan full after partial");
        exec.execute_plan(&p_full.plan_id).expect("exec full");
        assert_eq!(fs::read(&doc1).expect("read1"), b"before");
        assert_eq!(cas.quota_snapshot().expect("q0").used_rollback_bytes, 0);

        // 3b. Abort -> retry -> full undo on non-standard CasStore::open.
        let doc2 = work_dir.path("retry.txt");
        fs::write(&doc2, b"alpha").expect("seed2");
        let t_retry = TaskId::new("task-custom-retry").expect("tr");
        let w1 = exec
            .record_prepared_mutation(&t_retry, &doc2, None)
            .expect("prep1");
        exec.abort_prepared_mutation(&t_retry, w1.wal_seq)
            .expect("abort1");
        apply_committed_edit(&exec, &t_retry, &doc2, b"beta");
        let p_retry = exec
            .plan_rollback(&t_retry, WalSeq::ZERO)
            .expect("plan retry");
        exec.execute_plan(&p_retry.plan_id).expect("exec retry");
        assert_eq!(fs::read(&doc2).expect("read2"), b"alpha");
        assert_eq!(
            cas.quota_snapshot().expect("q0 retry").used_rollback_bytes,
            0
        );

        // 3c. Concurrent abort vs plan_rollback on non-standard CasStore::open never leaves stuck Planned plan.
        let doc3 = work_dir.path("race.txt");
        fs::write(&doc3, b"gamma").expect("seed3");
        let t_race = TaskId::new("task-custom-race").expect("trace");
        let w_race = exec
            .record_prepared_mutation(&t_race, &doc3, None)
            .expect("prep3");
        drop((cas, exec, store));

        let barrier = Arc::new(Barrier::new(2));
        let db1 = db_path.clone();
        let cas1 = custom_cas.0.clone();
        let tr1 = t_race.clone();
        let b1 = Arc::clone(&barrier);
        let h_abort = std::thread::spawn(move || {
            let st = Arc::new(
                RuntimeStore::open(
                    &db1,
                    BootId::new("custom-race-a").expect("boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open"),
            );
            let e = RollbackExecutor::new(CasStore::open(cas1, st).expect("c"));
            b1.wait();
            e.abort_prepared_mutation(&tr1, w_race.wal_seq).is_ok()
        });
        let db2 = db_path.clone();
        let cas2 = custom_cas.0.clone();
        let tr2 = t_race;
        let b2 = Arc::clone(&barrier);
        let h_plan = std::thread::spawn(move || {
            let st = Arc::new(
                RuntimeStore::open(
                    &db2,
                    BootId::new("custom-race-p").expect("boot"),
                    HostImmutableConfig::default(),
                )
                .expect("open"),
            );
            let e = RollbackExecutor::new(
                CasStore::open(cas2, Arc::clone(&st)).expect("c"),
            );
            b2.wait();
            if let Ok(Some(excl)) = st.try_lock_writer_exclusive() {
                if let Ok(plan) =
                    e.plan_rollback_with_guard(&tr2, WalSeq::ZERO, &excl)
                {
                    e.execute_plan_with_guard(&plan.plan_id, &excl)
                        .expect("planned must execute");
                    true
                } else {
                    false
                }
            } else {
                false
            }
        });
        let a_ok = h_abort.join().expect("join a");
        let p_ok = h_plan.join().expect("join p");
        assert!(a_ok ^ p_ok, "exactly one of abort or plan must win");
        let st_end = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("custom-race-end").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("open"),
        );
        let cas_end = CasStore::open(custom_cas.0.clone(), st_end).expect("c");
        let exec_end = RollbackExecutor::new(cas_end.clone());
        assert_eq!(exec_end.list_incomplete_plans().expect("plans").len(), 0);
        assert_eq!(
            cas_end
                .quota_snapshot()
                .expect("q0 end")
                .used_rollback_bytes,
            0
        );
    }

    // 4. Multi-holder `UPDATE ON cas_object_roots` Step 5 fault & `abort_prepared_mutation` voucher-delete fault.
    {
        let ws = ScratchWorkspace::new("pr4c2-l2-extra-faults");
        let (store, cas, exec) = ws.open_stack("boot-extra-faults");
        let f1 = ws.path("f1.txt");
        let f2 = ws.path("f2.txt");
        fs::write(&f1, b"shared-fault").expect("seed1");
        fs::write(&f2, b"shared-fault").expect("seed2");
        let t1 = TaskId::new("task-ef-1").expect("t1");
        let t2 = TaskId::new("task-ef-2").expect("t2");
        let w1 = exec.record_prepared_mutation(&t1, &f1, None).expect("p1");
        apply_committed_edit(&exec, &t2, &f2, b"mutated2");

        let conn = open_isolated_sqlite(&ws.path("runtime.sqlite3"));
        // 4a. Inject voucher-delete fault during abort -> rolls back WAL state & pin atomically.
        conn.execute_batch(
            "CREATE TRIGGER inject_abort_fault BEFORE DELETE ON wal_rollback_pins \
             BEGIN SELECT RAISE(ABORT, 'injected abort voucher fault'); END;",
        )
        .expect("install abort trigger");
        assert!(exec.abort_prepared_mutation(&t1, w1.wal_seq).is_err());
        assert_eq!(
            store.list_mutation_wal(&t1).expect("wal1")[0].intent_state,
            WalIntentState::Prepared
        );
        assert_eq!(count_wal_vouchers(&conn, None), 2);
        conn.execute_batch("DROP TRIGGER inject_abort_fault;")
            .expect("drop abort trigger");

        // 4b. Multi-holder UPDATE ON cas_object_roots fault during Step 5 -> rolls back atomically & resumes.
        let p2 = exec.plan_rollback(&t2, WalSeq::ZERO).expect("plan t2");
        conn.execute_batch(
            "CREATE TRIGGER inject_count_upd_fault BEFORE UPDATE ON cas_object_roots \
             BEGIN SELECT RAISE(ABORT, 'injected root count update fault'); END;",
        )
        .expect("install upd trigger");
        assert!(exec.execute_next_step(&p2.plan_id).is_err());
        assert_eq!(count_wal_vouchers(&conn, None), 2);
        assert_eq!(
            exec.get_plan(&p2.plan_id).expect("q").expect("p").state,
            RollbackPlanState::InProgress
        );
        conn.execute_batch("DROP TRIGGER inject_count_upd_fault;")
            .expect("drop upd trigger");
        exec.execute_plan(&p2.plan_id).expect("resume t2");
        exec.abort_prepared_mutation(&t1, w1.wal_seq)
            .expect("abort t1");
        assert_eq!(count_wal_vouchers(&conn, None), 0);
        assert_eq!(cas.quota_snapshot().expect("q0 ef").used_rollback_bytes, 0);
    }

    // 5. Swapped-order asymmetric OS roots (B owns, A direct-executes before resume, then B finishes).
    {
        let ws = ScratchWorkspace::new("pr4c2-l2-swapped-roots");
        #[cfg(windows)]
        let (a, b) = (ws.path("team-\u{0130}"), ws.path("team-i\u{0307}"));
        #[cfg(not(windows))]
        let (a, b) = (ws.path("team\\client"), ws.path("team/client"));
        fs::create_dir_all(&a).expect("a");
        fs::create_dir_all(&b).expect("b");
        let (store, _, _) = ws.open_stack("boot-swap");
        let ca = CasStore::for_workspace(&a, Arc::clone(&store)).expect("ca");
        let cb = CasStore::for_workspace(&b, Arc::clone(&store)).expect("cb");
        let (ea, eb) =
            (RollbackExecutor::new(ca), RollbackExecutor::new(cb.clone()));
        let tb = TaskId::new("task-owner-b").expect("tb");
        let doc_b = b.join("doc.txt");
        fs::write(&doc_b, b"b-orig").expect("seed b");
        apply_committed_edit(&eb, &tb, &doc_b, b"b-edit");
        let pb = eb.plan_rollback(&tb, WalSeq::ZERO).expect("plan b");

        assert!(ea.execute_next_step(&pb.plan_id).is_err());
        let rep_a = ea.resume_incomplete_plans_report().expect("resume a");
        assert_eq!(rep_a.completed.len(), 0);
        assert_eq!(rep_a.failed_task_ids.len(), 0);
        assert_eq!(
            eb.get_plan(&pb.plan_id).expect("qb").expect("pb").state,
            RollbackPlanState::Planned
        );
        let rep_b = eb.resume_incomplete_plans_report().expect("resume b");
        assert_eq!(rep_b.completed.len(), 1);
        assert_eq!(fs::read(&doc_b).expect("read b"), b"b-orig");
        assert_eq!(cb.quota_snapshot().expect("q0 b").used_rollback_bytes, 0);
    }
}

#[test]
fn interrogate_regressions_prepare_gate_nonstandard_hijack_and_damaged_resume()
{
    // 1A. Existing file inside nested `.flowy` fails closed at `record_prepared_mutation`
    //     with zero WAL rows, zero vouchers, and zero trapped rollback quota.
    {
        let ws = ScratchWorkspace::new("pr4c2-reg-1a");
        let parent = ws.path("parent");
        let sub = parent.join("sub_inner");
        fs::create_dir_all(sub.join(".flowy")).expect("inner .flowy");
        let doc = sub.join("doc.txt");
        fs::write(&doc, b"original-12b").expect("seed doc");

        let (store, _, _) = ws.open_stack("boot-reg-1a");
        let cas =
            CasStore::for_workspace(&parent, Arc::clone(&store)).expect("cas");
        let exec = RollbackExecutor::new(cas.clone());
        let tid = TaskId::new("task-reg-1a").expect("tid");

        assert!(matches!(
            exec.record_prepared_mutation(&tid, &doc, None),
            Err(RollbackError::UnsafeTargetPath(_, _))
        ));
        assert_eq!(store.list_mutation_wal(&tid).expect("wal").len(), 0);
        assert_eq!(cas.quota_snapshot().expect("q0").used_rollback_bytes, 0);
    }

    // 1B. `record_prepared_mutation` rejects with `ActivePlanExists` while a plan is active
    //     (both existing-file and new-file branches), preventing stale-Prepared undo clobber.
    {
        let ws = ScratchWorkspace::new("pr4c2-reg-1b");
        let (store, cas, exec) = ws.open_stack("boot-reg-1b");
        let doc = ws.path("doc.txt");
        let new_file = ws.path("new.txt");
        fs::write(&doc, b"v0").expect("v0");
        let tid = TaskId::new("task-reg-1b").expect("tid");
        apply_committed_edit(&exec, &tid, &doc, b"v1");
        let p1 = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan 1");
        let quota_before = cas.quota_snapshot().expect("q").used_rollback_bytes;

        assert!(matches!(
            exec.record_prepared_mutation(&tid, &doc, None),
            Err(RollbackError::ActivePlanExists(_, _))
        ));
        assert!(matches!(
            exec.record_prepared_mutation(&tid, &new_file, None),
            Err(RollbackError::ActivePlanExists(_, _))
        ));
        assert_eq!(store.list_mutation_wal(&tid).expect("wal").len(), 1);
        assert_eq!(
            cas.quota_snapshot()
                .expect("q unchanged")
                .used_rollback_bytes,
            quota_before
        );

        exec.execute_plan(&p1.plan_id).expect("exec p1");
        assert_eq!(fs::read(&doc).expect("read v0"), b"v0");
        assert_eq!(cas.quota_snapshot().expect("q0").used_rollback_bytes, 0);
    }

    // 1C. Non-standard `CasStore::open` rejects unvouchered new-file prepare up front so
    //     prior vouchered mutations remain fully rollbackable with zero quota leak.
    {
        let ws = ScratchWorkspace::new("pr4c2-reg-1c");
        let custom_cas_dir = ws.path("custom_cas");
        let work_dir = ScratchWorkspace::new("pr4c2-reg-1c-work");
        let existing = work_dir.path("a.txt");
        let new_file = work_dir.path("new.txt");
        fs::write(&existing, b"before").expect("seed");

        let (store, _, _) = ws.open_stack("boot-reg-1c");
        let cas = CasStore::open(custom_cas_dir, Arc::clone(&store))
            .expect("open custom");
        let exec = RollbackExecutor::new(cas.clone());
        let tid = TaskId::new("task-reg-1c").expect("tid");
        apply_committed_edit(&exec, &tid, &existing, b"after!");

        assert!(matches!(
            exec.record_prepared_mutation(&tid, &new_file, None),
            Err(RollbackError::UnsafeTargetPath(_, _))
        ));
        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        exec.execute_plan(&plan.plan_id).expect("undo seq 1");
        assert_eq!(fs::read(&existing).expect("read"), b"before");
        assert_eq!(cas.quota_snapshot().expect("q0").used_rollback_bytes, 0);
    }

    // 2A+2B. Non-standard `CasStore::open` never leaves a voucherless `InProgress` plan,
    //        owner boot resume completes its own plan, and unrelated `exec_b` cannot hijack
    //        even a manually seeded voucherless `InProgress` row.
    {
        let ws = ScratchWorkspace::new("pr4c2-reg-2ab");
        let db_path = ws.path("runtime.sqlite3");
        let work_dir = ScratchWorkspace::new("pr4c2-reg-2ab-work");
        let doc = work_dir.path("doc.txt");
        fs::write(&doc, b"alpha").expect("seed");

        let store = Arc::new(
            RuntimeStore::open(
                &db_path,
                BootId::new("boot-reg-2ab").expect("boot"),
                HostImmutableConfig::default(),
            )
            .expect("open"),
        );
        let cas_a = CasStore::open(ws.path("custom_a"), Arc::clone(&store))
            .expect("cas_a");
        let cas_b = CasStore::open(ws.path("custom_b"), Arc::clone(&store))
            .expect("cas_b");
        let exec_a = RollbackExecutor::new(cas_a.clone());
        let exec_b = RollbackExecutor::new(cas_b);
        let tid = TaskId::new("task-reg-2ab").expect("tid");

        let w1 = exec_a
            .record_prepared_mutation(&tid, &doc, None)
            .expect("prep 1");
        exec_a
            .abort_prepared_mutation(&tid, w1.wal_seq)
            .expect("abort 1");
        apply_committed_edit(&exec_a, &tid, &doc, b"beta!");

        // Owner resumes Planned plan via resume_incomplete_plans_report; unrelated B skips it.
        let plan = exec_a.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        assert!(exec_b.execute_next_step(&plan.plan_id).is_err());
        let rep_b = exec_b.resume_incomplete_plans_report().expect("resume b");
        assert_eq!(rep_b.completed.len(), 0);
        assert_eq!(rep_b.failed_task_ids.len(), 0);

        let step = exec_a
            .execute_next_step(&plan.plan_id)
            .expect("step coalesces trailing Failed seq 1");
        assert!(matches!(
            step,
            RollbackStepOutcome::Stepped { plan: p, .. }
                if p.state == RollbackPlanState::Completed
                    && p.current_wal_seq == WalSeq::ZERO
        ));
        assert_eq!(fs::read(&doc).expect("read"), b"alpha");
        assert_eq!(cas_a.quota_snapshot().expect("q0").used_rollback_bytes, 0);

        // Even if a legacy/crashed DB row exists as voucherless InProgress, unrelated B must reject it.
        let conn = open_isolated_sqlite(&db_path);
        enable_fixture_writer_version(&conn);
        conn.execute(
            "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms)
             VALUES ('rb-voucherless-inprog', ?1, 0, 1, 'in_progress', NULL, 200)",
            [tid.as_str()],
        )
        .expect("seed voucherless in_progress");
        assert!(exec_b.execute_next_step("rb-voucherless-inprog").is_err());
        assert_eq!(
            exec_a
                .get_plan("rb-voucherless-inprog")
                .expect("q")
                .expect("exists")
                .state,
            RollbackPlanState::InProgress
        );
    }

    // 2C (store-level). Damaged workspace-owned `InProgress` plan is isolated to `Failed`
    //     and reported in `failed_task_ids` by its true owner, while other roots skip it.
    {
        let ws = ScratchWorkspace::new("pr4c2-reg-2c");
        let ws_a = ws.path("ws_a");
        let sub = ws_a.join("sub");
        let ws_b = ws.path("ws_b");
        fs::create_dir_all(&sub).expect("sub");
        fs::create_dir_all(&ws_b).expect("ws_b");
        let alpha = sub.join("alpha.txt");
        let beta = ws_a.join("beta.txt");
        fs::write(&alpha, b"alpha-v0").expect("a0");
        fs::write(&beta, b"beta-v0").expect("b0");

        let (store, _, _) = ws.open_stack("boot-reg-2c");
        let cas_a =
            CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("cas_a");
        let cas_b =
            CasStore::for_workspace(&ws_b, Arc::clone(&store)).expect("cas_b");
        let exec_a = RollbackExecutor::new(cas_a);
        let exec_b = RollbackExecutor::new(cas_b);
        let tid = TaskId::new("task-reg-2c").expect("tid");
        apply_committed_edit(&exec_a, &tid, &alpha, b"alpha-v1");
        apply_committed_edit(&exec_a, &tid, &beta, b"beta-v1");
        let plan = exec_a.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        exec_a.execute_next_step(&plan.plan_id).expect("step beta");
        assert_eq!(fs::read(&beta).expect("beta"), b"beta-v0");

        // Damage step 1 ownership boundary before resume.
        fs::create_dir_all(sub.join(".flowy")).expect("inner .flowy");

        // Wrong root B silently skips without mutating A's plan.
        let rep_b = exec_b.resume_incomplete_plans_report().expect("resume b");
        assert_eq!(rep_b.completed.len(), 0);
        assert_eq!(rep_b.failed_task_ids.len(), 0);
        assert_eq!(
            exec_a
                .get_plan(&plan.plan_id)
                .expect("qa")
                .expect("pa")
                .state,
            RollbackPlanState::InProgress
        );

        // True owner A isolates damaged plan to Failed and reports `tid` for freshness sync.
        let rep_a = exec_a.resume_incomplete_plans_report().expect("resume a");
        assert_eq!(rep_a.completed.len(), 0);
        assert_eq!(rep_a.failed_task_ids, vec![tid]);
        assert_eq!(
            exec_a
                .get_plan(&plan.plan_id)
                .expect("qa2")
                .expect("pa2")
                .state,
            RollbackPlanState::Failed
        );
    }

    // L2-R3 Trigger A & B: wrong root must NEVER classify another root's unvouchered
    // new-file plan (or parent 2-new-file plan with late nested `.flowy/cas`) as OwnedDamaged.
    {
        let ws = ScratchWorkspace::new("pr4c2-reg-l2-classify");
        let ws_a = ws.path("ws_a");
        let ws_b = ws.path("ws_b");
        let parent = ws.path("parent");
        let sub = parent.join("sub");
        fs::create_dir_all(&ws_a).expect("ws_a");
        fs::create_dir_all(&ws_b).expect("ws_b");
        fs::create_dir_all(&sub).expect("sub");

        let (store, _, _) = ws.open_stack("boot-reg-l2-classify");
        let cas_a =
            CasStore::for_workspace(&ws_a, Arc::clone(&store)).expect("cas_a");
        let cas_b =
            CasStore::for_workspace(&ws_b, Arc::clone(&store)).expect("cas_b");
        let cas_custom =
            CasStore::open(ws.path("custom_a"), Arc::clone(&store))
                .expect("custom_a");
        let exec_a = RollbackExecutor::new(cas_a);
        let exec_b = RollbackExecutor::new(cas_b);
        let exec_custom = RollbackExecutor::new(cas_custom);

        // Trigger A (standard ws_a + ws_b): seq 1 on ws_a, seq 2 new file on ws_b;
        // ws_b plans target=1..=2 -> ws_a resume must skip and keep plan_b Planned!
        let tid_cross = TaskId::new("task-cross-new").expect("tid_cross");
        let a_doc = ws_a.join("a.txt");
        fs::write(&a_doc, b"a-orig").expect("seed a");
        apply_committed_edit(&exec_a, &tid_cross, &a_doc, b"a-edit");

        let b_new = ws_b.join("b_new.txt");
        let w_b = exec_b
            .record_prepared_mutation(&tid_cross, &b_new, None)
            .expect("prep b_new");
        atomic_write_durable(&b_new, b"b-created").expect("write b_new");
        exec_b
            .commit_mutation(
                &tid_cross,
                w_b.wal_seq,
                ContentDigest::from_bytes(b"b-created"),
            )
            .expect("commit b_new");
        let plan_b = exec_b
            .plan_rollback(&tid_cross, WalSeq::new(1))
            .expect("plan_b");

        let rep_a = exec_a.resume_incomplete_plans_report().expect("resume a");
        assert_eq!(rep_a.completed.len(), 0);
        assert_eq!(rep_a.failed_task_ids.len(), 0);
        assert_eq!(
            exec_b
                .get_plan(&plan_b.plan_id)
                .expect("qb")
                .expect("pb")
                .state,
            RollbackPlanState::Planned
        );
        exec_b
            .execute_plan(&plan_b.plan_id)
            .expect("owner b executes intact plan_b");
        assert!(!flowy_core::fs::exists(&b_new).expect("b_new removed"));

        // Trigger A (non-standard custom_a + ws_b)
        let standalone = ScratchWorkspace::new("pr4c2-reg-l2-standalone");
        let c_doc = standalone.path("c.txt");
        fs::write(&c_doc, b"c-orig").expect("seed c");
        let tid_cross_custom =
            TaskId::new("task-cross-custom").expect("tid_cross_custom");
        apply_committed_edit(&exec_custom, &tid_cross_custom, &c_doc, b"c-new");
        let b_new2 = ws_b.join("b_new2.txt");
        let w_b2 = exec_b
            .record_prepared_mutation(&tid_cross_custom, &b_new2, None)
            .expect("prep b_new2");
        atomic_write_durable(&b_new2, b"b2").expect("write b2");
        exec_b
            .commit_mutation(
                &tid_cross_custom,
                w_b2.wal_seq,
                ContentDigest::from_bytes(b"b2"),
            )
            .expect("commit b2");
        let plan_b2 = exec_b
            .plan_rollback(&tid_cross_custom, WalSeq::new(1))
            .expect("plan_b2");
        let rep_custom = exec_custom
            .resume_incomplete_plans_report()
            .expect("resume custom");
        assert_eq!(rep_custom.completed.len(), 0);
        assert_eq!(rep_custom.failed_task_ids.len(), 0);
        assert_eq!(
            exec_b
                .get_plan(&plan_b2.plan_id)
                .expect("qb2")
                .expect("pb2")
                .state,
            RollbackPlanState::Planned
        );
        exec_b
            .execute_plan(&plan_b2.plan_id)
            .expect("owner b executes plan_b2");

        // Trigger B: parent creates 2 new files (top.txt + sub/inner.txt), plans 0..=2,
        // then nested sub/.flowy/cas opens -> exec_sub must skip without mutating parent's plan!
        let cas_parent = CasStore::for_workspace(&parent, Arc::clone(&store))
            .expect("cas_parent");
        let exec_parent = RollbackExecutor::new(cas_parent);
        let tid_parent = TaskId::new("task-parent-2new").expect("tid_parent");
        let top = parent.join("top.txt");
        let inner = sub.join("inner.txt");
        let wp1 = exec_parent
            .record_prepared_mutation(&tid_parent, &top, None)
            .expect("prep top");
        atomic_write_durable(&top, b"top").expect("write top");
        exec_parent
            .commit_mutation(
                &tid_parent,
                wp1.wal_seq,
                ContentDigest::from_bytes(b"top"),
            )
            .expect("commit top");
        let wp2 = exec_parent
            .record_prepared_mutation(&tid_parent, &inner, None)
            .expect("prep inner");
        atomic_write_durable(&inner, b"inner").expect("write inner");
        exec_parent
            .commit_mutation(
                &tid_parent,
                wp2.wal_seq,
                ContentDigest::from_bytes(b"inner"),
            )
            .expect("commit inner");
        let plan_parent = exec_parent
            .plan_rollback(&tid_parent, WalSeq::ZERO)
            .expect("plan parent");

        let cas_sub =
            CasStore::for_workspace(&sub, Arc::clone(&store)).expect("cas_sub");
        let exec_sub = RollbackExecutor::new(cas_sub);
        let rep_sub = exec_sub
            .resume_incomplete_plans_report()
            .expect("resume sub");
        assert_eq!(rep_sub.completed.len(), 0);
        assert_eq!(rep_sub.failed_task_ids.len(), 0);
        assert_eq!(
            exec_parent
                .get_plan(&plan_parent.plan_id)
                .expect("qp")
                .expect("pp")
                .state,
            RollbackPlanState::Planned
        );
    }
}

#[test]
fn prepared_undo_guards_external_edits_resume_trusted_digest_and_conflict_copy()
{
    let ws = ScratchWorkspace::new("p0-prepared-store-guards");
    let (store, cas, exec) = ws.open_stack("p0-store-1");

    // 1. Trusted writer-recorded post-write digest (`record_prepared_written_digest`):
    //    - Matches disk -> ordinary undo succeeds with 0 conflict copies & 0 B quota.
    let trusted_ok_file = ws.path("trusted_ok.txt");
    fs::write(&trusted_ok_file, b"orig-ok").expect("seed trusted_ok");
    let t_ok = TaskId::new("task-trusted-ok").expect("t_ok");
    let w_ok = exec
        .record_prepared_mutation(&t_ok, &trusted_ok_file, None)
        .expect("prep trusted_ok");
    atomic_write_durable(&trusted_ok_file, b"writer-known-bytes")
        .expect("write trusted_ok");
    exec.record_prepared_written_digest(
        &t_ok,
        w_ok.wal_seq,
        ContentDigest::from_bytes(b"writer-known-bytes"),
    )
    .expect("record trusted post-write digest");
    let p_ok = exec
        .plan_rollback(&t_ok, WalSeq::ZERO)
        .expect("plan trusted_ok");
    let r_ok = exec.execute_plan(&p_ok.plan_id).expect("exec trusted_ok");
    assert_eq!(r_ok.plan.state, RollbackPlanState::Completed);
    assert_eq!(r_ok.preserved_copies.len(), 0);
    assert_eq!(fs::read(&trusted_ok_file).expect("restored ok"), b"orig-ok");
    assert_eq!(cas.quota_snapshot().expect("q ok").used_rollback_bytes, 0);

    // 2. Trusted digest recorded, THEN user edits file afterwards -> ordinary undo
    //    rejects with TargetModifiedExternally and preserves user bytes + backup + quota.
    let trusted_drift_file = ws.path("trusted_drift.txt");
    fs::write(&trusted_drift_file, b"orig-drift").expect("seed drift");
    let t_drift = TaskId::new("task-trusted-drift").expect("t_drift");
    let w_drift = exec
        .record_prepared_mutation(&t_drift, &trusted_drift_file, None)
        .expect("prep drift");
    atomic_write_durable(&trusted_drift_file, b"writer-known")
        .expect("write drift");
    exec.record_prepared_written_digest(
        &t_drift,
        w_drift.wal_seq,
        ContentDigest::from_bytes(b"writer-known"),
    )
    .expect("record trusted drift digest");
    fs::write(&trusted_drift_file, b"later-human-edit")
        .expect("human edit after write");
    let p_drift = exec
        .plan_rollback(&t_drift, WalSeq::ZERO)
        .expect("plan drift");
    let err_drift = exec
        .execute_plan(&p_drift.plan_id)
        .expect_err("external edit after trusted digest must reject");
    assert!(
        matches!(err_drift, RollbackError::TargetModifiedExternally { .. }),
        "expected TargetModifiedExternally, got {err_drift:?}"
    );
    assert_eq!(
        fs::read(&trusted_drift_file).expect("human edit kept"),
        b"later-human-edit"
    );
    assert_eq!(
        store.list_mutation_wal(&t_drift).expect("wal")[0].intent_state,
        WalIntentState::Prepared
    );
    assert_eq!(
        cas.quota_snapshot().expect("q drift").used_rollback_bytes,
        10
    );

    // 3. Reopen + `resume_incomplete_plans_report` MUST ALSO fail closed on an
    //    unverified Prepared entry without mutating disk or losing the backup.
    let resume_file = ws.path("resume_unverified.txt");
    fs::write(&resume_file, b"resume-base").expect("seed resume");
    let t_res = TaskId::new("task-resume-unverified").expect("t_res");
    let _w_res = exec
        .record_prepared_mutation(&t_res, &resume_file, None)
        .expect("prep resume");
    fs::write(&resume_file, b"human-before-resume").expect("edit resume");
    let p_res = exec
        .plan_rollback(&t_res, WalSeq::ZERO)
        .expect("plan resume");
    drop((exec, cas, store));

    let (store2, cas2, exec2) = ws.open_stack("p0-store-2");
    let resume_report = exec2
        .resume_incomplete_plans_report()
        .expect("resume incomplete plans");
    assert_eq!(resume_report.completed.len(), 0);
    assert_eq!(resume_report.failed_task_ids, vec![t_res.clone()]);
    assert_eq!(
        exec2
            .get_plan(&p_res.plan_id)
            .expect("get plan")
            .expect("plan exists")
            .state,
        RollbackPlanState::Failed
    );
    assert_eq!(
        fs::read(&resume_file).expect("resume file preserved"),
        b"human-before-resume"
    );
    assert_eq!(
        store2.list_mutation_wal(&t_res).expect("wal")[0].intent_state,
        WalIntentState::Prepared
    );

    // 4. Idempotent unmutated new-file Prepared entry (file still absent) succeeds on ordinary undo.
    let absent_new = ws.path("never_created.txt");
    let t_abs = TaskId::new("task-absent-new").expect("t_abs");
    let _w_abs = exec2
        .record_prepared_mutation(&t_abs, &absent_new, None)
        .expect("prep absent new");
    let p_abs = exec2
        .plan_rollback(&t_abs, WalSeq::ZERO)
        .expect("plan absent");
    let r_abs = exec2
        .execute_plan(&p_abs.plan_id)
        .expect("idempotent absent");
    assert_eq!(r_abs.plan.state, RollbackPlanState::Completed);
    assert_eq!(r_abs.files_mutated, 0);
    assert_eq!(r_abs.preserved_copies.len(), 0);

    // Clean up both conflict-preserved tasks via explicit conflict-preserving recovery -> 0 B quota.
    for (tid, path, expected_copy, expected_restored) in [
        (
            &t_drift,
            &trusted_drift_file,
            b"later-human-edit".as_slice(),
            b"orig-drift".as_slice(),
        ),
        (
            &t_res,
            &resume_file,
            b"human-before-resume".as_slice(),
            b"resume-base".as_slice(),
        ),
    ] {
        let p = exec2
            .plan_rollback(tid, WalSeq::ZERO)
            .expect("plan preserve");
        let rep = exec2
            .execute_plan_preserving_conflicts(&p.plan_id)
            .expect("preserve and restore");
        assert_eq!(rep.preserved_copies.len(), 1);
        assert_eq!(
            fs::read(&rep.preserved_copies[0].copy_path).expect("copy bytes"),
            expected_copy
        );
        assert_eq!(fs::read(path).expect("restored bytes"), expected_restored);
    }
    assert_eq!(
        cas2.quota_snapshot().expect("q zero").used_rollback_bytes,
        0
    );

    // 5. L2 Attack A (aborted later retry W::Failed) & Attack B (unverified partial
    //    conflict-preserving undo): neither may grant trust to seq=1 Prepared on ordinary undo!
    let atk_a_file = ws.path("attack_a.txt");
    fs::write(&atk_a_file, b"orig-a").expect("seed a");
    let t_atk_a = TaskId::new("task-l2-attack-a").expect("t_atk_a");
    let _w1_a = exec2
        .record_prepared_mutation(&t_atk_a, &atk_a_file, None)
        .expect("prep a1");
    fs::write(&atk_a_file, b"partial-a1").expect("partial a1");
    fs::write(&atk_a_file, b"human-work-a").expect("human edit a");
    let w2_a = exec2
        .record_prepared_mutation(&t_atk_a, &atk_a_file, None)
        .expect("prep a2");
    exec2
        .abort_prepared_mutation(&t_atk_a, w2_a.wal_seq)
        .expect("abort a2 unmutated -> Failed");
    let p_atk_a = exec2
        .plan_rollback(&t_atk_a, WalSeq::ZERO)
        .expect("plan atk_a");
    let err_atk_a = exec2
        .execute_plan(&p_atk_a.plan_id)
        .expect_err("Attack A: rolled-back Failed seq=2 must NOT authorize overwriting human-work-a");
    assert!(
        matches!(err_atk_a, RollbackError::PreparedContentUnverified { .. }),
        "expected PreparedContentUnverified for Attack A, got {err_atk_a:?}"
    );
    assert_eq!(
        fs::read(&atk_a_file).expect("human a kept"),
        b"human-work-a"
    );

    // Attack B: unverified Prepared seq=2 rolled back via conflict-preserving partial undo (target=1)
    // must NOT authorize ordinary undo of seq=1 back to target=0!
    let atk_b_file = ws.path("attack_b.txt");
    fs::write(&atk_b_file, b"orig-b").expect("seed b");
    let t_atk_b = TaskId::new("task-l2-attack-b").expect("t_atk_b");
    let _w1_b = exec2
        .record_prepared_mutation(&t_atk_b, &atk_b_file, None)
        .expect("prep b1");
    fs::write(&atk_b_file, b"human-work-b").expect("human edit b");
    let _w2_b = exec2
        .record_prepared_mutation(&t_atk_b, &atk_b_file, None)
        .expect("prep b2");
    fs::write(&atk_b_file, b"partial-b2").expect("partial b2");
    let p_b_part = exec2
        .plan_rollback(&t_atk_b, WalSeq::new(1))
        .expect("plan b partial");
    let rep_b_part = exec2
        .execute_plan_preserving_conflicts(&p_b_part.plan_id)
        .expect("conflict-preserving partial undo restores human-work-b");
    assert_eq!(rep_b_part.preserved_copies.len(), 1);
    assert_eq!(fs::read(&atk_b_file).expect("human b"), b"human-work-b");
    let p_b_full = exec2
        .plan_rollback(&t_atk_b, WalSeq::ZERO)
        .expect("plan b full");
    let err_atk_b = exec2
        .execute_plan(&p_b_full.plan_id)
        .expect_err("Attack B: unverified RolledBack seq=2 (after_sha256=None) must NOT authorize overwriting human-work-b");
    assert!(
        matches!(err_atk_b, RollbackError::PreparedContentUnverified { .. }),
        "expected PreparedContentUnverified for Attack B, got {err_atk_b:?}"
    );
    assert_eq!(
        fs::read(&atk_b_file).expect("human b kept"),
        b"human-work-b"
    );

    // 6. W::Failed arm under PreserveCurrentCopy must NOT wedge recovery when user edited/deleted
    //    target after seq=1 Prepared -> seq=2 Failed.
    let wedge_file = ws.path("failed_wedge.txt");
    fs::write(&wedge_file, b"wedge-v0").expect("seed wedge");
    let t_wedge = TaskId::new("task-failed-wedge").expect("t_wedge");
    let _w1_w = exec2
        .record_prepared_mutation(&t_wedge, &wedge_file, None)
        .expect("prep w1");
    fs::write(&wedge_file, b"wedge-partial").expect("partial w1");
    let w2_w = exec2
        .record_prepared_mutation(&t_wedge, &wedge_file, None)
        .expect("prep w2");
    exec2
        .abort_prepared_mutation(&t_wedge, w2_w.wal_seq)
        .expect("abort w2 -> Failed");
    fs::write(&wedge_file, b"wedge-human-edit").expect("human edit wedge");
    let p_w_ord = exec2
        .plan_rollback(&t_wedge, WalSeq::ZERO)
        .expect("plan w ord");
    assert!(
        matches!(
            exec2.execute_plan(&p_w_ord.plan_id),
            Err(RollbackError::PreparedContentUnverified { .. })
        ),
        "W::Failed tail is a no-op, and ordinary undo must still fail closed at unverified seq=1 Prepared"
    );
    let p_w_pres = exec2
        .plan_rollback(&t_wedge, WalSeq::ZERO)
        .expect("plan w pres");
    let rep_w = exec2
        .execute_plan_preserving_conflicts(&p_w_pres.plan_id)
        .expect("conflict-preserving undo must bypass W::Failed gate and preserve copy at seq=1");
    assert_eq!(rep_w.preserved_copies.len(), 1);
    assert_eq!(
        fs::read(&rep_w.preserved_copies[0].copy_path).expect("wedge copy"),
        b"wedge-human-edit"
    );
    assert_eq!(fs::read(&wedge_file).expect("wedge v0"), b"wedge-v0");

    // 7. Long CJK filename (75 chars = 225 UTF-8 bytes) conflict copy must stay <= 255 UTF-8 bytes.
    let cjk_name = format!("{}.txt", "中文测试档".repeat(15));
    let cjk_file = ws.path(&cjk_name);
    fs::write(&cjk_file, b"cjk-base").expect("seed cjk");
    let t_cjk = TaskId::new("task-cjk-conflict-copy").expect("t_cjk");
    let _w_cjk = exec2
        .record_prepared_mutation(&t_cjk, &cjk_file, None)
        .expect("prep cjk");
    fs::write(&cjk_file, b"cjk-human-edit").expect("edit cjk");
    let p_cjk = exec2.plan_rollback(&t_cjk, WalSeq::ZERO).expect("plan cjk");
    let rep_cjk = exec2
        .execute_plan_preserving_conflicts(&p_cjk.plan_id)
        .expect("conflict copy on 75-char CJK name must succeed");
    assert_eq!(rep_cjk.preserved_copies.len(), 1);
    let copy_name_bytes = rep_cjk.preserved_copies[0]
        .copy_path
        .file_name()
        .expect("copy name")
        .to_string_lossy()
        .len();
    assert!(
        copy_name_bytes <= 255,
        "conflict copy file name must fit <= 255 UTF-8 bytes, got {copy_name_bytes}"
    );
    assert_eq!(
        fs::read(&rep_cjk.preserved_copies[0].copy_path).expect("cjk copy"),
        b"cjk-human-edit"
    );
    assert_eq!(fs::read(&cjk_file).expect("cjk restored"), b"cjk-base");

    // Clean up Attack A & B via conflict-preserving recovery -> 0 B rollback quota overall.
    for (tid, path, expected_restored) in [
        (&t_atk_a, &atk_a_file, b"orig-a".as_slice()),
        (&t_atk_b, &atk_b_file, b"orig-b".as_slice()),
    ] {
        let p = exec2.plan_rollback(tid, WalSeq::ZERO).expect("plan clean");
        exec2
            .execute_plan_preserving_conflicts(&p.plan_id)
            .expect("clean recovery");
        assert_eq!(fs::read(path).expect("restored"), expected_restored);
    }
    assert_eq!(
        cas2.quota_snapshot()
            .expect("q zero final")
            .used_rollback_bytes,
        0
    );
}

#[test]
fn concurrent_external_save_during_restore_never_loses_user_bytes() {
    // Codex Required 2 regression: real concurrent external save during 8 MiB restore
    // (proven by write-then-read-back while `.flw.rb.*` is still alive) MUST NEVER
    // lose user bytes in either ordinary or conflict-preserving mode!
    for explicit in [false, true] {
        let mut strict_overlap_verified = false;
        for attempt in 0..5 {
            let ws = ScratchWorkspace::new(&format!(
                "p0-concurrent-save-{}-{attempt}",
                if explicit { "explicit" } else { "ordinary" }
            ));
            let (store, cas, exec) = ws.open_stack("concurrent-save");
            let tid = TaskId::new("task-concurrent-save").expect("tid");
            let path = ws.path("note.txt");
            fs::write(&path, vec![b'a'; 8 * 1024 * 1024]).expect("seed 8MiB");
            let entry = exec
                .record_prepared_mutation(&tid, &path, None)
                .expect("prep");
            fs::write(&path, b"tool bytes").expect("tool write");
            if !explicit {
                exec.record_prepared_written_digest(
                    &tid,
                    entry.wal_seq,
                    ContentDigest::from_bytes(b"tool bytes"),
                )
                .expect("record trusted digest");
            }
            let plan = exec
                .plan_rollback(&tid, WalSeq::ZERO)
                .expect("plan rollback");
            let human = b"human saved during restore";
            let editor_path = path.clone();
            let ready = Arc::new(Barrier::new(2));
            let ready_bg = Arc::clone(&ready);
            let editor = std::thread::spawn(move || {
                let start = std::time::Instant::now();
                ready_bg.wait();
                while start.elapsed().as_secs() < 15 {
                    if let Ok(entries) = flowy_core::fs::read_dir(
                        editor_path.parent().expect("dir"),
                    ) && let Some(tmp_path) =
                        entries.flatten().find_map(|e| {
                            e.file_name()
                                .to_string_lossy()
                                .starts_with(".flw.rb.")
                                .then(|| e.path())
                        })
                    {
                        if fs::write(&editor_path, human).is_err() {
                            return (false, false);
                        }
                        let read_back = fs::read(&editor_path).ok().as_deref()
                            == Some(human.as_slice());
                        let tmp_still_present =
                            flowy_core::fs::exists(&tmp_path).unwrap_or(false);
                        return (read_back, read_back && tmp_still_present);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                (false, false)
            });
            ready.wait();
            let undo = if explicit {
                exec.execute_plan_preserving_conflicts(&plan.plan_id)
            } else {
                exec.execute_plan(&plan.plan_id)
            };
            let (wrote, strict_overlap) = editor.join().expect("join editor");

            let disk_kept =
                fs::read(&path).ok().as_deref() == Some(human.as_slice());
            let copy_saved = undo.as_ref().is_ok_and(|report| {
                report.preserved_copies.iter().any(|c| {
                    fs::read(&c.copy_path).ok().as_deref()
                        == Some(human.as_slice())
                })
            });
            if wrote {
                assert!(
                    disk_kept || copy_saved,
                    "[explicit={explicit} attempt={attempt}] concurrent external save lost! undo={undo:?}, disk_kept={disk_kept}, copy_saved={copy_saved}, wal={:?}, quota={:?}",
                    store.list_mutation_wal(&tid),
                    cas.quota_snapshot()
                );
            }
            let leftover_tmps: Vec<_> =
                flowy_core::fs::read_dir(path.parent().expect("dir"))
                    .expect("read dir")
                    .flatten()
                    .filter(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        name.starts_with(".flw.rb.")
                            || name.starts_with(".flw.q.")
                    })
                    .collect();
            assert_eq!(
                leftover_tmps.len(),
                0,
                "[explicit={explicit}] leftover temp/quarantine files: {leftover_tmps:?}"
            );
            if !strict_overlap {
                continue;
            }
            if !explicit {
                assert!(
                    undo.is_err(),
                    "ordinary fail-closed undo must reject strict-overlap external save"
                );
                assert!(
                    disk_kept,
                    "ordinary fail-closed rejection must keep human bytes on disk"
                );
                assert_eq!(
                    store.list_mutation_wal(&tid).expect("wal")[0].intent_state,
                    WalIntentState::Prepared
                );
                assert_eq!(
                    cas.quota_snapshot().expect("q").used_rollback_bytes,
                    8 * 1024 * 1024
                );
            } else if undo.is_ok() && !disk_kept {
                assert!(
                    copy_saved,
                    "explicit conflict-preserving completion must capture the final human save in preserved_copies"
                );
                assert_eq!(
                    fs::read(&path).expect("restored 8MiB").len(),
                    8 * 1024 * 1024
                );
                assert_eq!(
                    cas.quota_snapshot().expect("q0").used_rollback_bytes,
                    0
                );
            }
            strict_overlap_verified = true;
            break;
        }
        assert!(
            strict_overlap_verified,
            "[explicit={explicit}] failed to observe strict Phase-2 write-then-read-back overlap across 5 attempts"
        );
    }
}

#[test]
fn concurrent_external_delete_and_new_file_quarantine_preserve_user_state() {
    // 1. Concurrent external deletion during 8 MiB restore (strict Phase-2 overlap):
    //    - ordinary FailClosed MUST reject with <absent> and NOT resurrect the file;
    //    - explicit PreserveCurrentCopy MUST restore cleanly with 0 conflict copies.
    for explicit in [false, true] {
        let mut strict_overlap_verified = false;
        for attempt in 0..5 {
            let ws = ScratchWorkspace::new(&format!(
                "p0-concurrent-delete-{}-{attempt}",
                if explicit { "explicit" } else { "ordinary" }
            ));
            let (store, cas, exec) = ws.open_stack("concurrent-delete");
            let tid = TaskId::new("task-concurrent-delete").expect("tid");
            let path = ws.path("note.txt");
            fs::write(&path, vec![b'b'; 8 * 1024 * 1024]).expect("seed 8MiB");
            let entry = exec
                .record_prepared_mutation(&tid, &path, None)
                .expect("prep");
            fs::write(&path, b"tool bytes").expect("tool write");
            if !explicit {
                exec.record_prepared_written_digest(
                    &tid,
                    entry.wal_seq,
                    ContentDigest::from_bytes(b"tool bytes"),
                )
                .expect("record trusted digest");
            }
            let plan = exec
                .plan_rollback(&tid, WalSeq::ZERO)
                .expect("plan rollback");
            let editor_path = path.clone();
            let ready = Arc::new(Barrier::new(2));
            let ready_bg = Arc::clone(&ready);
            let editor = std::thread::spawn(move || {
                let start = std::time::Instant::now();
                ready_bg.wait();
                while start.elapsed().as_secs() < 15 {
                    if let Ok(entries) = flowy_core::fs::read_dir(
                        editor_path.parent().expect("dir"),
                    ) && let Some(tmp_path) =
                        entries.flatten().find_map(|e| {
                            e.file_name()
                                .to_string_lossy()
                                .starts_with(".flw.rb.")
                                .then(|| e.path())
                        })
                    {
                        if flowy_core::fs::remove_file(&editor_path).is_err() {
                            return false;
                        }
                        let absent = matches!(
                            flowy_core::fs::exists(&editor_path),
                            Ok(false)
                        );
                        let tmp_still_present =
                            flowy_core::fs::exists(&tmp_path).unwrap_or(false);
                        return absent && tmp_still_present;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                false
            });
            ready.wait();
            let undo = if explicit {
                exec.execute_plan_preserving_conflicts(&plan.plan_id)
            } else {
                exec.execute_plan(&plan.plan_id)
            };
            let strict_overlap = editor.join().expect("join editor");
            let leftover_tmps: Vec<_> =
                flowy_core::fs::read_dir(path.parent().expect("dir"))
                    .expect("read dir")
                    .flatten()
                    .filter(|e| {
                        let name = e.file_name().to_string_lossy().into_owned();
                        name.starts_with(".flw.rb.")
                            || name.starts_with(".flw.q.")
                    })
                    .collect();
            assert_eq!(
                leftover_tmps.len(),
                0,
                "[explicit={explicit}] leftover temp/quarantine files: {leftover_tmps:?}"
            );
            if !strict_overlap {
                continue;
            }
            if explicit {
                let rep =
                    undo.expect("explicit restore after concurrent delete");
                assert_eq!(rep.preserved_copies.len(), 0);
                assert_eq!(
                    fs::read(&path).expect("restored 8MiB").len(),
                    8 * 1024 * 1024
                );
                assert_eq!(
                    cas.quota_snapshot().expect("q0").used_rollback_bytes,
                    0
                );
            } else {
                let err = undo.expect_err(
                    "ordinary fail-closed undo must reject concurrent delete",
                );
                assert!(
                    matches!(
                        err,
                        RollbackError::TargetModifiedExternally {
                            ref observed,
                            ..
                        } if observed == "<absent>"
                    ),
                    "expected TargetModifiedExternally(<absent>), got {err:?}"
                );
                assert!(
                    !flowy_core::fs::exists(&path).expect("exists"),
                    "ordinary fail-closed undo must not resurrect deleted file"
                );
                assert_eq!(
                    store.list_mutation_wal(&tid).expect("wal")[0].intent_state,
                    WalIntentState::Prepared
                );
                assert_eq!(
                    cas.quota_snapshot().expect("q kept").used_rollback_bytes,
                    8 * 1024 * 1024
                );
            }
            strict_overlap_verified = true;
            break;
        }
        assert!(
            strict_overlap_verified,
            "[explicit={explicit}] failed to observe strict Phase-2 delete overlap across 5 attempts"
        );
    }

    // 2. Brand-new file deletion (`before_sha256 == None`) quarantine path:
    //    covers read-only attribute preservation on fail-closed reject, DB reopen
    //    resume, explicit conflict-preserving backup, and clean trusted deletion.
    let ws = ScratchWorkspace::new("p0-delete-quarantine-ro");
    let (store, cas, exec) = ws.open_stack("delete-quarantine");
    let new_file = ws.path("brand_new_ro.txt");
    let tid = TaskId::new("task-new-file-quarantine").expect("tid");
    let entry = exec
        .record_prepared_mutation(&tid, &new_file, None)
        .expect("prep new");
    fs::write(&new_file, b"tool-new").expect("tool write");
    exec.record_prepared_written_digest(
        &tid,
        entry.wal_seq,
        ContentDigest::from_bytes(b"tool-new"),
    )
    .expect("record trusted new digest");
    fs::write(&new_file, b"human-new-ro").expect("human overwrite");
    let mut perms = flowy_core::fs::symlink_metadata(&new_file)
        .expect("meta")
        .permissions();
    perms.set_readonly(true);
    flowy_core::fs::set_permissions(&new_file, perms).expect("set readonly");

    let p1 = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan 1");
    let err = exec
        .execute_plan(&p1.plan_id)
        .expect_err("ordinary delete must reject edited new file");
    assert!(
        matches!(err, RollbackError::TargetModifiedExternally { .. }),
        "expected TargetModifiedExternally, got {err:?}"
    );
    assert_eq!(fs::read(&new_file).expect("kept"), b"human-new-ro");
    assert!(
        flowy_core::fs::symlink_metadata(&new_file)
            .expect("meta after reject")
            .permissions()
            .readonly(),
        "read-only attribute must survive quarantine restore on fail-closed reject"
    );

    // Reopen across restart: resume_incomplete_plans_report must stay fail-closed.
    let p_reopen = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan reopen");
    drop((exec, cas, store));
    let (store2, cas2, exec2) = ws.open_stack("delete-quarantine-2");
    let resume = exec2
        .resume_incomplete_plans_report()
        .expect("resume report");
    assert_eq!(resume.completed.len(), 0);
    assert_eq!(resume.failed_task_ids, vec![tid.clone()]);
    assert_eq!(
        exec2
            .get_plan(&p_reopen.plan_id)
            .expect("get plan")
            .expect("plan")
            .state,
        RollbackPlanState::Failed
    );
    assert_eq!(
        fs::read(&new_file).expect("kept after reopen"),
        b"human-new-ro"
    );

    // Explicit conflict-preserving undo promotes human-new-ro to conflict copy & deletes target.
    let p_pres = exec2.plan_rollback(&tid, WalSeq::ZERO).expect("plan pres");
    let rep = exec2
        .execute_plan_preserving_conflicts(&p_pres.plan_id)
        .expect("explicit conflict-preserving delete");
    assert_eq!(rep.preserved_copies.len(), 1);
    assert_eq!(
        fs::read(&rep.preserved_copies[0].copy_path).expect("copy bytes"),
        b"human-new-ro"
    );
    assert!(
        flowy_core::fs::symlink_metadata(&rep.preserved_copies[0].copy_path)
            .expect("copy meta")
            .permissions()
            .readonly(),
        "promoted conflict copy must preserve read-only attribute"
    );
    assert!(!flowy_core::fs::exists(&new_file).expect("target removed"));
    assert_eq!(
        store2.list_mutation_wal(&tid).expect("wal")[0].intent_state,
        WalIntentState::RolledBack
    );
    assert_eq!(cas2.quota_snapshot().expect("q0").used_rollback_bytes, 0);

    // Clean trusted new-file deletion removes target with 0 copies and 0 leftover temps.
    let clean_file = ws.path("brand_new_clean.txt");
    let tid_clean = TaskId::new("task-new-file-clean").expect("tid clean");
    let e_clean = exec2
        .record_prepared_mutation(&tid_clean, &clean_file, None)
        .expect("prep clean");
    fs::write(&clean_file, b"tool-clean").expect("write clean");
    exec2
        .record_prepared_written_digest(
            &tid_clean,
            e_clean.wal_seq,
            ContentDigest::from_bytes(b"tool-clean"),
        )
        .expect("record clean");
    let p_clean = exec2
        .plan_rollback(&tid_clean, WalSeq::ZERO)
        .expect("plan clean");
    let rep_clean = exec2
        .execute_plan(&p_clean.plan_id)
        .expect("clean trusted delete");
    assert_eq!(rep_clean.preserved_copies.len(), 0);
    assert!(!flowy_core::fs::exists(&clean_file).expect("clean removed"));
    let leftover_tmps: Vec<_> =
        flowy_core::fs::read_dir(clean_file.parent().expect("dir"))
            .expect("read dir")
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with(".flw.rb.") || name.starts_with(".flw.q.")
            })
            .collect();
    assert_eq!(
        leftover_tmps.len(),
        0,
        "leftover temp/quarantine files: {leftover_tmps:?}"
    );
}

#[expect(clippy::expect_used, reason = "integration test helper")]
fn find_ws_paths_containing(
    ws: &ScratchWorkspace,
    needle: &str,
) -> Vec<PathBuf> {
    flowy_core::fs::read_dir(&ws.0)
        .expect("read ws dir")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(needle))
        .map(|entry| entry.path())
        .collect()
}

fn wait_for_quarantine_file(ws: &ScratchWorkspace) -> Option<PathBuf> {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < 12 {
        if let Some(q) =
            find_ws_paths_containing(ws, ".flw.q.").into_iter().next()
        {
            return Some(q);
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    None
}

#[test]
#[ignore = "spawned explicitly by real_subprocess_crash_after_quarantine_detach_recovers_all_modes_and_concurrent_recreate"]
fn crash_after_detach_subprocess_entry() {
    let ws_dir: PathBuf = std::env::var_os("FLOWY_CRASH_R2_WS")
        .expect("FLOWY_CRASH_R2_WS")
        .into();
    let plan_id =
        std::env::var("FLOWY_CRASH_R2_PLAN").expect("FLOWY_CRASH_R2_PLAN");
    let mode =
        std::env::var("FLOWY_CRASH_R2_MODE").expect("FLOWY_CRASH_R2_MODE");
    let ws = std::mem::ManuallyDrop::new(ScratchWorkspace(ws_dir));
    let (_, _, exec) = ws.open_stack("crash-child");
    let _res = if mode == "ordinary" {
        exec.execute_plan(&plan_id)
    } else {
        exec.execute_plan_preserving_conflicts(&plan_id)
    };
}

#[test]
fn real_subprocess_crash_after_quarantine_detach_recovers_all_modes_and_concurrent_recreate()
 {
    // Codex Required A + Exploit #1 regression: real subprocess killed
    // immediately after `.flw.q.*` quarantine detach across all 8
    // `(existing, explicit, recreate_while_dead)` combinations.
    let cases = [
        (true, true, false),
        (false, true, false),
        (true, false, false),
        (false, false, false),
        (true, true, true),
        (false, true, true),
        (true, false, true),
        (false, false, true),
    ];
    for (existing, explicit, recreate_while_dead) in cases {
        let mut verified = false;
        for attempt in 0..3 {
            let ws = ScratchWorkspace::new(&format!(
                "r2-crash-{existing}-{explicit}-{recreate_while_dead}-{attempt}"
            ));
            let path = ws.path("mydoc");
            if existing {
                fs::write(&path, b"original bytes").expect("seed base");
            }
            let tid = TaskId::new("tid-r2-crash").expect("tid");
            let payload_byte = if explicit { b'U' } else { b'T' };
            let payload = vec![payload_byte; 16 * 1024 * 1024];
            let plan_id = {
                let (_, _, exec) = ws.open_stack("r2-seed");
                let entry = exec
                    .record_prepared_mutation(&tid, &path, None)
                    .expect("prep");
                if explicit {
                    fs::write(&path, b"partial write").expect("partial");
                    assert!(
                        exec.abort_prepared_mutation(&tid, entry.wal_seq)
                            .is_err()
                    );
                }
                fs::write(&path, &payload).expect("write 16MiB");
                if !explicit {
                    exec.commit_mutation(
                        &tid,
                        entry.wal_seq,
                        ContentDigest::from_bytes(&payload),
                    )
                    .expect("commit");
                }
                exec.plan_rollback(&tid, WalSeq::ZERO)
                    .expect("plan")
                    .plan_id
            };

            let mut child = std::process::Command::new(
                std::env::current_exe().expect("current_exe"),
            )
            .args([
                "--ignored",
                "--exact",
                "crash_after_detach_subprocess_entry",
                "--nocapture",
            ])
            .env("FLOWY_CRASH_R2_WS", &ws.0)
            .env("FLOWY_CRASH_R2_PLAN", &plan_id)
            .env(
                "FLOWY_CRASH_R2_MODE",
                if explicit { "copy" } else { "ordinary" },
            )
            .spawn()
            .expect("spawn child");

            let Some(q) = wait_for_quarantine_file(&ws) else {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            };
            let _ = child.kill();
            let exit = child.wait().expect("wait child");
            if exit.success()
                || !flowy_core::fs::is_file(&q)
                || flowy_core::fs::exists(&path).expect("exists")
            {
                continue;
            }

            if recreate_while_dead {
                fs::write(&path, b"external new file").expect("recreate");
            }

            let (store, cas, exec) = ws.open_stack("r2-reopen");
            let pre =
                exec.get_plan(&plan_id).expect("get pre").expect("pre plan");
            assert_eq!(pre.state, RollbackPlanState::InProgress);

            let first =
                exec.resume_incomplete_plans_report().expect("first resume");
            let post = exec
                .get_plan(&plan_id)
                .expect("get post")
                .expect("post plan");
            let wal = store.list_mutation_wal(&tid).expect("wal");
            let copies = find_ws_paths_containing(&ws, ".flowy-conflict.");
            let q_left = find_ws_paths_containing(&ws, ".flw.q.").len();
            let rb_left = find_ws_paths_containing(&ws, ".flw.rb.").len();
            let cs_left = find_ws_paths_containing(&ws, ".flw.cs.").len();

            assert_eq!(q_left, 0, "quarantine file must be cleaned up");
            assert_eq!(rb_left, 0, "restore tmp must be cleaned up");
            assert_eq!(cs_left, 0, "conflict staging tmp must be cleaned up");

            if recreate_while_dead {
                assert_eq!(first.completed.len(), 0);
                assert_eq!(first.failed_task_ids, vec![tid]);
                assert_eq!(post.state, RollbackPlanState::Failed);
                assert_ne!(wal[0].intent_state, WalIntentState::RolledBack);
                assert_eq!(
                    fs::read(&path).expect("recreated file kept"),
                    b"external new file"
                );
                if explicit {
                    assert_eq!(
                        copies.len(),
                        1,
                        "conflict copy must be preserved"
                    );
                    assert_eq!(
                        fs::read(&copies[0]).expect("copy bytes"),
                        payload
                    );
                } else {
                    assert_eq!(
                        copies.len(),
                        0,
                        "clean-match recreate must not leave spurious conflict copy"
                    );
                }
            } else {
                assert_eq!(first.completed.len(), 1);
                assert_eq!(first.failed_task_ids.len(), 0);
                assert_eq!(post.state, RollbackPlanState::Completed);
                assert_eq!(wal[0].intent_state, WalIntentState::RolledBack);
                assert_eq!(
                    cas.quota_snapshot().expect("q0").used_rollback_bytes,
                    0
                );
                if existing {
                    assert_eq!(
                        fs::read(&path).expect("target restored"),
                        b"original bytes"
                    );
                } else {
                    assert!(!flowy_core::fs::exists(&path).expect("absent"));
                }
                if explicit {
                    assert_eq!(copies.len(), 1);
                    assert_eq!(
                        first.completed[0].preserved_copies.len(),
                        1,
                        "resume report must expose preserved conflict copy"
                    );
                    assert_eq!(
                        fs::read(&copies[0]).expect("copy 16MiB"),
                        payload
                    );
                } else {
                    assert_eq!(copies.len(), 0);
                }
            }

            let second = exec
                .resume_incomplete_plans_report()
                .expect("second resume");
            assert_eq!(second.completed.len(), 0);
            assert_eq!(second.failed_task_ids.len(), 0);
            verified = true;
            break;
        }
        assert!(
            verified,
            "failed to capture real post-detach crash for existing={existing} explicit={explicit} recreate={recreate_while_dead}"
        );
    }
}

#[test]
fn conflict_copy_is_independent_snapshot_across_hard_link_peer_edits_and_reopen()
 {
    // Codex Required C regression: mutating another hard link to the original
    // file (and reopening DB) MUST NEVER mutate or invalidate the conflict copy!
    for existing in [true, false] {
        let ws = ScratchWorkspace::new(&format!(
            "r2-backup-indep-{}",
            if existing { "existing" } else { "new" }
        ));
        let (store, cas, exec) = ws.open_stack("indep-1");
        let path = ws.path("mydoc");
        let peer = ws.path("other-name");
        let tid = TaskId::new("tid-r2-link").expect("tid");
        if existing {
            fs::write(&path, b"original").expect("seed");
        }
        exec.record_prepared_mutation(&tid, &path, None)
            .expect("prep");
        fs::write(&path, b"my edits").expect("edit");
        flowy_core::fs::hard_link(&path, &peer).expect("create peer hard link");
        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        let result = exec
            .execute_plan_preserving_conflicts(&plan.plan_id)
            .expect("explicit undo");
        assert_eq!(result.preserved_copies.len(), 1);
        let copy = result.preserved_copies[0].clone();
        assert_eq!(fs::read(&copy.copy_path).expect("copy"), b"my edits");
        assert_eq!(
            ContentDigest::from_bytes(b"my edits"),
            copy.observed_sha256
        );

        // Mutate the peer hard link and reopen RuntimeStore.
        fs::write(&peer, b"changed peer").expect("mutate peer");
        drop((exec, cas, store));
        let (_store2, cas2, _exec2) = ws.open_stack("indep-2");
        let copy_after =
            fs::read(&copy.copy_path).expect("copy after peer edit");
        assert_eq!(
            copy_after, b"my edits",
            "conflict copy must remain an independent snapshot when peer hard link is modified"
        );
        assert_eq!(
            ContentDigest::from_bytes(&copy_after),
            copy.observed_sha256
        );
        assert_eq!(cas2.quota_snapshot().expect("q0").used_rollback_bytes, 0);
        assert_eq!(find_ws_paths_containing(&ws, ".flw.").len(), 0);
    }

    // Active write handle protection on Windows (`SHARE_READ | SHARE_DELETE`).
    #[cfg(windows)]
    for existing in [true, false] {
        let ws = ScratchWorkspace::new(&format!(
            "r2-active-writer-{}",
            if existing { "existing" } else { "new" }
        ));
        let (store, _, exec) = ws.open_stack("writer");
        let path = ws.path("mydoc");
        if existing {
            fs::write(&path, b"pre").expect("seed");
        }
        let tid = TaskId::new("tid-r2-writer").expect("tid");
        let w = exec
            .record_prepared_mutation(&tid, &path, None)
            .expect("prep");
        fs::write(&path, b"tool").expect("tool");
        exec.commit_mutation(
            &tid,
            w.wal_seq,
            ContentDigest::from_bytes(b"tool"),
        )
        .expect("commit");
        let plan = exec.plan_rollback(&tid, WalSeq::ZERO).expect("plan");
        let mut writer = OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open active writer");
        assert!(
            exec.execute_plan(&plan.plan_id).is_err(),
            "active write handle must fail closed"
        );
        writer.write_all(b" new save").expect("writer continues");
        writer.sync_all().expect("sync writer");
        drop(writer);
        assert_eq!(fs::read(&path).expect("kept"), b"tool new save");
        assert_eq!(
            store.list_mutation_wal(&tid).expect("wal")[0].intent_state,
            WalIntentState::Committed
        );
        assert_eq!(find_ws_paths_containing(&ws, ".flw.q.").len(), 0);
    }
}
