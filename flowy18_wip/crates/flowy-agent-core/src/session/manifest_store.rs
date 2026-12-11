//! Session manifest anchor I/O, filename safety, and storage error mapping.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_agent_store::{SessionJsonlLog, StoreError};
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components, windows_extended_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::jsonl_store::{
    CURRENT_HISTORY_SCHEMA_VERSION, SessionIndex, SessionLogEntry,
};
use super::legacy_migration::is_legacy_history_corrupt;
use super::state_types::SessionRecord;

const fn default_manifest_schema_version() -> u32 {
    CURRENT_HISTORY_SCHEMA_VERSION
}

static MANIFEST_REPLACE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SessionManifest {
    #[serde(default = "default_manifest_schema_version")]
    pub(super) schema_version: u32,
    #[serde(default = "default_manifest_schema_version")]
    pub(super) min_reader_version: u32,
    #[serde(default)]
    pub(super) active: Option<String>,
    #[serde(default, skip_serializing)]
    pub(super) sessions: Vec<SessionRecord>,
}

pub(super) fn log_storage_error(
    operation: &'static str,
    path: &Path,
    error: &io::Error,
) {
    tracing::error!(
        target: "flowy.storage",
        operation,
        path = %path.display(),
        kind = ?error.kind(),
        error = %error,
        "storage operation failed"
    );
}

pub(super) fn map_store_error(err: StoreError) -> io::Error {
    match err {
        StoreError::Io(io_err) => io_err,
        StoreError::Json(serde_err) => {
            io::Error::new(io::ErrorKind::InvalidData, serde_err)
        }
        StoreError::CorruptedSessionLog { line, reason } => io::Error::new(
            io::ErrorKind::InvalidData,
            format!("corrupted session jsonl at line {line}: {reason}"),
        ),
        other => io::Error::other(other.to_string()),
    }
}

pub(super) fn safe_session_filename(session_id: &str) -> String {
    let is_safe_literal = !session_id.is_empty()
        && session_id.len() <= 120
        && !session_id.starts_with('.')
        && !session_id.ends_with('.')
        && !session_id.contains("..")
        && !session_id.starts_with("sid-")
        && session_id.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'-' | b'_' | b'.')
        })
        && !crate::tools::is_windows_reserved_device_name(session_id);
    if is_safe_literal {
        format!("{session_id}.jsonl")
    } else {
        let digest = Sha256::digest(session_id.as_bytes());
        let mut hex = String::with_capacity(32);
        for byte in &digest[..16] {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        format!("sid-{hex}.jsonl")
    }
}

pub(super) fn write_manifest_durable(
    path: &Path,
    schema_version: u32,
    min_reader_version: u32,
    active: Option<&str>,
) -> io::Result<()> {
    let manifest = SessionManifest {
        schema_version,
        min_reader_version,
        active: active.map(str::to_owned),
        sessions: Vec::new(),
    };
    let bytes = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    let _guard = MANIFEST_REPLACE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    atomic_write_durable(path, &bytes)
}

pub(super) fn ensure_anchor_healthy_or_init(
    root: &Path,
    active: Option<&str>,
) -> io::Result<()> {
    let manifest_path = SessionIndex::path(root);
    ensure_no_symlink_components(&manifest_path)?;
    match fs::symlink_metadata(windows_extended_path(&manifest_path)) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(io::Error::other(format!(
            "session manifest path '{}' is not a regular file",
            manifest_path.display()
        ))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            write_manifest_durable(
                &manifest_path,
                CURRENT_HISTORY_SCHEMA_VERSION,
                CURRENT_HISTORY_SCHEMA_VERSION,
                active,
            )
        }
        Err(err) => Err(err),
    }
}

pub(super) fn load_manifest(
    path: &Path,
) -> io::Result<Option<SessionManifest>> {
    ensure_no_symlink_components(path)?;
    let bytes = match fs::read(windows_extended_path(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => {
            log_storage_error("load session manifest", path, &error);
            return Err(error);
        }
    };
    let parsed: SessionManifest =
        serde_json::from_slice(&bytes).map_err(|error| {
            let io_err = io::Error::new(io::ErrorKind::InvalidData, error);
            log_storage_error("parse session manifest", path, &io_err);
            io_err
        })?;
    if parsed.min_reader_version > CURRENT_HISTORY_SCHEMA_VERSION {
        let io_err = io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "structured history requires reader version {} (supported <= {})",
                parsed.min_reader_version, CURRENT_HISTORY_SCHEMA_VERSION
            ),
        );
        log_storage_error(
            "check structured history schema version",
            path,
            &io_err,
        );
        return Err(io_err);
    }
    Ok(Some(parsed))
}

fn quarantine_path_as(path: &Path, backup_name: String) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_no_symlink_components(parent)?;
    }
    let backup = path.with_file_name(backup_name);
    fs::rename(windows_extended_path(path), windows_extended_path(&backup))
}

fn quarantine_path(path: &Path, stamp: u128) -> io::Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("session");
    quarantine_path_as(path, format!("{name}.corrupt-{stamp}.bak"))
}

fn is_quarantinable_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput
    )
}

fn quarantine_corrupt_jsonl_in_dir(dir: &Path, stamp: u128) -> io::Result<()> {
    ensure_no_symlink_components(dir)?;
    let entries = match fs::read_dir(windows_extended_path(dir)) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let meta = match fs::symlink_metadata(windows_extended_path(&path)) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let is_corrupt = meta.file_type().is_symlink()
            || !meta.is_file()
            || replay_session_log(&path)
                .err()
                .is_some_and(|ref err| is_quarantinable_error(err));
        if is_corrupt {
            quarantine_path(&path, stamp)?;
        }
    }
    Ok(())
}

/// Quarantines corrupt `manifest.json`, legacy `history.json`, and any corrupt
/// or symlinked `.jsonl` logs under `sessions/` and `sessions/archive/` while
/// preserving future-schema (`Unsupported`) and transient-I/O files untouched.
pub(super) fn quarantine_corrupt_storage(root: &Path) -> io::Result<()> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let manifest_path = SessionIndex::path(root);
    if fs::symlink_metadata(windows_extended_path(&manifest_path)).is_ok()
        && load_manifest(&manifest_path)
            .err()
            .is_some_and(|ref err| is_quarantinable_error(err))
    {
        quarantine_path_as(
            &manifest_path,
            format!("history.corrupt-{stamp}.json"),
        )?;
    }
    let legacy_path = SessionIndex::legacy_history_path(root);
    if fs::symlink_metadata(windows_extended_path(&legacy_path)).is_ok()
        && is_legacy_history_corrupt(&legacy_path)
    {
        quarantine_path_as(
            &legacy_path,
            format!("history.corrupt-{stamp}.legacy.json"),
        )?;
    }
    quarantine_corrupt_jsonl_in_dir(&SessionIndex::sessions_dir(root), stamp)?;
    quarantine_corrupt_jsonl_in_dir(&SessionIndex::archive_dir(root), stamp)?;
    Ok(())
}

pub(super) fn resolve_log_path(
    root: &Path,
    session_id: &str,
    archived: bool,
) -> PathBuf {
    if archived {
        return SessionIndex::archived_session_log_path(root, session_id);
    }
    let active_path = SessionIndex::session_log_path(root, session_id);
    if fs::symlink_metadata(windows_extended_path(&active_path)).is_ok() {
        return active_path;
    }
    let archived_path =
        SessionIndex::archived_session_log_path(root, session_id);
    if fs::symlink_metadata(windows_extended_path(&archived_path)).is_ok() {
        return archived_path;
    }
    active_path
}

pub(super) fn collect_session_log_paths(
    sessions_dir: &Path,
) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(windows_extended_path(sessions_dir)) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(err) => {
            log_storage_error("scan sessions dir", sessions_dir, &err);
            return Err(err);
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let meta = match fs::symlink_metadata(windows_extended_path(&path)) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        if meta.file_type().is_symlink() {
            let err = io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "refusing to read symlinked session log '{}'",
                    path.display()
                ),
            );
            log_storage_error("scan sessions dir", &path, &err);
            return Err(err);
        }
        if meta.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

pub(super) fn remove_file_if_present(
    path: &Path,
    operation: &'static str,
) -> io::Result<()> {
    ensure_no_symlink_components(path)?;
    match fs::remove_file(windows_extended_path(path)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => {
            log_storage_error(operation, path, &err);
            Err(err)
        }
    }
}

pub(super) fn move_log_file(
    source: &Path,
    dest: &Path,
) -> io::Result<Option<PathBuf>> {
    ensure_no_symlink_components(source)?;
    let source_os = windows_extended_path(source);
    match fs::symlink_metadata(&source_os) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "refusing to move symlinked session log '{}'",
                    source.display()
                ),
            ));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(io::Error::other(format!(
                "session log '{}' is not a regular file",
                source.display()
            )));
        }
        Ok(_) => {}
    }
    if let Some(parent) = dest.parent() {
        ensure_no_symlink_components(parent)?;
        fs::create_dir_all(windows_extended_path(parent))?;
    }
    ensure_no_symlink_components(dest)?;
    fs::rename(&source_os, windows_extended_path(dest))?;
    Ok(Some(dest.to_path_buf()))
}

fn check_log_reader_version(
    path: &Path,
    min_reader_version: u32,
) -> io::Result<()> {
    if min_reader_version > CURRENT_HISTORY_SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "session jsonl '{}' requires reader version {} (supported <= {})",
                path.display(),
                min_reader_version,
                CURRENT_HISTORY_SCHEMA_VERSION
            ),
        ));
    }
    Ok(())
}

pub(super) fn replay_session_log(
    path: &Path,
) -> io::Result<Option<SessionRecord>> {
    let report = SessionJsonlLog::new(path)
        .read_all_recovering_tail::<SessionLogEntry>()
        .map_err(map_store_error)?;
    let mut current: Option<SessionRecord> = None;
    for entry in report.records {
        match entry {
            SessionLogEntry::Snapshot {
                min_reader_version,
                record,
                ..
            } => {
                check_log_reader_version(path, min_reader_version)?;
                current = Some(*record);
            }
            SessionLogEntry::AppendMessage { message } => {
                if let Some(record) = current.as_mut()
                    && !record
                        .messages
                        .iter()
                        .any(|existing| existing.id == message.id)
                {
                    record.messages.push(*message);
                }
            }
            SessionLogEntry::AppendTelemetry { entries } => {
                if let Some(record) = current.as_mut() {
                    record.append_telemetry(entries);
                }
            }
            SessionLogEntry::MetadataPatch {
                min_reader_version,
                mut record,
                ..
            } => {
                check_log_reader_version(path, min_reader_version)?;
                if let Some(prev) = current.take() {
                    record.messages = prev.messages;
                    record.telemetry = prev.telemetry;
                }
                current = Some(*record);
            }
        }
    }
    Ok(current)
}

pub(super) fn write_snapshot_file(
    path: &Path,
    schema_version: u32,
    min_reader_version: u32,
    record: &SessionRecord,
) -> io::Result<()> {
    let entry = SessionLogEntry::Snapshot {
        schema_version,
        min_reader_version,
        record: Box::new(record.clone()),
    };
    let mut encoded = serde_json::to_vec(&entry).map_err(io::Error::other)?;
    encoded.push(b'\n');
    atomic_write_durable(path, &encoded)
}

#[cfg(test)]
mod tests {
    use super::safe_session_filename;

    #[test]
    fn safe_session_filename_hashes_reserved_windows_devices_including_conin_conout()
     {
        assert_eq!(safe_session_filename("session-1"), "session-1.jsonl");
        for reserved in ["con", "nul", "conin$", "conout$", "CONIN$", "com1.a"]
        {
            let name = safe_session_filename(reserved);
            assert!(
                name.starts_with("sid-")
                    && std::path::Path::new(&name)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl")),
                "expected hashed filename for `{reserved}`, got `{name}`"
            );
        }
    }
}
