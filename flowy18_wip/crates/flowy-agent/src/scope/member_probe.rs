//! Non-following member probing, strict relative path normalization,
//! top-down reparse chain checks, and bounded streaming SHA-256 hashing.

use flowy_core::fs;
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use flowy_agent_core::safe_file::{
    open_pinned_absolute, open_pinned_relative_allowing_cloud,
};
use flowy_agent_core::tools::has_reserved_device_component;
use flowy_agent_store::{ContentDigest, VolumeFileId};
use sha2::{Digest, Sha256};

use crate::local_path::is_link_or_unsafe_reparse;
use crate::scope::ScopeError;
use crate::scope::handle_guard::PinnedMemberInfo;

const HASH_CHUNK_BYTES: usize = 64 * 1024;

/// Inspects a verified relative member beneath `root` without following
/// symlinks/reparse points, returning `(PinnedMemberInfo, modified_ms)`.
pub(super) fn inspect_member_at_root(
    root: &Path,
    norm_rel: &Path,
    max_bytes: u64,
    parent_dir_handle: Option<&File>,
) -> Result<(PinnedMemberInfo, u64), ScopeError> {
    verify_no_reparse_chain_at(root, parent_dir_handle, norm_rel, true)?;
    let full = root.join(norm_rel);
    let lmeta = fs::symlink_metadata(&full)?;
    if !lmeta.is_file() || is_link_or_unsafe_reparse(&full, &lmeta) {
        return Err(ScopeError::SymlinkOrReparseRejected { path: full });
    }
    check_size_cap(norm_rel, lmeta.len(), max_bytes)?;

    let mut pinned = open_pinned_relative_allowing_cloud(root, norm_rel)
        .map_err(|err| map_pinned_open_error(&full, err))?;
    let handle_meta = pinned.file.metadata()?;
    if !handle_meta.is_file() {
        return Err(ScopeError::SymlinkOrReparseRejected { path: full });
    }
    check_size_cap(norm_rel, handle_meta.len(), max_bytes)?;

    let (sha256, byte_len) =
        stream_hash_bounded(&mut pinned.file, norm_rel, max_bytes)?;
    let volume_file_id =
        probe_handle_volume_file_id(&pinned.file, &handle_meta)?;
    let modified_ms = handle_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0);
    drop(pinned);

    Ok((
        PinnedMemberInfo {
            rel_path: norm_rel.to_path_buf(),
            volume_file_id,
            byte_len,
            sha256,
        },
        modified_ms,
    ))
}

/// Verifies that `root` and every existing component along `norm_rel` contain
/// zero symlinks, NTFS junctions, or unsafe reparse points.
pub(super) fn verify_no_reparse_chain_at(
    root: &Path,
    parent_dir_handle: Option<&File>,
    norm_rel: &Path,
    require_leaf_exists: bool,
) -> Result<(), ScopeError> {
    let root_meta = fs::symlink_metadata(root)?;
    if !root_meta.is_dir() || is_link_or_unsafe_reparse(root, &root_meta) {
        return Err(ScopeError::SymlinkOrReparseRejected {
            path: root.to_path_buf(),
        });
    }
    #[cfg(unix)]
    if let Some(pinned) = parent_dir_handle {
        use std::os::unix::fs::MetadataExt;
        let pm = pinned.metadata()?;
        if (pm.dev(), pm.ino()) != (root_meta.dev(), root_meta.ino()) {
            return Err(ScopeError::SymlinkOrReparseRejected {
                path: root.to_path_buf(),
            });
        }
    }
    #[cfg(not(unix))]
    let _ = parent_dir_handle;
    let mut cursor = root.to_path_buf();
    let comps: Vec<_> = norm_rel.components().collect();
    for (idx, comp) in comps.iter().enumerate() {
        let Component::Normal(part) = comp else {
            return Err(ScopeError::OutOfScope {
                path: norm_rel.into(),
            });
        };
        cursor.push(part);
        let is_leaf = idx + 1 == comps.len();
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if is_link_or_unsafe_reparse(&cursor, &meta) => {
                return Err(ScopeError::SymlinkOrReparseRejected {
                    path: cursor,
                });
            }
            Ok(meta) if !is_leaf && !meta.is_dir() => {
                return Err(ScopeError::UnsafePath {
                    path: cursor,
                    reason: "intermediate component is not a dir".into(),
                });
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && !require_leaf_exists =>
            {
                break;
            }
            Err(e) => return Err(ScopeError::Io(e)),
        }
    }
    Ok(())
}

/// Validates and normalizes a strict workspace-relative path, rejecting
/// absolute paths, parent traversal (`..`), control/unsafe characters, and
/// Windows reserved device names.
pub(super) fn normalize_strict_rel_path(
    rel: &Path,
) -> Result<PathBuf, ScopeError> {
    let oos = || ScopeError::OutOfScope {
        path: rel.to_path_buf(),
    };
    let bad = |reason: String| ScopeError::UnsafePath {
        path: rel.to_path_buf(),
        reason,
    };
    let raw = rel.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') || rel.is_absolute() {
        return Err(oos());
    }
    let bad_char = |c: char| c.is_control() || ":/\\<>\"|?*".contains(c);
    let mut out = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| bad("non-utf8 component".into()))?;
                if s.is_empty()
                    || matches!(s, "." | "..")
                    || s.ends_with(['.', ' '])
                    || s.chars().any(bad_char)
                    || has_reserved_device_component(Path::new(part))
                {
                    return Err(bad(format!("unsafe path component '{s}'")));
                }
                out.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => return Err(oos()),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(oos());
    }
    Ok(out)
}

pub(super) fn map_pinned_open_error(path: &Path, err: io::Error) -> ScopeError {
    if err.kind() == io::ErrorKind::InvalidInput {
        ScopeError::SymlinkOrReparseRejected {
            path: path.to_path_buf(),
        }
    } else {
        ScopeError::Io(err)
    }
}

fn check_size_cap(path: &Path, obs: u64, cap: u64) -> Result<(), ScopeError> {
    if obs > cap {
        return Err(ScopeError::SizeCeilingExceeded {
            path: path.to_path_buf(),
            observed_bytes: obs,
            ceiling_bytes: cap,
        });
    }
    Ok(())
}

fn stream_hash_bounded(
    file: &mut File,
    rel_path: &Path,
    max_bytes: u64,
) -> Result<(ContentDigest, u64), ScopeError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let (mut hasher, mut buf, mut total) =
        (Sha256::new(), vec![0_u8; HASH_CHUNK_BYTES], 0_u64);
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        check_size_cap(rel_path, total, max_bytes)?;
        hasher.update(&buf[..n]);
    }
    let mut hex = String::with_capacity(64);
    for b in hasher.finalize() {
        hex.push(HEX[usize::from(b >> 4)] as char);
        hex.push(HEX[usize::from(b & 0x0f)] as char);
    }
    Ok((ContentDigest::from_hex(&hex)?, total))
}

/// Probes the real OS volume + file identity of an existing regular file
/// without following symlinks or unsafe reparse points.
///
/// Returns `Ok(None)` when `target` does not exist yet (e.g. brand-new file
/// creation).
pub(super) fn probe_existing_file_identity(
    target: &Path,
) -> Result<Option<VolumeFileId>, ScopeError> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(ScopeError::Io(err)),
    };
    if !meta.is_file() || is_link_or_unsafe_reparse(target, &meta) {
        return Err(ScopeError::SymlinkOrReparseRejected {
            path: target.to_path_buf(),
        });
    }
    let pinned = open_pinned_absolute(target)
        .map_err(|err| map_pinned_open_error(target, err))?;
    let handle_meta = pinned.file.metadata()?;
    if !handle_meta.is_file() {
        return Err(ScopeError::SymlinkOrReparseRejected {
            path: target.to_path_buf(),
        });
    }
    let identity = probe_handle_volume_file_id(&pinned.file, &handle_meta)?;
    drop(pinned);
    Ok(Some(identity))
}

#[cfg_attr(
    unix,
    expect(
        clippy::unnecessary_wraps,
        reason = "Windows handle identity probe is fallible and shares this cross-platform signature"
    )
)]
fn probe_handle_volume_file_id(
    file: &File,
    meta: &Metadata,
) -> io::Result<VolumeFileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = file;
        Ok(VolumeFileId::new(meta.dev(), u128::from(meta.ino())))
    }
    #[cfg(windows)]
    {
        let _ = meta;
        query_windows_volume_file_id(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, meta);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "volume file identity probe unsupported on this platform",
        ))
    }
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 GetFileInformationByHandle FFI is required for handle-pinned volume and file ID"
)]
fn query_windows_volume_file_id(file: &File) -> io::Result<VolumeFileId> {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        dw_volume_serial_number: u32,
        n_file_size_high: u32,
        n_file_size_low: u32,
        n_number_of_links: u32,
        n_file_index_high: u32,
        n_file_index_low: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            h_file: *mut std::ffi::c_void,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
    }

    let mut info = ByHandleFileInformation::default();
    let handle = file.as_raw_handle();
    // SAFETY: `handle` is borrowed from a live open `std::fs::File`, and `info`
    // is a valid, stack-allocated `BY_HANDLE_FILE_INFORMATION` struct.
    let ok = unsafe { GetFileInformationByHandle(handle, &raw mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let file_id = (u128::from(info.n_file_index_high) << 32)
        | u128::from(info.n_file_index_low);
    Ok(VolumeFileId::new(
        u64::from(info.dw_volume_serial_number),
        file_id,
    ))
}
