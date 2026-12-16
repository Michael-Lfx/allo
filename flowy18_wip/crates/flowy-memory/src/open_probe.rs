//! Zero-side-effect file/header probe, PRAGMA verification, and WAL truncate cleanup.

use std::ffi::OsString;
use std::fs::DirBuilder;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use flowy_core::fs::{
    self, create_private_tmp_file, has_unsafe_unc_or_device_prefix,
    is_unsafe_link_metadata, open_regular_reader, probe_symlink_metadata,
};
use flowy_core::persistence::{
    ensure_no_symlink_components, windows_extended_path,
};
use rusqlite::{Connection, OpenFlags};
use uuid::Uuid;

use super::error::{MemoryError, MemoryResult};
use super::requests::{CleanupReport, CleanupState};
use super::schema::{
    initialize_or_upgrade_schema, verify_v1_schema, verify_v2_schema,
    verify_v3_schema,
};
use super::types::{
    MEMORY_BUSY_TIMEOUT_MS, MEMORY_SCHEMA_VERSION, MemoryPragmas,
};

const SQLITE_HEADER_MAGIC: &[u8; 16] = b"SQLite format 3\0";
const SQLITE_HEADER_LEN: usize = 100;
const SQLITE_WAL_HEADER_LEN: usize = 32;
const SQLITE_WAL_MAGIC_LE: [u8; 4] = [0x37, 0x7f, 0x06, 0x82];
const SQLITE_WAL_MAGIC_BE: [u8; 4] = [0x37, 0x7f, 0x06, 0x83];
const SQLITE_WAL_FORMAT_VERSION: u32 = 3_007_000;
#[cfg(windows)]
const WINDOWS_SAFE_URI_PATH_LIMIT: usize = 240;

enum ProbeDecision {
    InitializeNew,
    InitializeEmpty,
    UpgradeVerifiedV1 { wal_non_empty: bool },
    UpgradeVerifiedV2 { wal_non_empty: bool },
    OpenVerifiedV3 { wal_non_empty: bool },
}

struct ProbeScratchDir(PathBuf);

impl ProbeScratchDir {
    fn create() -> MemoryResult<Self> {
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut dir_builder = DirBuilder::new();
            dir_builder.mode(0o700);
            dir_builder
        };
        #[cfg(not(unix))]
        let builder = DirBuilder::new();
        let base = std::env::temp_dir();
        for _ in 0..8 {
            let dir = base
                .join(format!("flowy-mem-probe-{}", Uuid::now_v7().simple()));
            match fs::create_dir_with(&dir, &builder) {
                Ok(()) => return Ok(Self(dir)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(MemoryError::Io(err)),
            }
        }
        Err(MemoryError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique private probe scratch directory",
        )))
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("probe.sqlite")
    }
}

fn copy_to_private_scratch(src: &Path, dst: &Path) -> MemoryResult<()> {
    let mut reader = open_regular_reader(src)?;
    let mut writer = create_private_tmp_file(dst)?;
    io::copy(&mut reader, &mut writer)?;
    drop(writer);
    drop(reader);
    Ok(())
}

impl Drop for ProbeScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn wal_sidecar_path(db_path: &Path) -> PathBuf {
    append_sidecar_suffix(db_path, "-wal")
}

pub fn shm_sidecar_path(db_path: &Path) -> PathBuf {
    append_sidecar_suffix(db_path, "-shm")
}

fn journal_sidecar_path(db_path: &Path) -> PathBuf {
    append_sidecar_suffix(db_path, "-journal")
}

fn append_sidecar_suffix(db_path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(db_path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

/// Opens or initializes `memory.sqlite` safely without mutating rejected/foreign files.
pub fn open_and_initialize(
    path: &Path,
) -> MemoryResult<(Connection, PathBuf, CleanupReport)> {
    validate_db_and_sidecar_paths(path)?;
    let decision = probe_database_file(path)?;

    let should_create = matches!(
        decision,
        ProbeDecision::InitializeNew | ProbeDecision::InitializeEmpty
    );
    let needs_init_or_upgrade =
        !matches!(decision, ProbeDecision::OpenVerifiedV3 { .. });
    let existing_wal_non_empty = matches!(
        decision,
        ProbeDecision::UpgradeVerifiedV1 {
            wal_non_empty: true
        } | ProbeDecision::UpgradeVerifiedV2 {
            wal_non_empty: true
        } | ProbeDecision::OpenVerifiedV3 {
            wal_non_empty: true
        }
    );

    if should_create
        && let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let flags = if should_create {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };

    let mut conn = open_sqlite_path(path, flags)?;
    configure_and_verify_pragmas(&conn)?;

    if needs_init_or_upgrade {
        initialize_or_upgrade_schema(&mut conn)?;
    }
    verify_v3_schema(&conn)?;

    let canonical_path = fs::canonicalize(path)?;
    let initial_cleanup = if existing_wal_non_empty {
        run_wal_truncate_cleanup(&conn, &canonical_path)
    } else {
        CleanupReport {
            state: CleanupState::Completed,
            busy: 0,
            log_frames: 0,
            checkpointed_frames: 0,
            wal_bytes: 0,
            detail: None,
        }
    };

    Ok((conn, canonical_path, initial_cleanup))
}

fn validate_db_and_sidecar_paths(path: &Path) -> MemoryResult<()> {
    let encoded = path.as_os_str().as_encoded_bytes();
    if encoded.is_empty() || encoded.contains(&0) {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: "database path must be non-empty without NUL bytes"
                .to_owned(),
        });
    }
    if has_unsafe_unc_or_device_prefix(encoded) {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: "UNC or device-namespace database path is forbidden"
                .to_owned(),
        });
    }
    for candidate in [
        path.to_path_buf(),
        wal_sidecar_path(path),
        shm_sidecar_path(path),
        journal_sidecar_path(path),
    ] {
        ensure_no_symlink_components(&candidate)?;
    }
    Ok(())
}

fn probe_database_file(path: &Path) -> MemoryResult<ProbeDecision> {
    let wal_path = wal_sidecar_path(path);
    let shm_path = shm_sidecar_path(path);
    let journal_path = journal_sidecar_path(path);
    let wal_meta = probe_regular_sidecar(&wal_path)?;
    let shm_meta = probe_regular_sidecar(&shm_path)?;
    let journal_meta = probe_regular_sidecar(&journal_path)?;

    let Some(meta) = probe_symlink_metadata(path)? else {
        if wal_meta.is_some() || shm_meta.is_some() || journal_meta.is_some() {
            return Err(MemoryError::InvalidDatabaseFile {
                reason:
                    "orphan SQLite -wal/-shm/-journal sidecar exists without memory.sqlite"
                        .to_owned(),
            });
        }
        return Ok(ProbeDecision::InitializeNew);
    };

    if is_unsafe_link_metadata(path, &meta) || !meta.is_file() {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: format!("path '{}' is not a regular file", path.display()),
        });
    }

    let wal_non_empty = wal_meta.as_ref().is_some_and(|m| m.len() > 0);
    let journal_non_empty = journal_meta.as_ref().is_some_and(|m| m.len() > 0);
    if meta.len() == 0 {
        if wal_non_empty || journal_non_empty {
            return Err(MemoryError::InvalidDatabaseFile {
                reason:
                    "zero-byte database has non-empty -wal/-journal sidecar"
                        .to_owned(),
            });
        }
        return Ok(ProbeDecision::InitializeEmpty);
    }

    let header = read_sqlite_header(path)?;
    let header_is_wal = header[18] == 2 || header[19] == 2;
    let header_user_version =
        u32::from_be_bytes([header[60], header[61], header[62], header[63]]);

    if wal_non_empty {
        validate_wal_header(&wal_path)?;
    }

    // Fast fail-closed version check before touching SQLite when no uncommitted sidecar exists.
    if !wal_non_empty
        && !journal_non_empty
        && !matches!(header_user_version, 0 | 1 | 2 | MEMORY_SCHEMA_VERSION)
    {
        return Err(MemoryError::UnsupportedSchemaVersion {
            found: header_user_version,
            expected: MEMORY_SCHEMA_VERSION,
        });
    }

    // Strictly zero-side-effect probe:
    // - Live -wal or hot -journal: copy db + sidecar into a private scratch dir so SQLite
    //   can recover missing/zeroed -shm or journal WITHOUT writing 1 byte or creating -shm
    //   in the original directory.
    // - Closed WAL on Windows >= 240-byte path: copy db to short scratch dir and open
    //   immutable=1 so long paths never bypass \\?\ or create -shm.
    // - Closed WAL on normal path: open immutable=1 directly.
    // - Rollback journal without hot journal: open READ_ONLY directly via windows_extended_path.
    let mut scratch_guard: Option<ProbeScratchDir> = None;
    let probe_conn = if wal_non_empty || journal_non_empty {
        let scratch = ProbeScratchDir::create()?;
        let scratch_db = scratch.db_path();
        copy_to_private_scratch(path, &scratch_db)?;
        if wal_non_empty {
            copy_to_private_scratch(&wal_path, &wal_sidecar_path(&scratch_db))?;
        }
        if journal_non_empty {
            copy_to_private_scratch(
                &journal_path,
                &journal_sidecar_path(&scratch_db),
            )?;
        }
        let conn = open_sqlite_path(
            &scratch_db,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        scratch_guard = Some(scratch);
        conn
    } else if header_is_wal {
        if needs_short_scratch_for_uri(path) {
            let scratch = ProbeScratchDir::create()?;
            let scratch_db = scratch.db_path();
            copy_to_private_scratch(path, &scratch_db)?;
            let conn = open_sqlite_immutable_ro(&scratch_db)?;
            scratch_guard = Some(scratch);
            conn
        } else {
            open_sqlite_immutable_ro(path)?
        }
    } else {
        open_sqlite_path(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?
    };

    let probe_result = inspect_probe_connection(&probe_conn, wal_non_empty);
    drop(probe_conn);
    drop(scratch_guard);
    probe_result
}

fn inspect_probe_connection(
    probe_conn: &Connection,
    wal_non_empty: bool,
) -> MemoryResult<ProbeDecision> {
    let user_version_raw: i64 = probe_conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(|err| MemoryError::InvalidDatabaseFile {
            reason: format!("failed to probe PRAGMA user_version: {err}"),
        })?;
    let user_version = u32::try_from(user_version_raw).map_err(|_| {
        MemoryError::UnsupportedSchemaVersion {
            found: u32::MAX,
            expected: MEMORY_SCHEMA_VERSION,
        }
    })?;

    if user_version == 0 {
        let obj_count: i64 = probe_conn
            .query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| {
                row.get(0)
            })
            .map_err(|err| MemoryError::InvalidDatabaseFile {
                reason: format!("failed to inspect sqlite_master: {err}"),
            })?;
        if obj_count == 0 && !wal_non_empty {
            return Ok(ProbeDecision::InitializeEmpty);
        }
        return Err(MemoryError::InvalidSchema {
            reason: format!(
                "existing user_version=0 database contains {obj_count} schema object(s)"
            ),
        });
    }

    match user_version {
        1 => {
            verify_v1_schema(probe_conn)?;
            Ok(ProbeDecision::UpgradeVerifiedV1 { wal_non_empty })
        }
        2 => {
            verify_v2_schema(probe_conn)?;
            Ok(ProbeDecision::UpgradeVerifiedV2 { wal_non_empty })
        }
        MEMORY_SCHEMA_VERSION => {
            verify_v3_schema(probe_conn)?;
            Ok(ProbeDecision::OpenVerifiedV3 { wal_non_empty })
        }
        found => Err(MemoryError::UnsupportedSchemaVersion {
            found,
            expected: MEMORY_SCHEMA_VERSION,
        }),
    }
}

fn probe_regular_sidecar(
    path: &Path,
) -> MemoryResult<Option<std::fs::Metadata>> {
    let Some(meta) = probe_symlink_metadata(path)? else {
        return Ok(None);
    };
    if is_unsafe_link_metadata(path, &meta) || !meta.is_file() {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: format!(
                "SQLite sidecar '{}' is a symlink or non-regular file",
                path.display()
            ),
        });
    }
    Ok(Some(meta))
}

fn read_exact_prefix<const N: usize>(
    path: &Path,
) -> MemoryResult<([u8; N], usize)> {
    let mut file = open_regular_reader(path)?;
    let mut buf = [0_u8; N];
    let mut read_total = 0_usize;
    while read_total < N {
        let n = file.read(&mut buf[read_total..])?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    drop(file);
    Ok((buf, read_total))
}

fn read_sqlite_header(path: &Path) -> MemoryResult<[u8; SQLITE_HEADER_LEN]> {
    let (header, read_total) = read_exact_prefix::<SQLITE_HEADER_LEN>(path)?;
    if read_total < SQLITE_HEADER_LEN {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: format!(
                "file is too short ({read_total} bytes) to be a SQLite database"
            ),
        });
    }
    if &header[..16] != SQLITE_HEADER_MAGIC {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: "file does not start with SQLite format 3 header magic"
                .to_owned(),
        });
    }
    let page_size = u16::from_be_bytes([header[16], header[17]]);
    let valid_page_size = page_size == 1
        || ((512..=32_768).contains(&page_size) && page_size.is_power_of_two());
    if !valid_page_size {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: format!("invalid SQLite page size field {page_size}"),
        });
    }
    Ok(header)
}

fn validate_wal_header(wal_path: &Path) -> MemoryResult<()> {
    let (wal_hdr, read_total) =
        read_exact_prefix::<SQLITE_WAL_HEADER_LEN>(wal_path)?;
    if read_total < SQLITE_WAL_HEADER_LEN {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: format!(
                "WAL sidecar is too short ({read_total} bytes) to be a SQLite WAL"
            ),
        });
    }
    let magic = [wal_hdr[0], wal_hdr[1], wal_hdr[2], wal_hdr[3]];
    if magic != SQLITE_WAL_MAGIC_LE && magic != SQLITE_WAL_MAGIC_BE {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: "WAL sidecar has invalid SQLite WAL magic header"
                .to_owned(),
        });
    }
    let version =
        u32::from_be_bytes([wal_hdr[4], wal_hdr[5], wal_hdr[6], wal_hdr[7]]);
    if version != SQLITE_WAL_FORMAT_VERSION {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: format!("unsupported SQLite WAL format version {version}"),
        });
    }
    Ok(())
}

fn needs_short_scratch_for_uri(path: &Path) -> bool {
    let Some(raw) = path.to_str() else {
        return true;
    };
    #[cfg(windows)]
    {
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        if stripped.len() >= WINDOWS_SAFE_URI_PATH_LIMIT {
            return true;
        }
        if !path.is_absolute()
            && let Ok(canon) = fs::canonicalize(path)
            && canon.to_str().is_none_or(|s| {
                s.strip_prefix(r"\\?\").unwrap_or(s).len()
                    >= WINDOWS_SAFE_URI_PATH_LIMIT
            })
        {
            return true;
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = raw;
        false
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "memory open_probe gateway normalizes path via flowy_core::persistence::windows_extended_path"
)]
fn open_sqlite_path(path: &Path, flags: OpenFlags) -> MemoryResult<Connection> {
    Connection::open_with_flags(windows_extended_path(path), flags)
        .map_err(MemoryError::from_sqlite)
}

#[expect(
    clippy::disallowed_methods,
    reason = "read-only immutable URI probe prevents SQLite from creating -shm on closed WAL files"
)]
fn open_sqlite_immutable_ro(path: &Path) -> MemoryResult<Connection> {
    let uri = build_sqlite_immutable_uri(path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    Connection::open_with_flags(uri, flags).map_err(MemoryError::from_sqlite)
}

fn build_sqlite_immutable_uri(path: &Path) -> MemoryResult<String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        fs::canonicalize(path)?
    };
    let raw = abs
        .to_str()
        .ok_or_else(|| MemoryError::InvalidDatabaseFile {
            reason: "database path is not valid UTF-8".to_owned(),
        })?;
    format_sqlite_immutable_uri_from_abs(raw)
}

fn format_sqlite_immutable_uri_from_abs(raw_abs: &str) -> MemoryResult<String> {
    if has_unsafe_unc_or_device_prefix(raw_abs.as_bytes()) {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: "UNC or device-namespace database path is forbidden"
                .to_owned(),
        });
    }
    let stripped = raw_abs.strip_prefix(r"\\?\").unwrap_or(raw_abs);
    let slashed = if cfg!(windows) {
        stripped.replace('\\', "/")
    } else {
        stripped.to_owned()
    };
    let trimmed = slashed.trim_start_matches('/');
    let mut encoded = String::with_capacity(trimmed.len() + 24);
    encoded.push_str("file:///");
    for ch in trimmed.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            other => encoded.push(other),
        }
    }
    encoded.push_str("?immutable=1");
    Ok(encoded)
}

pub fn configure_and_verify_pragmas(
    conn: &Connection,
) -> MemoryResult<MemoryPragmas> {
    conn.busy_timeout(Duration::from_millis(u64::from(MEMORY_BUSY_TIMEOUT_MS)))
        .map_err(MemoryError::from_sqlite)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA synchronous = FULL;",
    )
    .map_err(MemoryError::from_sqlite)?;

    let pragmas = query_pragmas(conn)?;
    if pragmas.journal_mode != "wal"
        || !pragmas.foreign_keys
        || !pragmas.secure_delete
        || pragmas.busy_timeout_ms != i64::from(MEMORY_BUSY_TIMEOUT_MS)
        || pragmas.synchronous != 2
    {
        return Err(MemoryError::InvalidDatabaseFile {
            reason: format!(
                "required SQLite PRAGMAs failed verification: {pragmas:?}"
            ),
        });
    }
    Ok(pragmas)
}

pub fn query_pragmas(conn: &Connection) -> MemoryResult<MemoryPragmas> {
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
        .map_err(MemoryError::from_sqlite)?;
    let foreign_keys_raw: i64 = conn
        .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))
        .map_err(MemoryError::from_sqlite)?;
    let secure_delete_raw: i64 = conn
        .query_row("PRAGMA secure_delete;", [], |row| row.get(0))
        .map_err(MemoryError::from_sqlite)?;
    let busy_timeout_ms: i64 = conn
        .query_row("PRAGMA busy_timeout;", [], |row| row.get(0))
        .map_err(MemoryError::from_sqlite)?;
    let synchronous: i64 = conn
        .query_row("PRAGMA synchronous;", [], |row| row.get(0))
        .map_err(MemoryError::from_sqlite)?;

    Ok(MemoryPragmas {
        journal_mode: journal_mode.to_ascii_lowercase(),
        foreign_keys: foreign_keys_raw != 0,
        secure_delete: secure_delete_raw == 1,
        busy_timeout_ms,
        synchronous,
    })
}

struct BusyTimeoutRestorer<'a>(&'a Connection);

impl Drop for BusyTimeoutRestorer<'_> {
    fn drop(&mut self) {
        let _ = self.0.busy_timeout(Duration::from_millis(u64::from(
            MEMORY_BUSY_TIMEOUT_MS,
        )));
    }
}

/// Runs `PRAGMA wal_checkpoint(TRUNCATE)` and inspects the managed `-wal` file.
///
/// Only reports [`CleanupState::Completed`] when `(busy, log, checkpointed) == (0, 0, 0)`
/// AND `<db>-wal` is either absent or 0 bytes. Never swallows busy/uncertain states.
pub fn run_wal_truncate_cleanup(
    conn: &Connection,
    db_path: &Path,
) -> CleanupReport {
    let wal_path = wal_sidecar_path(db_path);
    let checkpoint_res: Result<(i64, i64, i64), rusqlite::Error> = {
        let _restore = BusyTimeoutRestorer(conn);
        let _ = conn.busy_timeout(Duration::ZERO);
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
    };

    let wal_probe = match probe_symlink_metadata(&wal_path) {
        Ok(None) => Ok(0_u64),
        Ok(Some(meta))
            if !is_unsafe_link_metadata(&wal_path, &meta) && meta.is_file() =>
        {
            Ok(meta.len())
        }
        Ok(Some(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "WAL sidecar is symlink or non-regular file",
        )),
        Err(err) => Err(err),
    };

    match (checkpoint_res, wal_probe) {
        (Ok((busy, log_frames, checkpointed_frames)), Ok(wal_bytes)) => {
            let completed = busy == 0
                && log_frames == 0
                && checkpointed_frames == 0
                && wal_bytes == 0;
            CleanupReport {
                state: if completed {
                    CleanupState::Completed
                } else {
                    CleanupState::Pending
                },
                busy,
                log_frames,
                checkpointed_frames,
                wal_bytes,
                detail: if completed {
                    None
                } else {
                    Some(format!(
                        "WAL cleanup pending (busy={busy}, log={log_frames}, checkpointed={checkpointed_frames}, wal_bytes={wal_bytes})"
                    ))
                },
            }
        }
        (Err(err), Ok(wal_bytes)) => CleanupReport {
            state: CleanupState::Pending,
            busy: 1,
            log_frames: -1,
            checkpointed_frames: -1,
            wal_bytes,
            detail: Some(format!("wal_checkpoint(TRUNCATE) failed: {err}")),
        },
        (Ok((busy, log_frames, checkpointed_frames)), Err(err)) => {
            CleanupReport {
                state: CleanupState::Pending,
                busy,
                log_frames,
                checkpointed_frames,
                wal_bytes: u64::MAX,
                detail: Some(format!("WAL sidecar verification failed: {err}")),
            }
        }
        (Err(sql_err), Err(io_err)) => CleanupReport {
            state: CleanupState::Pending,
            busy: 1,
            log_frames: -1,
            checkpointed_frames: -1,
            wal_bytes: u64::MAX,
            detail: Some(format!(
                "wal_checkpoint failed ({sql_err}); WAL probe failed ({io_err})"
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immutable_uri_normalizes_leading_slashes_escapes_special_chars_and_rejects_unc()
     {
        assert_eq!(
            format_sqlite_immutable_uri_from_abs(
                "/tmp/dir #1/100%?query/青禾 memory.sqlite"
            )
            .unwrap(),
            "file:///tmp/dir %231/100%25%3Fquery/青禾 memory.sqlite?immutable=1"
        );
        assert_eq!(
            format_sqlite_immutable_uri_from_abs(
                r"\\?\D:\data\青禾 #1\50% ok\memory.sqlite"
            )
            .unwrap(),
            if cfg!(windows) {
                "file:///D:/data/青禾 %231/50%25 ok/memory.sqlite?immutable=1"
            } else {
                r"file:///D:\data\青禾 %231\50%25 ok\memory.sqlite?immutable=1"
            }
        );
        assert!(
            format_sqlite_immutable_uri_from_abs(
                r"\\server\share\memory.sqlite"
            )
            .is_err()
        );
        assert!(
            format_sqlite_immutable_uri_from_abs(
                "//server/share/memory.sqlite"
            )
            .is_err()
        );
        assert!(format_sqlite_immutable_uri_from_abs(r"\\.\CON").is_err());
    }

    #[test]
    fn probe_scratch_dir_copies_readonly_source_as_writable_and_cleans_up_on_drop()
     {
        let src_dir = ProbeScratchDir::create().expect("create source dir");
        let src_file = src_dir.0.join("readonly.sqlite");
        fs::write(&src_file, b"readonly-probe-bytes").expect("write source");
        let mut perms =
            fs::metadata(&src_file).expect("source meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&src_file, perms).expect("set source readonly");

        let scratch = ProbeScratchDir::create().expect("create probe scratch");
        let scratch_dir_path = scratch.0.clone();
        let scratch_db = scratch.db_path();
        copy_to_private_scratch(&src_file, &scratch_db)
            .expect("copy readonly source into private scratch");
        assert_eq!(
            fs::read(&scratch_db).expect("read scratch copy"),
            b"readonly-probe-bytes"
        );
        assert!(
            !fs::metadata(&scratch_db)
                .expect("scratch meta")
                .permissions()
                .readonly(),
            "scratch copy must be writable so Drop cleans up cleanly on Windows"
        );

        drop(scratch);
        assert!(
            !fs::exists(&scratch_dir_path).expect("probe scratch removed"),
            "ProbeScratchDir must be completely removed on drop"
        );

        // Clear read-only on source fixture before src_dir drops.
        let mut restore =
            fs::metadata(&src_file).expect("source meta").permissions();
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "test fixture cleanup on Windows requires clearing read-only flag"
        )]
        restore.set_readonly(false);
        fs::set_permissions(&src_file, restore).expect("clear readonly");
        drop(src_dir);
    }
}
