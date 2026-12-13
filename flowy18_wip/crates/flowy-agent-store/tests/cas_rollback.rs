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
