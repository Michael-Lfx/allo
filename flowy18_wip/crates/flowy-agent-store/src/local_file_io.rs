//! Crate-private fail-closed local file I/O, SHA-256 streaming, lexical path
//! validation, and `SQLite` parameter helpers shared by [`crate::cas_store`]
//! and [`crate::rollback_executor`].

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, Prefix};
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_core::persistence::windows_extended_path;
use rusqlite::{Connection, Params};
use sha2::{Digest, Sha256};

use crate::ids::ContentDigest;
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

pub fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Pure lexical validation run BEFORE any filesystem syscall so UNC, device,
/// and traversal paths fail closed without triggering outbound network probes.
pub fn validate_absolute_lexical_path(path: &Path) -> Result<(), String> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.contains(&0) {
        return Err("path must be non-empty without NUL bytes".into());
    }
    let bad_prefix = raw.starts_with(br"\??\")
        || raw.starts_with(b"/??/")
        || raw.starts_with(br"\\.\")
        || raw.starts_with(b"//./")
        || raw.strip_prefix(br"\\?\").map_or_else(
            || raw.starts_with(br"\\") || raw.starts_with(b"//"),
            |rest| {
                !matches!(
                    rest,
                    [d, b':', b'\\' | b'/', ..] if d.is_ascii_alphabetic()
                )
            },
        );
    if bad_prefix {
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

/// Non-following metadata probe that returns `Ok(None)` ONLY for `NotFound`,
/// propagating `PermissionDenied` and other I/O errors fail-closed.
pub fn probe_symlink_metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    let os_path = windows_extended_path(path);
    match fs::symlink_metadata(&os_path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub fn is_unsafe_link_metadata(p: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x0400 != 0 {
            let os_path = windows_extended_path(p);
            return fs::read_link(&os_path).map_or_else(
                |e| {
                    matches!(
                        e.kind(),
                        io::ErrorKind::PermissionDenied
                            | io::ErrorKind::NotFound
                    )
                },
                |_| true,
            );
        }
    }
    #[cfg(not(windows))]
    let _ = p;
    false
}

pub fn open_regular_reader(path: &Path) -> io::Result<File> {
    let os_path = windows_extended_path(path);
    let lmeta = fs::symlink_metadata(&os_path)?;
    if is_unsafe_link_metadata(&os_path, &lmeta) || !lmeta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "non-regular or symlink",
        ));
    }
    let file = File::open(&os_path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (lmeta.dev(), lmeta.ino()) != (meta.dev(), meta.ino()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "file replaced during open",
            ));
        }
    }
    Ok(file)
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

pub fn create_private_tmp_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(windows_extended_path(path))
}

#[cfg(unix)]
pub fn sync_dir_if_unix(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

pub fn remove_readonly_file(path: &Path) -> io::Result<()> {
    let os_path = windows_extended_path(path);
    #[cfg(windows)]
    if let Ok(meta) = fs::symlink_metadata(&os_path)
        && !is_unsafe_link_metadata(&os_path, &meta)
        && meta.is_file()
    {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(&os_path, perms);
        }
    }
    fs::remove_file(&os_path)
}
