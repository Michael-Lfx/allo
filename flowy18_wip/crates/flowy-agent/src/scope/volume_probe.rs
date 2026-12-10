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

/// Production OS volume inspector using zero-`unsafe` platform queries.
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
#[cfg_attr(not(windows), allow(dead_code))]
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
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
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
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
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
fn inspect_os_volume(
    canonical_path: &Path,
) -> Result<(VolumeKind, String), ScopeError> {
    use std::collections::HashMap;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::sync::{Mutex, OnceLock};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    static FIXED_CACHE: OnceLock<Mutex<HashMap<char, (VolumeKind, String)>>> =
        OnceLock::new();

    let clean = strip_verbatim_prefix(canonical_path);
    let raw = clean.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Ok((VolumeKind::Unknown, raw.into_owned()));
    }
    let drive = (bytes[0] as char).to_ascii_uppercase();

    let cache = FIXED_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(&drive)
    {
        return Ok(cached.clone());
    }

    let script = format!(
        "$d=[System.IO.DriveInfo]::new('{drive}'); Write-Output ($d.DriveType.ToString() + '|' + $d.DriveFormat)"
    );
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !output.status.success() {
        return Ok((VolumeKind::Unknown, "probe_failed".to_owned()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed = parse_windows_drive_info(&stdout);
    if stdout.trim().to_ascii_lowercase().starts_with("fixed|")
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
    let content = std::fs::read_to_string("/proc/self/mountinfo")?;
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
