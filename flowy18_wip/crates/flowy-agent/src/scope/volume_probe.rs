//! Target volume filesystem detection with fail-closed rejection of exFAT,
//! FAT32, FAT, SMB, UNC, and unknown/network volumes.

use std::fmt;
use std::path::{Path, PathBuf};

#[cfg(windows)]
use crate::local_path::strip_verbatim_prefix;
use crate::local_path::{
    has_unc_or_device_prefix, resolve_safe_local_dir, resolve_safe_parent_dir,
};
use crate::scope::ScopeError;

/// Actionable user remediation returned when a target resides on an unsupported
/// or network volume (e.g. USB exFAT/FAT32 stick or SMB/UNC share).
pub const COPY_TO_LOCAL_DISK_HINT: &str = "Target volume does not guarantee atomic rename or stable file identity; please copy the files back to a local NTFS, APFS, or ext4 disk before editing.";

/// Classified filesystem family of a target path's backing volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VolumeKind {
    Ntfs,
    Apfs,
    Ext4,
    Btrfs,
    Xfs,
    Zfs,
    Tmpfs,
    ExFat,
    Fat32,
    Fat,
    Smb,
    NetworkShare,
    Unknown,
}

impl VolumeKind {
    /// Returns `true` strictly for local filesystems supporting atomic rename
    /// and stable file identity; exFAT, FAT32, FAT, SMB, network shares, and
    /// unknown volumes fail closed.
    pub const fn is_supported_local(self) -> bool {
        matches!(
            self,
            Self::Ntfs
                | Self::Apfs
                | Self::Ext4
                | Self::Btrfs
                | Self::Xfs
                | Self::Zfs
                | Self::Tmpfs
        )
    }
}

/// Verified probe result for a supported local workspace root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeProbeReport {
    pub canonical_root: PathBuf,
    pub kind: VolumeKind,
    pub fs_name: String,
}

/// Strategy seam allowing deterministic unit tests of exFAT/FAT32/SMB rejection
/// without requiring physical removable media.
pub trait VolumeFilesystemInspector: Send + Sync + fmt::Debug {
    fn inspect_filesystem(
        &self,
        canonical_path: &Path,
    ) -> Result<(VolumeKind, String), ScopeError>;
}

/// Production OS volume inspector using native Win32 volume queries on Windows
/// and mount-table inspection on Unix (zero subprocesses on Windows/Linux).
#[derive(Clone, Copy, Debug, Default)]
pub struct OsVolumeInspector;

impl VolumeFilesystemInspector for OsVolumeInspector {
    fn inspect_filesystem(
        &self,
        canonical_path: &Path,
    ) -> Result<(VolumeKind, String), ScopeError> {
        inspect_os_volume(canonical_path)
    }
}

/// Probes `path` using [`OsVolumeInspector`], rejecting UNC/SMB/exFAT/FAT32 fail-closed.
pub fn probe_volume(path: &Path) -> Result<VolumeProbeReport, ScopeError> {
    probe_volume_with(path, &OsVolumeInspector)
}

/// Probes `path` using a caller-supplied [`VolumeFilesystemInspector`].
pub fn probe_volume_with(
    path: &Path,
    inspector: &dyn VolumeFilesystemInspector,
) -> Result<VolumeProbeReport, ScopeError> {
    let raw = path.to_string_lossy();
    if is_unc_or_smb_raw(&raw) {
        return Err(ScopeError::UnsupportedVolume {
            path: path.to_path_buf(),
            kind: VolumeKind::Smb,
            fs_name: "smb/unc".to_owned(),
            remediation: COPY_TO_LOCAL_DISK_HINT,
        });
    }
    if has_unc_or_device_prefix(&raw) || raw.contains("://") {
        return Err(ScopeError::UnsafePath {
            path: path.to_path_buf(),
            reason: "device namespace or URI path is forbidden".to_owned(),
        });
    }

    let canonical_root = resolve_safe_local_dir(path)
        .or_else(|| resolve_safe_parent_dir(&raw))
        .ok_or_else(|| ScopeError::UnsafePath {
            path: path.to_path_buf(),
            reason: "path is not a safe local directory or file".to_owned(),
        })?;

    let (kind, fs_name) = inspector.inspect_filesystem(&canonical_root)?;
    if !kind.is_supported_local() {
        return Err(ScopeError::UnsupportedVolume {
            path: canonical_root,
            kind,
            fs_name,
            remediation: COPY_TO_LOCAL_DISK_HINT,
        });
    }

    Ok(VolumeProbeReport {
        canonical_root,
        kind,
        fs_name,
    })
}

fn is_unc_or_smb_raw(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with(r"\\?\unc\")
        || lower.starts_with("//?/unc/")
        || lower.starts_with(r"\??\unc\")
        || lower.starts_with("smb://")
        || (raw.starts_with(r"\\")
            && !raw.starts_with(r"\\?\")
            && !raw.starts_with(r"\\.\"))
        || raw.starts_with("//")
}

/// Classifies a filesystem type string returned by OS volume queries.
pub(super) fn classify_fs_name(raw_fs: &str, is_network: bool) -> VolumeKind {
    if is_network {
        return VolumeKind::NetworkShare;
    }
    match raw_fs.trim().to_ascii_lowercase().as_str() {
        "ntfs" | "refs" => VolumeKind::Ntfs,
        "apfs" => VolumeKind::Apfs,
        "ext4" | "ext3" | "ext2" => VolumeKind::Ext4,
        "btrfs" => VolumeKind::Btrfs,
        "xfs" => VolumeKind::Xfs,
        "zfs" => VolumeKind::Zfs,
        "tmpfs" => VolumeKind::Tmpfs,
        "exfat" | "fuse.exfat" | "fuseblk.exfat" => VolumeKind::ExFat,
        "fat32" | "vfat" | "msdos" => VolumeKind::Fat32,
        "fat" | "fat16" | "fat12" => VolumeKind::Fat,
        "smb" | "smb2" | "smb3" | "smbfs" | "cifs" => VolumeKind::Smb,
        "nfs" | "nfs4" | "afpfs" | "webdav" | "fuse.sshfs" => {
            VolumeKind::NetworkShare
        }
        _ => VolumeKind::Unknown,
    }
}

/// Parses `<DriveType>|<DriveFormat>` emitted by Windows `System.IO.DriveInfo`.
#[cfg_attr(
    not(any(test, windows)),
    expect(
        dead_code,
        reason = "Windows drive-info parser is exercised cross-OS by scope_tests"
    )
)]
pub(super) fn parse_windows_drive_info(raw: &str) -> (VolumeKind, String) {
    let trimmed = raw.trim();
    let Some((drive_type, fs_name)) = trimmed.split_once('|') else {
        return (VolumeKind::Unknown, trimmed.to_owned());
    };
    let is_network = drive_type.trim().eq_ignore_ascii_case("network");
    let fs_clean = fs_name.trim();
    let kind = classify_fs_name(fs_clean, is_network);
    let label = if is_network {
        format!("network:{fs_clean}")
    } else {
        fs_clean.to_owned()
    };
    (kind, label)
}

/// Parses `/proc/self/mountinfo` to find the longest mount-point match for `path`.
#[cfg_attr(
    not(any(test, target_os = "linux")),
    expect(
        dead_code,
        reason = "Linux mountinfo parser is exercised cross-OS by scope_tests"
    )
)]
pub(super) fn parse_linux_mountinfo(
    content: &str,
    canonical_path: &Path,
) -> (VolumeKind, String) {
    let target = canonical_path.to_string_lossy();
    let mut best_len = 0_usize;
    let mut best_fs: Option<String> = None;
    for line in content.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let Some(mount_raw) = left.split_whitespace().nth(4) else {
            continue;
        };
        let mount_point = mount_raw.replace(r"\040", " ");
        let matches = target == mount_point
            || mount_point == "/"
            || target
                .strip_prefix(&mount_point)
                .is_some_and(|rest| rest.starts_with('/'));
        if matches
            && mount_point.len() >= best_len
            && let Some(fs_type) = right.split_whitespace().next()
        {
            best_len = mount_point.len();
            best_fs = Some(fs_type.to_owned());
        }
    }
    match best_fs {
        Some(fs) => (classify_fs_name(&fs, false), fs),
        None => (VolumeKind::Unknown, String::new()),
    }
}

/// Parses macOS `/sbin/mount` output (`<dev> on <mountpoint> (<fstype>, ...)`).
#[cfg_attr(
    not(any(test, target_os = "macos")),
    expect(
        dead_code,
        reason = "macOS mount-table parser is exercised cross-OS by scope_tests"
    )
)]
pub(super) fn parse_macos_mount_table(
    content: &str,
    canonical_path: &Path,
) -> (VolumeKind, String) {
    let target = canonical_path.to_string_lossy();
    let mut best_len = 0_usize;
    let mut best_fs: Option<String> = None;
    for line in content.lines() {
        let Some((_, after_on)) = line.split_once(" on ") else {
            continue;
        };
        let Some((mount_point, paren_tail)) = after_on.rsplit_once(" (") else {
            continue;
        };
        let matches = target == mount_point
            || mount_point == "/"
            || target
                .strip_prefix(mount_point)
                .is_some_and(|rest| rest.starts_with('/'));
        if matches && mount_point.len() >= best_len {
            let fs_type = paren_tail
                .split([',', ')'])
                .next()
                .unwrap_or_default()
                .trim();
            if !fs_type.is_empty() {
                best_len = mount_point.len();
                best_fs = Some(fs_type.to_owned());
            }
        }
    }
    match best_fs {
        Some(fs) => (classify_fs_name(&fs, false), fs),
        None => (VolumeKind::Unknown, String::new()),
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 GetDriveTypeW and GetVolumeInformationW FFI probe drive filesystem type"
)]
fn query_windows_drive_info(
    drive: u8,
) -> Result<(u32, String), std::io::Error> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDriveTypeW(root_path_name: *const u16) -> u32;
        fn GetVolumeInformationW(
            root_path_name: *const u16,
            volume_name_buffer: *mut u16,
            volume_name_size: u32,
            volume_serial_number: *mut u32,
            maximum_component_length: *mut u32,
            file_system_flags: *mut u32,
            file_system_name_buffer: *mut u16,
            file_system_name_size: u32,
        ) -> i32;
    }

    const DRIVE_REMOTE: u32 = 4;
    let root_utf16: [u16; 4] =
        [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
    // SAFETY: `root_utf16` is a valid NUL-terminated UTF-16 drive root (`X:\`).
    let drive_type = unsafe { GetDriveTypeW(root_utf16.as_ptr()) };
    let mut fs_buf = [0_u16; 64];
    let fs_buf_len = u32::try_from(fs_buf.len()).unwrap_or(64);
    // SAFETY: `root_utf16` is NUL-terminated UTF-16; `fs_buf` is a writable
    // buffer of `fs_buf_len` UTF-16 code units; optional output pointers are null.
    let ok = unsafe {
        GetVolumeInformationW(
            root_utf16.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_buf.as_mut_ptr(),
            fs_buf_len,
        )
    };
    if ok == 0 {
        if drive_type == DRIVE_REMOTE {
            return Ok((drive_type, String::new()));
        }
        return Err(std::io::Error::last_os_error());
    }
    let nul_pos = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
    let fs_name = String::from_utf16_lossy(&fs_buf[..nul_pos]);
    Ok((drive_type, fs_name))
}

#[cfg(windows)]
fn inspect_os_volume(
    canonical_path: &Path,
) -> Result<(VolumeKind, String), ScopeError> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    const DRIVE_NO_ROOT_DIR: u32 = 1;
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;
    const DRIVE_RAMDISK: u32 = 6;

    static FIXED_CACHE: OnceLock<Mutex<HashMap<u8, (VolumeKind, String)>>> =
        OnceLock::new();

    let clean = strip_verbatim_prefix(canonical_path);
    let raw = clean.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Ok((VolumeKind::Unknown, raw.into_owned()));
    }
    let drive = bytes[0].to_ascii_uppercase();

    let cache = FIXED_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(&drive)
    {
        return Ok(cached.clone());
    }

    let (drive_type, fs_name) = query_windows_drive_info(drive)?;
    let drive_type_label = match drive_type {
        DRIVE_NO_ROOT_DIR => "NoRootDirectory",
        DRIVE_REMOVABLE => "Removable",
        DRIVE_FIXED => "Fixed",
        DRIVE_REMOTE => "Network",
        DRIVE_CDROM => "CDRom",
        DRIVE_RAMDISK => "Ram",
        _ => "Unknown",
    };
    let parsed =
        parse_windows_drive_info(&format!("{drive_type_label}|{fs_name}"));
    if drive_type == DRIVE_FIXED
        && parsed.0.is_supported_local()
        && let Ok(mut guard) = cache.lock()
    {
        guard.insert(drive, parsed.clone());
    }
    Ok(parsed)
}

#[cfg(target_os = "linux")]
fn inspect_os_volume(
    canonical_path: &Path,
) -> Result<(VolumeKind, String), ScopeError> {
    let content = flowy_core::fs::read_to_string("/proc/self/mountinfo")?;
    Ok(parse_linux_mountinfo(&content, canonical_path))
}

#[cfg(target_os = "macos")]
fn inspect_os_volume(
    canonical_path: &Path,
) -> Result<(VolumeKind, String), ScopeError> {
    let output = std::process::Command::new("/sbin/mount").output()?;
    if !output.status.success() {
        return Ok((VolumeKind::Unknown, "mount_failed".to_owned()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_macos_mount_table(&stdout, canonical_path))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn inspect_os_volume(
    _canonical_path: &Path,
) -> Result<(VolumeKind, String), ScopeError> {
    Ok((VolumeKind::Unknown, "unsupported_os".to_owned()))
}
