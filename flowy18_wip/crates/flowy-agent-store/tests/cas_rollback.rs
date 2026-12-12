//! Black-box integration tests for immutable CAS storage, quota isolation, GC,
//! and 5-step crash-resumable rollback execution.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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
        // Clear read-only flags inside .flowy/cas so Windows temp cleanup succeeds.
        #[cfg(windows)]
        {
            let cas_dir = self.0.join(".flowy").join("cas");
            if let Ok(entries) = fs::read_dir(&cas_dir) {
                for entry in entries.flatten() {
                    if let Ok(meta) = entry.metadata() {
                        let mut perms = meta.permissions();
                        if perms.readonly() {
                            #[expect(
                                clippy::permissions_set_readonly_false,
                                reason = "Windows test teardown clears read-only CAS files before remove_dir_all"
                            )]
                            perms.set_readonly(false);
                            let _ = fs::set_permissions(entry.path(), perms);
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
        let (_, _, exec) = ws.open_stack("boot-c2");
        let plan = exec
            .plan_rollback(&post_rename_task, WalSeq::ZERO)
            .expect("plan");
        let report = exec.execute_plan(&plan.plan_id).expect("rollback");
        assert_eq!(report.plan.state, RollbackPlanState::Completed);
        assert_eq!(fs::read(&post_file).expect("restored"), b"orig");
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
