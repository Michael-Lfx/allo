//! One-time read-only migration from legacy monolithic `sessions/history.json`
//! (or inline manifest sessions) into per-session `.jsonl` logs.
//!
//! Never performs dual-write: once migrated, `sessions/history.json` is renamed
//! to `sessions/history.json.migrated.bak`. Corrupt files and future
//! `min_reader_version` schemas fail closed without mutating source files.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use flowy_agent_store::SessionJsonlLog;
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components, windows_extended_path,
};
use serde::Deserialize;

use super::jsonl_store::{
    CURRENT_HISTORY_SCHEMA_VERSION, SessionIndex, SessionLogEntry,
};
use super::manifest_store::{
    SessionManifest, log_storage_error, map_store_error, write_manifest_durable,
};
use super::state_types::SessionRecord;

/// Backup filename assigned to legacy `history.json` after one-time migration.
pub const LEGACY_MIGRATED_BACKUP_NAME: &str = "history.json.migrated.bak";

const fn default_legacy_schema_version() -> u32 {
    CURRENT_HISTORY_SCHEMA_VERSION
}

#[derive(Deserialize)]
struct LegacyHistorySnapshot {
    #[serde(default = "default_legacy_schema_version")]
    schema_version: u32,
    #[serde(default = "default_legacy_schema_version")]
    min_reader_version: u32,
    #[serde(default)]
    active: Option<String>,
    #[serde(default)]
    sessions: Vec<SessionRecord>,
}

/// Path where migrated legacy `history.json` is archived (`sessions/history.json.migrated.bak`).
#[must_use]
pub fn legacy_migrated_backup_path(root: &Path) -> PathBuf {
    SessionIndex::sessions_dir(root).join(LEGACY_MIGRATED_BACKUP_NAME)
}

/// Migrates legacy `sessions/history.json` into per-session `.jsonl` logs once.
///
/// Fails closed on corrupted JSON (`InvalidData`) or newer reader requirements
/// (`Unsupported`), leaving `history.json` untouched on disk.
pub fn migrate_legacy_history_if_present(root: &Path) -> io::Result<bool> {
    let legacy_path = SessionIndex::legacy_history_path(root);
    ensure_no_symlink_components(&legacy_path)?;
    let bytes = match fs::read(windows_extended_path(&legacy_path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(false);
        }
        Err(error) => {
            log_storage_error("read legacy history.json", &legacy_path, &error);
            return Err(error);
        }
    };

    let legacy: LegacyHistorySnapshot = serde_json::from_slice(&bytes)
        .map_err(|error| {
            let io_err = io::Error::new(io::ErrorKind::InvalidData, error);
            log_storage_error(
                "parse legacy history.json",
                &legacy_path,
                &io_err,
            );
            io_err
        })?;

    if legacy.min_reader_version > CURRENT_HISTORY_SCHEMA_VERSION {
        let io_err = io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "structured history requires reader version {} (supported <= {})",
                legacy.min_reader_version, CURRENT_HISTORY_SCHEMA_VERSION
            ),
        );
        log_storage_error(
            "check legacy history.json schema version",
            &legacy_path,
            &io_err,
        );
        return Err(io_err);
    }

    seed_missing_session_logs(root, &legacy.sessions)?;
    write_manifest_durable(
        &SessionIndex::path(root),
        legacy.schema_version,
        legacy.min_reader_version,
        legacy.active.as_deref(),
    )?;

    let backup_path = legacy_migrated_backup_path(root);
    ensure_no_symlink_components(&backup_path)?;
    fs::rename(
        windows_extended_path(&legacy_path),
        windows_extended_path(&backup_path),
    )?;
    tracing::info!(
        target: "flowy.storage",
        legacy = %legacy_path.display(),
        backup = %backup_path.display(),
        "migrated legacy history.json to per-session jsonl logs"
    );
    Ok(true)
}

/// Imports inline `sessions` written directly into `sessions/manifest.json`
/// by legacy fixtures, then compacts the manifest to metadata-only JSON.
pub(super) fn migrate_inline_manifest_sessions(
    root: &Path,
    manifest_path: &Path,
    manifest: &SessionManifest,
) -> io::Result<()> {
    if manifest.sessions.is_empty() {
        return Ok(());
    }
    seed_missing_session_logs(root, &manifest.sessions)?;
    write_manifest_durable(
        manifest_path,
        manifest.schema_version,
        manifest.min_reader_version,
        manifest.active.as_deref(),
    )
}

/// Returns `true` ONLY when `legacy_path` is a symlink, non-regular file, or
/// contains invalid JSON. Future-schema files (`min_reader_version > CURRENT`)
/// and transient read errors return `false` so fail-closed files are preserved.
pub(super) fn is_legacy_history_corrupt(legacy_path: &Path) -> bool {
    let os_path = windows_extended_path(legacy_path);
    let Ok(meta) = fs::symlink_metadata(&os_path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return true;
    }
    let Ok(bytes) = fs::read(&os_path) else {
        return false;
    };
    serde_json::from_slice::<LegacyHistorySnapshot>(&bytes).is_err()
}

fn seed_missing_session_logs(
    root: &Path,
    records: &[SessionRecord],
) -> io::Result<()> {
    for record in records {
        let log_path = if record.archived {
            SessionIndex::archived_session_log_path(root, &record.id)
        } else {
            SessionIndex::session_log_path(root, &record.id)
        };
        ensure_no_symlink_components(&log_path)?;
        let should_write = match fs::symlink_metadata(windows_extended_path(
            &log_path,
        )) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(err) => return Err(err),
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to migrate onto symlinked session log '{}'",
                        log_path.display()
                    ),
                ));
            }
            Ok(meta) if !meta.is_file() => {
                return Err(io::Error::other(format!(
                    "session log path '{}' is not a regular file",
                    log_path.display()
                )));
            }
            Ok(meta) if meta.len() == 0 => true,
            Ok(_) => {
                let report = SessionJsonlLog::new(&log_path)
                    .read_all_recovering_tail::<SessionLogEntry>()
                    .map_err(map_store_error)?;
                report.records.is_empty()
            }
        };
        if !should_write {
            continue;
        }
        let entry = SessionLogEntry::Snapshot {
            schema_version: CURRENT_HISTORY_SCHEMA_VERSION,
            min_reader_version: CURRENT_HISTORY_SCHEMA_VERSION,
            record: Box::new(record.clone()),
        };
        let mut encoded =
            serde_json::to_vec(&entry).map_err(io::Error::other)?;
        encoded.push(b'\n');
        atomic_write_durable(&log_path, &encoded)?;
    }
    Ok(())
}
