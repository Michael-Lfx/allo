//! Zero-side-effect database path and header probing for [`super::RuntimeStore`].
//!
//! Distinguishes clean first initialization, healthy existing databases,
//! unexpected disappearance after initialization (or orphan sidecars),
//! permission denial, corrupt/non-SQLite files, and indeterminate existence
//! without ever silently recreating or mutating a rejected target.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use flowy_core::fs::{
    is_unsafe_link_metadata, open_regular_reader, probe_symlink_metadata,
};
use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::Connection;

use crate::local_file_io::ensure_no_reparse_ancestors;
use crate::store_error::{StoreError, StoreResult};

const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_HEADER_LEN: usize = 100;
const SQLITE_WAL_HEADER_LEN: usize = 32;
const SQLITE_WAL_MAGIC_LE: [u8; 4] = [0x37, 0x7f, 0x06, 0x82];
const SQLITE_WAL_MAGIC_BE: [u8; 4] = [0x37, 0x7f, 0x06, 0x83];
const SQLITE_WAL_FORMAT_VERSION: u32 = 3_007_000;

/// Opening policy for [`super::RuntimeStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreOpenMode {
    /// Create a brand-new database only when probing confirms a clean first-init path.
    OpenOrCreate,
    /// Open an existing healthy database without creating directories or files.
    OpenExistingOnly,
    /// Open a database that must already exist because this data root was initialized earlier.
    OpenExistingAfterInit,
}

/// Zero-side-effect classification of a database path prior to opening `SQLite`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorePathProbe {
    /// Clean absence: neither the database file nor orphan `-wal`/`-shm`/`-journal` exist.
    FirstInit,
    /// Existing regular file passed header and sidecar validation.
    ExistingHealthy,
}

pub(super) fn wal_sidecar_path(db_path: &Path) -> PathBuf {
    append_suffix(db_path, "-wal")
}

pub(super) fn shm_sidecar_path(db_path: &Path) -> PathBuf {
    append_suffix(db_path, "-shm")
}

pub(super) fn journal_sidecar_path(db_path: &Path) -> PathBuf {
    append_suffix(db_path, "-journal")
}

fn writer_lock_sidecar_path(db_path: &Path) -> PathBuf {
    append_suffix(db_path, "-writer.lock")
}

fn cas_lock_sidecar_path(db_path: &Path) -> PathBuf {
    append_suffix(db_path, "-cas.lock")
}

fn append_suffix(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(db_path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn map_probe_io(path: &Path, err: io::Error) -> StoreError {
    match err.kind() {
        io::ErrorKind::PermissionDenied => {
            StoreError::from_io_for_path(path, err)
        }
        io::ErrorKind::InvalidInput => StoreError::Io(err),
        _ => StoreError::ExistenceIndeterminate {
            path: path.display().to_string(),
            reason: err.to_string(),
        },
    }
}

fn probe_parent_accessibility(path: &Path) -> StoreResult<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    match probe_symlink_metadata(parent) {
        Ok(Some(meta)) => {
            if is_unsafe_link_metadata(parent, &meta) {
                return Err(StoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "symlink or unsafe reparse point '{}'",
                        parent.display()
                    ),
                )));
            }
            if !meta.is_dir() {
                return Err(StoreError::CorruptDatabase {
                    path: path.display().to_string(),
                    reason: format!(
                        "parent '{}' is not a directory",
                        parent.display()
                    ),
                });
            }
            // On Windows, `symlink_metadata` on a child inside a read/list-denied
            // directory can report `NotFound` instead of `PermissionDenied`, which
            // would silently fold a denied directory into `FirstInit` / `Ok(None)`.
            // Probing directory listing catches ACL-denied parents fail-closed.
            if let Err(err) = flowy_core::fs::read_dir(parent) {
                return Err(map_probe_io(parent, err));
            }
            Ok(())
        }
        Ok(None) => Ok(()),
        Err(err) => Err(map_probe_io(parent, err)),
    }
}

fn probe_sidecar(path: &Path) -> StoreResult<Option<std::fs::Metadata>> {
    let meta = match probe_symlink_metadata(path) {
        Ok(found) => found,
        Err(err) => return Err(map_probe_io(path, err)),
    };
    let Some(meta) = meta else {
        return Ok(None);
    };
    if is_unsafe_link_metadata(path, &meta) || !meta.is_file() {
        return Err(StoreError::CorruptDatabase {
            path: path.display().to_string(),
            reason: "SQLite sidecar is a symlink or non-regular file"
                .to_owned(),
        });
    }
    Ok(Some(meta))
}

fn validate_sqlite_header(path: &Path) -> StoreResult<()> {
    let mut file = open_regular_reader(path)
        .map_err(|err| StoreError::from_io_for_path(path, err))?;
    let mut header = [0_u8; SQLITE_HEADER_LEN];
    let mut filled = 0_usize;
    while filled < header.len() {
        let n = file
            .read(&mut header[filled..])
            .map_err(|err| StoreError::from_io_for_path(path, err))?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    if filled < SQLITE_HEADER_LEN {
        return Err(StoreError::CorruptDatabase {
            path: path.display().to_string(),
            reason: format!(
                "truncated sqlite database header ({filled} < {SQLITE_HEADER_LEN} bytes)"
            ),
        });
    }
    if &header[..SQLITE_HEADER_MAGIC.len()] != SQLITE_HEADER_MAGIC {
        return Err(StoreError::CorruptDatabase {
            path: path.display().to_string(),
            reason: "invalid SQLite format 3 header magic".to_owned(),
        });
    }
    Ok(())
}

fn validate_wal_header(wal_path: &Path) -> StoreResult<()> {
    let mut file = open_regular_reader(wal_path)
        .map_err(|err| StoreError::from_io_for_path(wal_path, err))?;
    let mut header = [0_u8; SQLITE_WAL_HEADER_LEN];
    let mut filled = 0_usize;
    while filled < header.len() {
        let n = file
            .read(&mut header[filled..])
            .map_err(|err| StoreError::from_io_for_path(wal_path, err))?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    if filled < SQLITE_WAL_HEADER_LEN {
        return Err(StoreError::CorruptDatabase {
            path: wal_path.display().to_string(),
            reason: format!(
                "truncated sqlite WAL header ({filled} < {SQLITE_WAL_HEADER_LEN} bytes)"
            ),
        });
    }
    let magic = [header[0], header[1], header[2], header[3]];
    let format_ver =
        u32::from_be_bytes([header[4], header[5], header[6], header[7]]);
    if (magic != SQLITE_WAL_MAGIC_LE && magic != SQLITE_WAL_MAGIC_BE)
        || format_ver != SQLITE_WAL_FORMAT_VERSION
    {
        return Err(StoreError::CorruptDatabase {
            path: wal_path.display().to_string(),
            reason: "invalid SQLite WAL header magic or format version"
                .to_owned(),
        });
    }
    Ok(())
}

/// Probes `db_path` and its SQLite sidecars without creating or modifying any files.
pub fn probe_store_path(
    db_path: &Path,
    mode: StoreOpenMode,
) -> StoreResult<StorePathProbe> {
    if db_path.as_os_str().is_empty() {
        return Err(StoreError::ExistenceIndeterminate {
            path: String::new(),
            reason: "empty database path".to_owned(),
        });
    }

    probe_parent_accessibility(db_path)?;

    let wal_path = wal_sidecar_path(db_path);
    let shm_path = shm_sidecar_path(db_path);
    let journal_path = journal_sidecar_path(db_path);
    for candidate in [db_path, &wal_path, &shm_path, &journal_path] {
        ensure_no_symlink_components(candidate)
            .map_err(|err| map_probe_io(candidate, err))?;
        ensure_no_reparse_ancestors(candidate)
            .map_err(|err| map_probe_io(candidate, err))?;
    }

    let wal_meta = probe_sidecar(&wal_path)?;
    let shm_meta = probe_sidecar(&shm_path)?;
    let journal_meta = probe_sidecar(&journal_path)?;
    let writer_lock_meta = probe_sidecar(&writer_lock_sidecar_path(db_path))?;
    let cas_lock_meta = probe_sidecar(&cas_lock_sidecar_path(db_path))?;

    let db_meta = match probe_symlink_metadata(db_path) {
        Ok(found) => found,
        Err(err) => return Err(map_probe_io(db_path, err)),
    };

    let Some(meta) = db_meta else {
        if wal_meta.is_some()
            || shm_meta.is_some()
            || journal_meta.is_some()
            || writer_lock_meta.is_some()
            || cas_lock_meta.is_some()
        {
            return Err(StoreError::UnexpectedMissingDatabase {
                path: db_path.display().to_string(),
                reason: "orphan SQLite sidecar or lock artifact exists without database file"
                    .to_owned(),
            });
        }
        if mode == StoreOpenMode::OpenExistingAfterInit {
            return Err(StoreError::UnexpectedMissingDatabase {
                path: db_path.display().to_string(),
                reason: "database disappeared after initialization".to_owned(),
            });
        }
        return Ok(StorePathProbe::FirstInit);
    };

    if is_unsafe_link_metadata(db_path, &meta) || !meta.is_file() {
        return Err(StoreError::CorruptDatabase {
            path: db_path.display().to_string(),
            reason:
                "database path is a directory, symlink, or non-regular file"
                    .to_owned(),
        });
    }

    let wal_non_empty = wal_meta.as_ref().is_some_and(|m| m.len() > 0);
    let journal_non_empty = journal_meta.as_ref().is_some_and(|m| m.len() > 0);
    if meta.len() == 0 {
        if wal_non_empty
            || journal_non_empty
            || mode != StoreOpenMode::OpenOrCreate
        {
            return Err(StoreError::CorruptDatabase {
                path: db_path.display().to_string(),
                reason:
                    "zero-byte database file cannot be opened as a healthy store"
                        .to_owned(),
            });
        }
        return Ok(StorePathProbe::FirstInit);
    }

    validate_sqlite_header(db_path)?;
    if wal_non_empty {
        validate_wal_header(&wal_path)?;
    }

    Ok(StorePathProbe::ExistingHealthy)
}

/// Runs `PRAGMA quick_check(1)` on an already-opened database connection so
/// mid-file B-tree page corruption fails closed immediately on open.
pub(super) fn verify_existing_database_integrity(
    conn: &Connection,
    db_path: &Path,
) -> StoreResult<()> {
    let verdict: String = conn
        .query_row("PRAGMA quick_check(1);", [], |row| row.get(0))
        .map_err(|err| StoreError::from_sqlite_for_path(db_path, err))?;
    if verdict.eq_ignore_ascii_case("ok") {
        Ok(())
    } else {
        Err(StoreError::CorruptDatabase {
            path: db_path.display().to_string(),
            reason: format!("SQLite quick_check failed: {verdict}"),
        })
    }
}
