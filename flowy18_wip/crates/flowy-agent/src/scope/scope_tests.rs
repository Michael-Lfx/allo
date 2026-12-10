//! White-box and hostile unit tests for the `scope` security shell:
//! volume probing, parent handle pinning, `.flowy/reports/` isolation,
//! zero-lock approval + lock-held `prepare()`, and action policy red lines.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use flowy_agent_store::{
    ActionReversibility, ApprovalTicketStatus, BootId, HostImmutableConfig,
    RuntimeStore, TaskId, TaskScopeId, WalIntentState,
};
use flowy_core::monotonic_clock::FakeMonotonicClock;

use super::ScopeError;
use super::action_policy::{
    ActionDecision, ActionRequest, HostConfigGuard, HostImmutableField,
    TargetPlatform, evaluate_action_policy,
};
use super::handle_guard::{PinMode, TaskScopeGuard, WriteActor};
use super::ticket_gate::{
    ApprovalTicketSpec, MemberFingerprint, MemberLockTable,
    confirm_and_prepare, issue_approval_wait_ticket,
};
use super::volume_probe::{
    COPY_TO_LOCAL_DISK_HINT, VolumeFilesystemInspector, VolumeKind,
    classify_fs_name, parse_linux_mountinfo, parse_macos_mount_table,
    parse_windows_drive_info, probe_volume, probe_volume_with,
};

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-scope-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct FixedInspector(VolumeKind, &'static str);

impl VolumeFilesystemInspector for FixedInspector {
    fn inspect_filesystem(
        &self,
        _canonical_path: &Path,
    ) -> Result<(VolumeKind, String), ScopeError> {
        Ok((self.0, self.1.to_owned()))
    }
}

fn open_test_store() -> RuntimeStore {
    RuntimeStore::open_in_memory(
        BootId::new("boot-scope-test").expect("boot"),
        HostImmutableConfig::default(),
    )
    .expect("open in-memory store")
}

#[test]
fn volume_probe_rejects_exfat_fat32_smb_unc_and_accepts_local_fs() {
    let dir = ScratchDir::new("vol-probe");

    // 1. UNC / SMB paths fail closed BEFORE any OS syscall.
    for raw in [
        r"\\fileserver\share\docs",
        r"\\?\UNC\fileserver\share\docs",
        "//fileserver/share/docs",
        "smb://fileserver/share/docs",
    ] {
        let err = probe_volume_with(
            Path::new(raw),
            &FixedInspector(VolumeKind::Ntfs, "NTFS"),
        )
        .expect_err("UNC/SMB path must fail closed");
        match err {
            ScopeError::UnsupportedVolume {
                kind, remediation, ..
            } => {
                assert_eq!(kind, VolumeKind::Smb);
                assert_eq!(remediation, COPY_TO_LOCAL_DISK_HINT);
            }
            other => {
                panic!("expected UnsupportedVolume for {raw}, got {other:?}")
            }
        }
    }

    // 2. Unsupported filesystems (exFAT, FAT32, FAT, SMB, NetworkShare, Unknown) fail closed.
    for (kind, fs_name) in [
        (VolumeKind::ExFat, "exFAT"),
        (VolumeKind::Fat32, "FAT32"),
        (VolumeKind::Fat, "FAT"),
        (VolumeKind::Smb, "cifs"),
        (VolumeKind::NetworkShare, "network:NTFS"),
        (VolumeKind::Unknown, "mystery"),
    ] {
        let err = probe_volume_with(&dir.0, &FixedInspector(kind, fs_name))
            .expect_err("unsupported filesystem must fail closed");
        assert!(
            matches!(
                err,
                ScopeError::UnsupportedVolume { kind: k, remediation, .. }
                if k == kind && remediation == COPY_TO_LOCAL_DISK_HINT
            ),
            "unexpected error for {fs_name}: {err:?}"
        );
    }

    // 3. Supported local filesystems pass cleanly.
    for (kind, fs_name) in [
        (VolumeKind::Ntfs, "NTFS"),
        (VolumeKind::Apfs, "apfs"),
        (VolumeKind::Ext4, "ext4"),
        (VolumeKind::Btrfs, "btrfs"),
    ] {
        let rep = probe_volume_with(&dir.0, &FixedInspector(kind, fs_name))
            .expect("supported local fs must pass");
        assert_eq!(rep.kind, kind);
    }

    // 4. Cross-OS mount/drive parser checks.
    assert_eq!(parse_windows_drive_info("Fixed|NTFS").0, VolumeKind::Ntfs);
    assert_eq!(
        parse_windows_drive_info("Removable|exFAT").0,
        VolumeKind::ExFat
    );
    assert_eq!(
        parse_windows_drive_info("Removable|FAT32").0,
        VolumeKind::Fat32
    );
    assert_eq!(
        parse_windows_drive_info("Network|NTFS").0,
        VolumeKind::NetworkShare
    );
    assert_eq!(
        parse_windows_drive_info("Network|").0,
        VolumeKind::NetworkShare
    );

    let linux_mounts = "28 1 8:1 / / rw - ext4 /dev/sda1 rw\n\
                        55 28 8:17 / /mnt/usb rw - exfat /dev/sdb1 rw\n\
                        60 28 0:42 / /mnt/nas rw - cifs //nas/share rw\n";
    assert_eq!(
        parse_linux_mountinfo(linux_mounts, Path::new("/home/u/doc.xlsx")).0,
        VolumeKind::Ext4
    );
    assert_eq!(
        parse_linux_mountinfo(linux_mounts, Path::new("/mnt/usb/a.xlsx")).0,
        VolumeKind::ExFat
    );
    assert_eq!(
        parse_linux_mountinfo(linux_mounts, Path::new("/mnt/nas/a.xlsx")).0,
        VolumeKind::Smb
    );

    let mac_mounts = "/dev/disk3s1 on / (apfs, local, journaled)\n\
                      /dev/disk4s1 on /Volumes/USB (exfat, local, nodev)\n\
                      //user@nas/share on /Volumes/NAS (smbfs, nodev)\n";
    assert_eq!(
        parse_macos_mount_table(mac_mounts, Path::new("/Users/a/work")).0,
        VolumeKind::Apfs
    );
    assert_eq!(
        parse_macos_mount_table(mac_mounts, Path::new("/Volumes/USB/a.xlsx")).0,
        VolumeKind::ExFat
    );
    assert_eq!(
        parse_macos_mount_table(mac_mounts, Path::new("/Volumes/NAS/a.xlsx")).0,
        VolumeKind::Smb
    );
    assert!(!classify_fs_name("exfat", false).is_supported_local());

    // 5. Real OS probe against host temp directory succeeds on local NTFS/APFS/ext4/tmpfs.
    let live = probe_volume(&dir.0)
        .expect("host temp dir must reside on supported local volume");
    assert!(live.kind.is_supported_local());
    assert_ne!(live.fs_name, "");
}

#[test]
fn handle_guard_pins_parent_enforces_frozen_mode_and_isolates_report_slot() {
    let dir = ScratchDir::new("handle-guard");
    fs::create_dir_all(dir.0.join("existing")).expect("mkdir");
    fs::write(dir.0.join("existing/note.txt"), b"hello").expect("seed");

    let task = TaskId::new("task-guard-1").expect("task");
    let scope = TaskScopeId::new("scope-guard-1").expect("scope");
    let ntfs = FixedInspector(VolumeKind::Ntfs, "NTFS");

    // ParentDirHandle mode: holds open parent handle, releases file write handle immediately.
    let guard = TaskScopeGuard::open(
        task.clone(),
        scope.clone(),
        &dir.0,
        PinMode::ParentDirHandle,
        &ntfs,
    )
    .expect("open handle guard");
    assert!(guard.has_open_parent_handle());
    assert_eq!(
        guard
            .read_member_bytes(Path::new("existing/note.txt"))
            .expect("read member"),
        b"hello"
    );

    guard
        .write_member_atomic(
            Path::new("existing/note.txt"),
            b"updated",
            WriteActor::ModelTool,
        )
        .expect("model write to normal file");
    // Verify immediate exclusive open (Windows share_mode(0) catches any leaked handle).
    {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        assert!(opts.open(dir.0.join("existing/note.txt")).is_ok());
    }

    // Model tool MUST be hard-denied on `.flowy/reports/` (including traversal/case/trailing-dot/space variants).
    for hostile in [
        ".flowy/reports/task-guard-1/verify.json",
        ".FLOWY/Reports/task-guard-1/verify.json",
        "./.flowy/reports/other/verify.json",
        "existing/../.flowy/reports/task-guard-1/verify.json",
        ".flowy./reports/task-guard-1/verify.json",
        ".flowy/reports./task-guard-1/verify.json",
        ".flowy/reports /task-guard-1/verify.json",
    ] {
        let err = guard
            .write_member_atomic(
                Path::new(hostile),
                b"{}",
                WriteActor::ModelTool,
            )
            .expect_err("model write to .flowy/reports must be denied");
        assert!(
            matches!(err, ScopeError::ReservedReportSlotDenied { .. }),
            "expected ReservedReportSlotDenied for {hostile}, got {err:?}"
        );
    }

    // Model tool MUST also be hard-denied on `.flowy/cas/` and any `.flowy/` host metadata.
    for cas_path in [
        ".flowy/cas/deadbeef",
        ".flowy./cas/deadbeef",
        ".flowy/runtime.sqlite3",
    ] {
        let err = guard
            .write_member_atomic(
                Path::new(cas_path),
                b"tamper",
                WriteActor::ModelTool,
            )
            .expect_err("model write to .flowy host metadata must be denied");
        assert!(
            matches!(
                err,
                ScopeError::PolicyDenied {
                    code: "RESERVED_HOST_METADATA_PATH",
                    ..
                }
            ),
            "expected RESERVED_HOST_METADATA_PATH for {cas_path}, got {err:?}"
        );
    }

    // Windows trailing-dot/space & illegal component characters fail closed.
    for bad_rel in ["trailing.", "dir /note.txt", "bad:name.txt"] {
        let err = guard
            .write_member_atomic(
                Path::new(bad_rel),
                b"x",
                WriteActor::ModelTool,
            )
            .expect_err("unsafe component must fail closed");
        assert!(
            matches!(err, ScopeError::UnsafePath { .. }),
            "expected UnsafePath for {bad_rel}, got {err:?}"
        );
    }

    // HostVerifier CAN write into its own `.flowy/reports/<task_id>/...` slot...
    guard
        .write_member_atomic(
            Path::new(".flowy/reports/task-guard-1/verify.json"),
            br#"{"pass":true}"#,
            WriteActor::HostVerifier,
        )
        .expect("host verifier write to own slot");
    // ...but NOT into another task's report slot.
    let cross_err = guard
        .write_member_atomic(
            Path::new(".flowy/reports/other-task/verify.json"),
            br#"{"pass":true}"#,
            WriteActor::HostVerifier,
        )
        .expect_err("cross-task report slot write must be denied");
    assert!(matches!(
        cross_err,
        ScopeError::ReservedReportSlotDenied { .. }
    ));
    guard.close();

    // FrozenSubtreeInventory mode forbids creating new subdirectories at runtime.
    let frozen = TaskScopeGuard::open(
        task,
        scope,
        &dir.0,
        PinMode::FrozenSubtreeInventory,
        &ntfs,
    )
    .expect("open frozen guard");
    assert!(!frozen.has_open_parent_handle());
    frozen
        .write_member_atomic(
            Path::new("existing/second.txt"),
            b"ok",
            WriteActor::ModelTool,
        )
        .expect("existing subdir write allowed");
    let new_dir_err = frozen
        .write_member_atomic(
            Path::new("brand_new_dir/file.txt"),
            b"blocked",
            WriteActor::ModelTool,
        )
        .expect_err("new subdir in frozen mode must fail closed");
    assert!(matches!(
        new_dir_err,
        ScopeError::SubdirCreationForbidden { .. }
    ));
}

#[test]
fn ticket_gate_zero_lock_wait_ordered_lock_and_atomic_wal_commit() {
    let dir = ScratchDir::new("ticket-happy");
    fs::write(dir.0.join("z.xlsx"), b"zeta-bytes").expect("write z");
    fs::write(dir.0.join("a.xlsx"), b"alpha-bytes").expect("write a");

    let store = open_test_store();
    let clock = FakeMonotonicClock::new(1_000);
    let locks = MemberLockTable::new();
    let ntfs = FixedInspector(VolumeKind::Ntfs, "NTFS");
    let guard = TaskScopeGuard::open(
        TaskId::new("task-tkt-1").expect("task"),
        TaskScopeId::new("scope-tkt-1").expect("scope"),
        &dir.0,
        PinMode::ParentDirHandle,
        &ntfs,
    )
    .expect("open guard");

    let bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("z.xlsx"), PathBuf::from("a.xlsx")],
        ApprovalTicketSpec {
            action_kind: "bulk_update_workbooks",
            reversibility: ActionReversibility::IrreversibleLocal,
            ttl: Duration::from_secs(60),
            max_member_bytes: 10 * 1024 * 1024,
        },
        &store,
        &clock,
    )
    .expect("issue approval ticket");

    // Zero locks held during approval wait: external exclusive open succeeds.
    {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        assert!(opts.open(dir.0.join("a.xlsx")).is_ok());
        assert!(opts.open(dir.0.join("z.xlsx")).is_ok());
    }

    // Confirm: locks acquired in strict ascending (volume_id, file_id) order.
    let lease = confirm_and_prepare(&guard, &locks, &bundle, &store, &clock)
        .expect("confirm and prepare");
    assert_eq!(lease.locked_keys().len(), 2);
    assert!(lease.locked_keys()[0] < lease.locked_keys()[1]);
    assert_eq!(lease.ticket.status, ApprovalTicketStatus::Consumed);
    assert_eq!(lease.wal_seqs.len(), 2);

    // Distinct rel_paths aliasing the same (volume_id, file_id) collapse to 1 lock key.
    let alias_fps = vec![
        bundle.fingerprints[0].clone(),
        MemberFingerprint {
            rel_path: PathBuf::from("alias/hardlink-copy.xlsx"),
            ..bundle.fingerprints[0].clone()
        },
    ];
    drop(lease);
    let alias_locks = locks.acquire_ordered(&alias_fps);
    assert_eq!(alias_locks.locked_keys().len(), 1);
    drop(alias_locks);

    let wal = store.list_mutation_wal(guard.task_id()).expect("list wal");
    assert_eq!(wal.len(), 2);
    assert!(
        wal.iter()
            .all(|e| e.intent_state == WalIntentState::Prepared)
    );

    // Wrong-task guard fails closed without consuming another task's ticket.
    let other_guard = TaskScopeGuard::open(
        TaskId::new("task-tkt-other").expect("task"),
        TaskScopeId::new("scope-tkt-other").expect("scope"),
        &dir.0,
        PinMode::ParentDirHandle,
        &ntfs,
    )
    .expect("open other guard");
    let valid_bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("a.xlsx")],
        ApprovalTicketSpec {
            action_kind: "overwrite_sheet",
            reversibility: ActionReversibility::IrreversibleLocal,
            ttl: Duration::from_secs(60),
            max_member_bytes: 10 * 1024 * 1024,
        },
        &store,
        &clock,
    )
    .expect("issue valid bundle");
    let mismatch_err = confirm_and_prepare(
        &other_guard,
        &locks,
        &valid_bundle,
        &store,
        &clock,
    )
    .expect_err("wrong-task guard must fail closed");
    assert!(matches!(mismatch_err, ScopeError::TicketInvalidated { .. }));
    assert_eq!(
        store
            .get_approval_ticket(&valid_bundle.ticket_id)
            .expect("query")
            .expect("exists")
            .status,
        ApprovalTicketStatus::Pending
    );

    // VolumeFileId drift (same sha256/byte_len, different file_id) fails closed and burns ticket.
    let mut drifted_bundle = valid_bundle.clone();
    let orig_vid = drifted_bundle.fingerprints[0].volume_file_id;
    drifted_bundle.fingerprints[0].volume_file_id =
        flowy_agent_store::VolumeFileId::new(
            orig_vid.volume_id,
            orig_vid.file_id.wrapping_add(1),
        );
    let vid_err =
        confirm_and_prepare(&guard, &locks, &drifted_bundle, &store, &clock)
            .expect_err("volume_file_id drift must fail closed");
    assert!(matches!(vid_err, ScopeError::MemberChanged { .. }));
    assert_eq!(
        store
            .get_approval_ticket(&valid_bundle.ticket_id)
            .expect("query")
            .expect("exists")
            .status,
        ApprovalTicketStatus::Consumed
    );

    // Replay of consumed ticket fails closed without appending WAL entries.
    let replay_err =
        confirm_and_prepare(&guard, &locks, &bundle, &store, &clock)
            .expect_err("consumed ticket replay must fail closed");
    assert!(matches!(replay_err, ScopeError::TicketInvalidated { .. }));
    assert_eq!(
        store.list_mutation_wal(guard.task_id()).expect("wal").len(),
        2
    );

    // Expired monotonic TTL ticket fails closed and persists Expired status.
    let exp_bundle = issue_approval_wait_ticket(
        &guard,
        &[PathBuf::from("a.xlsx")],
        ApprovalTicketSpec {
            action_kind: "delete_sheet",
            reversibility: ActionReversibility::IrreversibleLocal,
            ttl: Duration::from_secs(10),
            max_member_bytes: 10 * 1024 * 1024,
        },
        &store,
        &clock,
    )
    .expect("issue exp ticket");
    clock.advance(Duration::from_secs(11));
    let exp_err =
        confirm_and_prepare(&guard, &locks, &exp_bundle, &store, &clock)
            .expect_err("expired ticket must fail");
    assert!(matches!(exp_err, ScopeError::TicketInvalidated { .. }));
    assert_eq!(
        store
            .get_approval_ticket(&exp_bundle.ticket_id)
            .expect("query")
            .expect("exists")
            .status,
        ApprovalTicketStatus::Expired
    );
}

#[test]
fn ticket_gate_prepare_blocks_swap_bloat_and_mid_dir_symlink_injection() {
    let dir = ScratchDir::new("ticket-hostile");
    let store = open_test_store();
    let clock = FakeMonotonicClock::new(5_000);
    let locks = MemberLockTable::new();
    let ntfs = FixedInspector(VolumeKind::Ntfs, "NTFS");

    // 1. Hostile a.xlsx <-> c.xlsx swap during zero-lock approval wait.
    let task_swap = TaskId::new("task-swap").expect("task");
    fs::write(dir.0.join("a.xlsx"), b"workbook-A-budget").expect("seed a");
    fs::write(dir.0.join("c.xlsx"), b"workbook-C-payroll").expect("seed c");
    let guard_swap = TaskScopeGuard::open(
        task_swap.clone(),
        TaskScopeId::new("scope-swap").expect("scope"),
        &dir.0,
        PinMode::ParentDirHandle,
        &ntfs,
    )
    .expect("open guard");
    let swap_bundle = issue_approval_wait_ticket(
        &guard_swap,
        &[PathBuf::from("a.xlsx")],
        ApprovalTicketSpec {
            action_kind: "overwrite_workbook",
            reversibility: ActionReversibility::IrreversibleLocal,
            ttl: Duration::from_secs(60),
            max_member_bytes: 10 * 1024 * 1024,
        },
        &store,
        &clock,
    )
    .expect("issue swap ticket");

    // Swap a.xlsx <-> c.xlsx while approval is pending.
    fs::rename(dir.0.join("a.xlsx"), dir.0.join("swap.tmp")).expect("tmp");
    fs::rename(dir.0.join("c.xlsx"), dir.0.join("a.xlsx")).expect("c->a");
    fs::rename(dir.0.join("swap.tmp"), dir.0.join("c.xlsx")).expect("tmp->c");

    let swap_err =
        confirm_and_prepare(&guard_swap, &locks, &swap_bundle, &store, &clock)
            .expect_err("a.xlsx<->c.xlsx swap must be caught in prepare()");
    assert!(matches!(swap_err, ScopeError::MemberChanged { .. }));
    assert_eq!(
        store.list_mutation_wal(&task_swap).expect("wal"),
        Vec::new()
    );
    // Ticket was burned: even after swapping back, reusing it fails closed!
    fs::rename(dir.0.join("a.xlsx"), dir.0.join("swap.tmp")).expect("tmp2");
    fs::rename(dir.0.join("c.xlsx"), dir.0.join("a.xlsx")).expect("c->a2");
    fs::rename(dir.0.join("swap.tmp"), dir.0.join("c.xlsx")).expect("tmp->c2");
    let burned_err =
        confirm_and_prepare(&guard_swap, &locks, &swap_bundle, &store, &clock)
            .expect_err("burned ticket must never succeed after swap-back");
    assert!(matches!(burned_err, ScopeError::TicketInvalidated { .. }));

    // 2. Hostile file bloat (2 MiB -> 150 MiB) during approval wait.
    let task_bloat = TaskId::new("task-bloat").expect("task");
    let bloat_file = dir.0.join("bloat.xlsx");
    {
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&bloat_file)
            .expect("create 2MiB");
        f.set_len(2 * 1024 * 1024).expect("set 2 MiB");
    }
    let guard_bloat = TaskScopeGuard::open(
        task_bloat.clone(),
        TaskScopeId::new("scope-bloat").expect("scope"),
        &dir.0,
        PinMode::ParentDirHandle,
        &ntfs,
    )
    .expect("open guard");
    let bloat_bundle = issue_approval_wait_ticket(
        &guard_bloat,
        &[PathBuf::from("bloat.xlsx")],
        ApprovalTicketSpec {
            action_kind: "rewrite_workbook",
            reversibility: ActionReversibility::IrreversibleLocal,
            ttl: Duration::from_secs(60),
            max_member_bytes: 10 * 1024 * 1024,
        },
        &store,
        &clock,
    )
    .expect("issue bloat ticket");

    // Bloat from 2 MiB to 150 MiB before confirmation.
    {
        let f = OpenOptions::new()
            .write(true)
            .open(&bloat_file)
            .expect("open for bloat");
        f.set_len(150 * 1024 * 1024).expect("bloat to 150 MiB");
    }
    let bloat_err = confirm_and_prepare(
        &guard_bloat,
        &locks,
        &bloat_bundle,
        &store,
        &clock,
    )
    .expect_err("2->150 MiB bloat must fail closed in prepare()");
    assert!(matches!(
        bloat_err,
        ScopeError::SizeCeilingExceeded {
            observed_bytes: 157_286_400,
            ceiling_bytes: 10_485_760,
            ..
        }
    ));
    assert_eq!(
        store.list_mutation_wal(&task_bloat).expect("wal"),
        Vec::new()
    );
    assert_eq!(
        store
            .get_approval_ticket(&bloat_bundle.ticket_id)
            .expect("query")
            .expect("exists")
            .status,
        ApprovalTicketStatus::Consumed
    );

    // 3. Hostile intermediate directory replaced with symlink/junction during wait.
    let task_link = TaskId::new("task-link").expect("task");
    let sub_dir = dir.0.join("nested");
    fs::create_dir_all(&sub_dir).expect("mkdir nested");
    fs::write(sub_dir.join("plan.xlsx"), b"legit-plan").expect("seed plan");
    let outside = ScratchDir::new("outside-target");
    fs::write(outside.0.join("plan.xlsx"), b"legit-plan")
        .expect("seed outside");

    let guard_link = TaskScopeGuard::open(
        task_link.clone(),
        TaskScopeId::new("scope-link").expect("scope"),
        &dir.0,
        PinMode::ParentDirHandle,
        &ntfs,
    )
    .expect("open link guard");
    let link_bundle = issue_approval_wait_ticket(
        &guard_link,
        &[PathBuf::from("nested/plan.xlsx")],
        ApprovalTicketSpec {
            action_kind: "edit_nested",
            reversibility: ActionReversibility::IrreversibleLocal,
            ttl: Duration::from_secs(60),
            max_member_bytes: 10 * 1024 * 1024,
        },
        &store,
        &clock,
    )
    .expect("issue link ticket");

    // Replace `nested` directory with an OS symlink (Unix) or NTFS junction (Windows, no admin needed).
    fs::remove_dir_all(&sub_dir).expect("remove real nested dir");
    let injected = create_dir_link_or_junction(&sub_dir, &outside.0);
    assert!(
        injected,
        "test must create an intermediate symlink or NTFS junction"
    );

    let link_err =
        confirm_and_prepare(&guard_link, &locks, &link_bundle, &store, &clock)
            .expect_err(
                "mid-dir symlink/junction must fail closed in prepare()",
            );
    assert!(
        matches!(link_err, ScopeError::SymlinkOrReparseRejected { .. }),
        "expected SymlinkOrReparseRejected, got {link_err:?}"
    );
    assert_eq!(
        store.list_mutation_wal(&task_link).expect("wal"),
        Vec::new()
    );
    assert_eq!(
        store
            .get_approval_ticket(&link_bundle.ticket_id)
            .expect("query")
            .expect("exists")
            .status,
        ApprovalTicketStatus::Consumed
    );
}

#[test]
fn action_policy_enforces_5_tier_reversibility_windows_shell_and_immutable_config()
 {
    // Exhaustive 5-tier reversibility auto-policy (no YOLO bypass).
    let eval = |rev, tool, is_shell, platform| {
        evaluate_action_policy(
            &ActionRequest {
                tool_name: tool,
                reversibility: rev,
                target_rel_path: Some(Path::new("docs/q4.xlsx")),
                is_raw_shell: is_shell,
                modifies_host_config: None,
                actor: WriteActor::ModelTool,
            },
            platform,
        )
    };

    assert_eq!(
        eval(
            ActionReversibility::ReadOnly,
            "read_file",
            false,
            TargetPlatform::Windows
        ),
        ActionDecision::AutoAllow
    );
    assert_eq!(
        eval(
            ActionReversibility::ManagedWrite,
            "todo_write",
            false,
            TargetPlatform::Windows
        ),
        ActionDecision::AutoAllow
    );
    assert_eq!(
        eval(
            ActionReversibility::ReversibleLocalWrite,
            "write_file",
            false,
            TargetPlatform::Windows
        ),
        ActionDecision::AutoAllowWithWalSnapshot
    );
    assert!(matches!(
        eval(
            ActionReversibility::IrreversibleLocal,
            "delete_file",
            false,
            TargetPlatform::Windows
        ),
        ActionDecision::RequireUserApproval { .. }
    ));
    assert!(matches!(
        eval(
            ActionReversibility::ExternalSideEffect,
            "webhook_call",
            false,
            TargetPlatform::Windows
        ),
        ActionDecision::RequireUserApproval { .. }
    ));

    // Windows Phase-1 raw shell hard-block (even if tool claims ReadOnly).
    for shell_tool in ["powershell", "bash", "cmd", "pwsh", "shell"] {
        let decision = eval(
            ActionReversibility::ReadOnly,
            shell_tool,
            true,
            TargetPlatform::Windows,
        );
        assert!(
            matches!(
                decision,
                ActionDecision::HardDeny {
                    code: "WINDOWS_PHASE1_RAW_SHELL_BLOCKED",
                    ..
                }
            ),
            "Windows Phase-1 must hard-block {shell_tool}, got {decision:?}"
        );
    }

    // Model attempting to write `.flowy/reports/` (incl. trailing dot/space) or `.flowy/cas/` is hard-denied.
    for report_path in [
        ".flowy/reports/task-1/out.json",
        ".flowy./reports/task-1/out.json",
        ".flowy/reports./task-1/out.json",
        ".flowy/reports /task-1/out.json",
    ] {
        let report_decision = evaluate_action_policy(
            &ActionRequest {
                tool_name: "write_file",
                reversibility: ActionReversibility::ReversibleLocalWrite,
                target_rel_path: Some(Path::new(report_path)),
                is_raw_shell: false,
                modifies_host_config: None,
                actor: WriteActor::ModelTool,
            },
            TargetPlatform::Linux,
        );
        assert!(
            matches!(
                report_decision,
                ActionDecision::HardDeny {
                    code: "RESERVED_REPORT_SLOT",
                    ..
                }
            ),
            "expected RESERVED_REPORT_SLOT for {report_path}, got {report_decision:?}"
        );
    }
    let cas_decision = evaluate_action_policy(
        &ActionRequest {
            tool_name: "write_file",
            reversibility: ActionReversibility::ReversibleLocalWrite,
            target_rel_path: Some(Path::new(".flowy/cas/abc123")),
            is_raw_shell: false,
            modifies_host_config: None,
            actor: WriteActor::ModelTool,
        },
        TargetPlatform::Windows,
    );
    assert!(matches!(
        cas_decision,
        ActionDecision::HardDeny {
            code: "RESERVED_HOST_METADATA_PATH",
            ..
        }
    ));

    // Model attempting to mutate any of the 3 HostImmutableConfig tables is hard-denied.
    let cfg_guard = HostConfigGuard::new(HostImmutableConfig::default());
    for field in [
        HostImmutableField::SecurityPolicy,
        HostImmutableField::BudgetPolicy,
        HostImmutableField::VerificationPolicy,
    ] {
        let decision = evaluate_action_policy(
            &ActionRequest {
                tool_name: "update_config",
                reversibility: ActionReversibility::ManagedWrite,
                target_rel_path: None,
                is_raw_shell: false,
                modifies_host_config: Some(field),
                actor: WriteActor::ModelTool,
            },
            TargetPlatform::MacOs,
        );
        assert!(matches!(
            decision,
            ActionDecision::HardDeny {
                code: "IMMUTABLE_HOST_CONFIG",
                ..
            }
        ));
    }
    for locked_key in [
        "max_work_slots",
        "rollback_reserve_bytes",
        "yolo_mode",
        "max_read_file_lines",
        "allow_self_report_pass",
        "require_artifact_digest_binding",
        "security.max_work_slots",
        "budget/max_read_file_lines",
        "verification:allow_self_report_pass",
        "custom.yolo_mode",
    ] {
        assert!(
            cfg_guard.validate_model_config_key(locked_key).is_err(),
            "locked key '{locked_key}' must be rejected"
        );
    }
    assert!(cfg_guard.validate_model_config_key("ui_density").is_ok());
}

#[cfg(unix)]
fn create_dir_link_or_junction(link: &Path, target: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn create_dir_link_or_junction(link: &Path, target: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

#[test]
fn inspect_confined_workspace_file_blocks_absolute_symlink_case_and_verbatim_bypasses()
 {
    let ws = ScratchDir::new("confined-abs");
    let ext = ScratchDir::new("confined-ext");
    let real_dir = ws.0.join("RealDir");
    fs::create_dir_all(&real_dir).expect("mkdir real");
    let real_file = real_dir.join("report.xlsx");
    fs::write(&real_file, b"genuine-workbook").expect("write real");

    // Baseline valid lookups succeed (relative + exact absolute).
    let rel_snap = super::inspect_confined_workspace_file(
        &ws.0,
        "RealDir/report.xlsx",
        1024,
    )
    .expect("relative real file allowed");
    assert_eq!(rel_snap.info.byte_len, 16);
    let abs_snap = super::inspect_confined_workspace_file(
        &ws.0,
        &real_file.to_string_lossy(),
        1024,
    )
    .expect("exact absolute real file allowed");
    assert_eq!(abs_snap.info.sha256, rel_snap.info.sha256);

    // Parent traversal in absolute path is rejected fail-closed.
    let dotdot_abs = format!(
        "{}{}..{}RealDir{}report.xlsx",
        real_dir.to_string_lossy(),
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR
    );
    assert!(matches!(
        super::inspect_confined_workspace_file(&ws.0, &dotdot_abs, 1024),
        Err(ScopeError::UnsafePath { .. })
    ));

    // In-workspace junction/symlink alias -> MUST be rejected across exact, case-mismatched, and verbatim paths.
    let alias_dir = ws.0.join("AliasDir");
    assert!(
        create_dir_link_or_junction(&alias_dir, &real_dir),
        "must create in-workspace junction/symlink"
    );
    let alias_file = alias_dir.join("report.xlsx");
    assert!(matches!(
        super::inspect_confined_workspace_file(
            &ws.0,
            &alias_file.to_string_lossy(),
            1024,
        ),
        Err(ScopeError::SymlinkOrReparseRejected { .. })
    ));

    #[cfg(windows)]
    {
        let lower_valid = real_file.to_string_lossy().to_ascii_lowercase();
        assert!(
            super::inspect_confined_workspace_file(&ws.0, &lower_valid, 1024)
                .is_ok(),
            "case-mismatched genuine file inside workspace should still resolve"
        );
        let lower_alias = alias_file.to_string_lossy().to_ascii_lowercase();
        assert!(matches!(
            super::inspect_confined_workspace_file(&ws.0, &lower_alias, 1024),
            Err(ScopeError::SymlinkOrReparseRejected { .. })
        ));
        let verbatim_alias = format!(
            r"\\?\{}",
            crate::local_path::strip_verbatim_prefix(&alias_file)
                .to_string_lossy()
        );
        assert!(matches!(
            super::inspect_confined_workspace_file(
                &ws.0,
                &verbatim_alias,
                1024,
            ),
            Err(ScopeError::SymlinkOrReparseRejected { .. })
        ));
        let verbatim_valid = format!(
            r"\\?\{}",
            crate::local_path::strip_verbatim_prefix(&real_file)
                .to_string_lossy()
        );
        assert!(
            super::inspect_confined_workspace_file(
                &ws.0,
                &verbatim_valid,
                1024
            )
            .is_ok(),
            "verbatim genuine file inside workspace should resolve"
        );
    }

    // External symlink/junction pointing INTO the workspace -> MUST fail closed as OutOfScope!
    let ext_jump = ext.0.join("jump_into_ws");
    assert!(
        create_dir_link_or_junction(&ext_jump, &real_dir),
        "must create external junction/symlink"
    );
    let ext_file = ext_jump.join("report.xlsx");
    assert!(matches!(
        super::inspect_confined_workspace_file(
            &ws.0,
            &ext_file.to_string_lossy(),
            1024,
        ),
        Err(ScopeError::OutOfScope { .. })
    ));
}
