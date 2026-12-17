//! Crate-private fail-closed local file I/O, SHA-256 streaming, lexical path
//! validation, and `SQLite` parameter helpers shared by [`crate::cas_store`]
//! and [`crate::rollback_executor`].

use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Component, Path, Prefix};

pub use flowy_core::current_epoch_ms;
use flowy_core::fs;
pub use flowy_core::fs::{
    create_private_tmp_file, has_unsafe_unc_or_device_prefix,
    is_unsafe_link_metadata, open_regular_reader, probe_symlink_metadata,
};
use rusqlite::{Connection, Params};
use sha2::{Digest, Sha256};

use crate::ids::{ContentDigest, VolumeFileId};
use crate::store_error::{StoreError, StoreResult};

const IO_CHUNK: usize = 64 * 1024;

pub fn sql_exec(
    c: &Connection,
    sql: &str,
    p: impl Params,
) -> StoreResult<usize> {
    c.execute(sql, p).map_err(StoreError::from_sqlite)
}

pub fn sql_i64(c: &Connection, sql: &str, p: impl Params) -> StoreResult<i64> {
    c.query_row(sql, p, |r| r.get(0))
        .map_err(StoreError::from_sqlite)
}

pub fn to_db_u64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

pub const fn from_db_u64(v: i64) -> u64 {
    if v < 0 { 0 } else { v as u64 }
}

/// Pure lexical validation run BEFORE any filesystem syscall so UNC, device,
/// and traversal paths fail closed without triggering outbound network probes.
pub fn validate_absolute_lexical_path(path: &Path) -> Result<(), String> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.contains(&0) {
        return Err("path must be non-empty without NUL bytes".into());
    }
    if has_unsafe_unc_or_device_prefix(raw) {
        return Err("UNC or device-namespace prefix forbidden".into());
    }
    if !path.is_absolute() {
        return Err("path must be absolute".into());
    }
    if raw
        .split(|&b| b == b'/' || b == b'\\')
        .any(|seg| seg == b"." || seg == b"..")
    {
        return Err("path must be canonical without '.' or '..'".into());
    }
    for comp in path.components() {
        match comp {
            Component::CurDir | Component::ParentDir => {
                return Err("path must be canonical without '.' or '..'".into());
            }
            Component::Prefix(pfx)
                if !matches!(
                    pfx.kind(),
                    Prefix::Disk(_) | Prefix::VerbatimDisk(_)
                ) =>
            {
                return Err("non-local prefix forbidden".into());
            }
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.ends_with(['.', ' '])
                    || (cfg!(windows) && s.contains(':'))
                    || is_windows_reserved_device(&s)
                {
                    return Err(format!("unsafe path component '{s}'"));
                }
            }
            Component::Prefix(_) | Component::RootDir => {}
        }
    }
    Ok(())
}

fn is_windows_reserved_device(component: &str) -> bool {
    let trimmed = component.trim_end_matches(['.', ' ']);
    let stem = trimmed.split(['.', ':']).next().unwrap_or(trimmed);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "CONIN$"
            | "CONOUT$"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Rejects any existing symlink or unsafe reparse-point ancestor along `path`.
pub fn ensure_no_reparse_ancestors(path: &Path) -> io::Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() || ancestor.parent().is_none() {
            continue;
        }
        #[cfg(target_os = "macos")]
        if ancestor != path
            && matches!(ancestor.to_str(), Some("/var" | "/tmp" | "/etc"))
        {
            continue;
        }
        if let Some(meta) = probe_symlink_metadata(ancestor)?
            && is_unsafe_link_metadata(ancestor, &meta)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "symlink or unsafe reparse point '{}'",
                    ancestor.display()
                ),
            ));
        }
    }
    Ok(())
}

pub fn copy_stream_with_sha256(
    reader: &mut impl Read,
    mut writer: Option<&mut File>,
) -> io::Result<(ContentDigest, u64)> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let (mut hasher, mut buf, mut total) =
        (Sha256::new(), vec![0_u8; IO_CHUNK], 0_u64);
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        if let Some(w) = writer.as_deref_mut() {
            w.write_all(&buf[..n])?;
        }
        total = total.saturating_add(n as u64);
    }
    let mut hex = String::with_capacity(64);
    for b in hasher.finalize() {
        hex.push(HEX[usize::from(b >> 4)] as char);
        hex.push(HEX[usize::from(b & 0x0f)] as char);
    }
    let d = ContentDigest::from_hex(&hex)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok((d, total))
}

pub fn stream_hash_regular_file(p: &Path) -> io::Result<(ContentDigest, u64)> {
    let mut f = open_regular_reader(p)?;
    let out = copy_stream_with_sha256(&mut f, None)?;
    drop(f);
    Ok(out)
}

/// Opens `p` without following symlinks/reparse points and reads its OS
/// [`VolumeFileId`] and streaming SHA-256 from the exact same open handle.
pub fn stream_hash_regular_file_with_identity(
    p: &Path,
) -> io::Result<(ContentDigest, u64, VolumeFileId)> {
    let mut f = open_regular_reader(p)?;
    let meta = f.metadata()?;
    let identity = probe_handle_volume_file_id(&f, &meta)?;
    let (digest, byte_len) = copy_stream_with_sha256(&mut f, None)?;
    drop(f);
    Ok((digest, byte_len, identity))
}

/// Probes [`VolumeFileId`] for an existing safe regular file without following
/// symlinks or unsafe reparse points. Returns `Ok(None)` when absent.
pub fn probe_regular_file_identity(
    path: &Path,
) -> io::Result<Option<VolumeFileId>> {
    let Some(meta) = probe_symlink_metadata(path)? else {
        return Ok(None);
    };
    if is_unsafe_link_metadata(path, &meta) || !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "non-regular or symlink",
        ));
    }
    let file = open_regular_reader(path)?;
    let handle_meta = file.metadata()?;
    let identity = probe_handle_volume_file_id(&file, &handle_meta)?;
    drop(file);
    Ok(Some(identity))
}

#[cfg_attr(
    unix,
    expect(
        clippy::unnecessary_wraps,
        reason = "Windows handle identity probe is fallible and shares this cross-platform signature"
    )
)]
pub fn probe_handle_volume_file_id(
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

#[cfg(unix)]
pub fn sync_dir_if_unix(dir: &Path) -> io::Result<()> {
    fs::open(dir)?.sync_all()
}

pub fn remove_readonly_file(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    if let Ok(meta) = fs::symlink_metadata(path)
        && !is_unsafe_link_metadata(path, &meta)
        && meta.is_file()
    {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[expect(
                clippy::permissions_set_readonly_false,
                reason = "Windows requires clearing read-only attribute before removing CAS file"
            )]
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    fs::remove_file(path)
}

/// Pure-lexical absolute path normalizer (zero disk I/O).
///
/// - Strips `\\?\` / `//?/` and case-insensitive `\\?\UNC\` / `//?/unc/` prefixes.
/// - Rejects empty paths, NUL bytes, device prefixes (`\??\`, `/??/`, `\\.\`, `//./`),
///   relative paths (including drive-relative `C:foo`), and any `..` segment.
/// - Unifies `\` to `/` and collapses empty and `.` segments.
/// - Strips macOS `/private` before `/var` and `/tmp` on `#[cfg(target_os = "macos")]`.
/// - Applies Unicode `.to_lowercase()` on `#[cfg(windows)]`.
#[must_use]
pub fn normalize_lexical_abs_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    if trimmed.starts_with(r"\??\")
        || trimmed.starts_with("/??/")
        || trimmed.starts_with(r"\\.\")
        || trimmed.starts_with("//./")
    {
        return None;
    }

    let (is_unc, body): (bool, &str) = if let Some(prefix) = trimmed.get(..8)
        && (prefix.eq_ignore_ascii_case(r"\\?\unc\")
            || prefix.eq_ignore_ascii_case("//?/unc/"))
    {
        (true, &trimmed[8..])
    } else if let Some(rest) = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
    {
        (false, rest)
    } else if let Some(rest) = trimmed.strip_prefix(r"\\") {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix("//")
        && !rest.starts_with('/')
    {
        (true, rest)
    } else {
        (false, trimmed)
    };

    let unified = body.replace('\\', "/");
    let normalized = if is_unc {
        let mut segs = Vec::new();
        for seg in unified.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                return None;
            }
            segs.push(seg);
        }
        if segs.len() < 2 {
            return None;
        }
        format!("//{}", segs.join("/"))
    } else {
        let bytes = unified.as_bytes();
        if bytes.len() >= 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
        {
            if bytes.get(2) != Some(&b'/') {
                return None;
            }
            let drive = char::from(bytes[0]);
            let mut segs = Vec::new();
            for seg in unified[3..].split('/') {
                if seg.is_empty() || seg == "." {
                    continue;
                }
                if seg == ".." {
                    return None;
                }
                segs.push(seg);
            }
            if segs.is_empty() {
                format!("{drive}:/")
            } else {
                format!("{drive}:/{}", segs.join("/"))
            }
        } else if unified.starts_with('/') {
            let mut segs = Vec::new();
            for seg in unified.split('/') {
                if seg.is_empty() || seg == "." {
                    continue;
                }
                if seg == ".." {
                    return None;
                }
                segs.push(seg);
            }
            if segs.is_empty() {
                "/".to_owned()
            } else {
                format!("/{}", segs.join("/"))
            }
        } else {
            return None;
        }
    };

    #[cfg(target_os = "macos")]
    let normalized = strip_macos_private_prefix(normalized);

    #[cfg(windows)]
    let normalized = normalized.to_lowercase();

    Some(normalized)
}

#[cfg(target_os = "macos")]
fn strip_macos_private_prefix(path: String) -> String {
    if let Some(rest) = path.strip_prefix("/private")
        && (rest == "/var"
            || rest == "/tmp"
            || rest.starts_with("/var/")
            || rest.starts_with("/tmp/"))
    {
        return rest.to_owned();
    }
    path
}

/// Pure-lexical WAL path matcher (zero disk I/O).
///
/// Fails closed (returns `true`, treating the paths as a potential conflict)
/// whenever either path is empty, relative, contains `..`, or uses an
/// unrecognized device namespace.
#[must_use]
pub fn wal_paths_match(a: &str, b: &str) -> bool {
    match (normalize_lexical_abs_path(a), normalize_lexical_abs_path(b)) {
        (Some(na), Some(nb)) => na == nb,
        _ => true,
    }
}

/// Pure-lexical local workspace containment check (zero disk I/O).
///
/// Fails closed (returns `false`) on UNC paths, relative paths, `..`, or
/// empty inputs.
#[must_use]
pub fn lexical_path_is_under_root(target: &str, root: &str) -> bool {
    let (Some(target_norm), Some(root_norm)) = (
        normalize_lexical_abs_path(target),
        normalize_lexical_abs_path(root),
    ) else {
        return false;
    };
    if target_norm.starts_with("//") || root_norm.starts_with("//") {
        return false;
    }
    if root_norm == "/" {
        return target_norm.starts_with('/');
    }
    if root_norm.ends_with(":/") {
        return target_norm.starts_with(&root_norm);
    }
    target_norm
        .strip_prefix(&root_norm)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
