//! Per-session append-only `.jsonl` storage, manifest anchor, and archive GC.
//!
//! Wires Wave 0 [`flowy_agent_store::SessionJsonlLog`] so single-session writes
//! touch only `sessions/<session_id>.jsonl` in O(1) time instead of rewriting a
//! monolithic `sessions/history.json`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use flowy_agent_store::SessionJsonlLog;
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components,
};
use serde::{Deserialize, Serialize};

use super::legacy_migration::{
    migrate_inline_manifest_sessions, migrate_legacy_history_if_present,
};
use super::manifest_store::{
    ensure_anchor_healthy_or_init, load_manifest, log_storage_error,
    map_store_error, safe_session_filename, write_manifest_durable,
};
use super::state_types::SessionRecord;
use crate::invocation_telemetry::InvocationTelemetryRecord;
use crate::types::Message;

/// Current on-disk schema version written to session manifests and `.jsonl` logs.
pub const CURRENT_HISTORY_SCHEMA_VERSION: u32 = 1;

/// Default retention window (in days) for archived `.jsonl` files under
/// `sessions/archive/` before GC deletes them.
pub const DEFAULT_ARCHIVE_RETENTION_DAYS: u64 = 30;

const fn default_history_schema_version() -> u32 {
    CURRENT_HISTORY_SCHEMA_VERSION
}

/// One append-only JSONL event persisted inside `sessions/<session_id>.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SessionLogEntry {
    Snapshot {
        #[serde(default = "default_history_schema_version")]
        schema_version: u32,
        #[serde(default = "default_history_schema_version")]
        min_reader_version: u32,
        record: Box<SessionRecord>,
    },
    AppendMessage {
        message: Box<Message>,
    },
    AppendTelemetry {
        entries: Vec<InvocationTelemetryRecord>,
    },
    Tombstone {
        session_id: String,
        deleted_at_ms: u64,
    },
}

/// In-memory session index backed on disk by `sessions/manifest.json` plus
/// independent append-only `sessions/<session_id>.jsonl` logs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionIndex {
    #[serde(default = "default_history_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_history_schema_version")]
    pub min_reader_version: u32,
    #[serde(default)]
    pub active: Option<String>,
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
}

impl Default for SessionIndex {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_HISTORY_SCHEMA_VERSION,
            min_reader_version: CURRENT_HISTORY_SCHEMA_VERSION,
            active: None,
            sessions: Vec::new(),
        }
    }
}

fn append_log_entry(
    root: &Path,
    active: Option<&str>,
    session_id: &str,
    operation: &'static str,
    entry: &SessionLogEntry,
) -> io::Result<()> {
    let log_path = SessionIndex::session_log_path(root, session_id);
    let result = (|| -> io::Result<()> {
        ensure_anchor_healthy_or_init(root, active)?;
        SessionJsonlLog::new(&log_path)
            .append_record(entry)
            .map_err(map_store_error)
    })();
    if let Err(error) = &result {
        log_storage_error(operation, &log_path, error);
    }
    result
}

fn replay_session_log(path: &Path) -> io::Result<Option<SessionRecord>> {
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
            SessionLogEntry::Tombstone { .. } => current = None,
        }
    }
    Ok(current)
}

fn collect_session_log_paths(sessions_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(sessions_dir) {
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
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        if !meta.file_type().is_symlink()
            && meta.is_file()
            && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
        {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

impl SessionIndex {
    /// Authoritative session store manifest anchor (`sessions/manifest.json`).
    #[must_use]
    pub fn path(root: &Path) -> PathBuf {
        Self::sessions_dir(root).join("manifest.json")
    }

    /// Legacy monolithic history path (`sessions/history.json`), read once for
    /// one-time migration and never dual-written.
    #[must_use]
    pub fn legacy_history_path(root: &Path) -> PathBuf {
        Self::sessions_dir(root).join("history.json")
    }

    #[must_use]
    pub fn sessions_dir(root: &Path) -> PathBuf {
        root.join("sessions")
    }

    #[must_use]
    pub fn archive_dir(root: &Path) -> PathBuf {
        Self::sessions_dir(root).join("archive")
    }

    /// Path of the append-only `.jsonl` log for a single session.
    #[must_use]
    pub fn session_log_path(root: &Path, session_id: &str) -> PathBuf {
        Self::sessions_dir(root).join(safe_session_filename(session_id))
    }

    /// Loads all persisted sessions from per-session `.jsonl` logs, running
    /// one-time read-only migration if legacy `sessions/history.json` exists.
    pub fn load(root: &Path) -> io::Result<Self> {
        migrate_legacy_history_if_present(root)?;
        let manifest_path = Self::path(root);
        let manifest = load_manifest(&manifest_path)?;
        if let Some(m) = manifest.as_ref() {
            migrate_inline_manifest_sessions(root, &manifest_path, m)?;
        }

        let mut by_id: BTreeMap<String, SessionRecord> = BTreeMap::new();
        for path in collect_session_log_paths(&Self::sessions_dir(root))? {
            match replay_session_log(&path) {
                Ok(Some(record)) => {
                    by_id.insert(record.id.clone(), record);
                }
                Ok(None) => {}
                Err(error) => {
                    log_storage_error("load session jsonl", &path, &error);
                    return Err(error);
                }
            }
        }

        let mut sessions: Vec<SessionRecord> = by_id.into_values().collect();
        sessions.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        let (schema_version, min_reader_version, active) = match manifest {
            Some(m) => (m.schema_version, m.min_reader_version, m.active),
            None => (
                CURRENT_HISTORY_SCHEMA_VERSION,
                CURRENT_HISTORY_SCHEMA_VERSION,
                None,
            ),
        };
        Ok(Self {
            schema_version,
            min_reader_version,
            active,
            sessions,
        })
    }

    /// Persists the full index snapshot (manifest + each session's `.jsonl`).
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let manifest_path = Self::path(root);
        let result = (|| -> io::Result<()> {
            write_manifest_durable(
                &manifest_path,
                self.schema_version,
                self.min_reader_version,
                self.active.as_deref(),
            )?;
            let mut keep_files = HashSet::with_capacity(self.sessions.len());
            for record in &self.sessions {
                let file_name = safe_session_filename(&record.id);
                let log_path = Self::sessions_dir(root).join(&file_name);
                let entry = SessionLogEntry::Snapshot {
                    schema_version: self.schema_version,
                    min_reader_version: self.min_reader_version,
                    record: Box::new(record.clone()),
                };
                let mut encoded =
                    serde_json::to_vec(&entry).map_err(io::Error::other)?;
                encoded.push(b'\n');
                atomic_write_durable(&log_path, &encoded)?;
                keep_files.insert(file_name);
            }
            for path in collect_session_log_paths(&Self::sessions_dir(root))? {
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && !keep_files.contains(name)
                {
                    let _ = fs::remove_file(&path);
                }
            }
            Ok(())
        })();
        if let Err(error) = &result {
            log_storage_error("save structured history", &manifest_path, error);
        }
        result
    }

    /// O(1) per-session append of a [`SessionRecord`] snapshot onto
    /// `sessions/<session_id>.jsonl` without touching sibling sessions.
    pub fn append_session_snapshot(
        root: &Path,
        active: Option<&str>,
        record: &SessionRecord,
    ) -> io::Result<()> {
        append_log_entry(
            root,
            active,
            &record.id,
            "append session snapshot",
            &SessionLogEntry::Snapshot {
                schema_version: CURRENT_HISTORY_SCHEMA_VERSION,
                min_reader_version: CURRENT_HISTORY_SCHEMA_VERSION,
                record: Box::new(record.clone()),
            },
        )
    }

    /// O(1) append of a single [`Message`] onto `sessions/<session_id>.jsonl`.
    pub fn append_session_message(
        root: &Path,
        session_id: &str,
        message: &Message,
    ) -> io::Result<()> {
        append_log_entry(
            root,
            None,
            session_id,
            "append session message",
            &SessionLogEntry::AppendMessage {
                message: Box::new(message.clone()),
            },
        )
    }

    /// O(1) append of invocation telemetry entries onto `sessions/<session_id>.jsonl`.
    pub fn append_session_telemetry(
        root: &Path,
        session_id: &str,
        entries: Vec<InvocationTelemetryRecord>,
    ) -> io::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        append_log_entry(
            root,
            None,
            session_id,
            "append session telemetry",
            &SessionLogEntry::AppendTelemetry { entries },
        )
    }

    /// Persists only the tiny `sessions/manifest.json` (`active` & schema version).
    pub fn save_manifest(
        root: &Path,
        schema_version: u32,
        min_reader_version: u32,
        active: Option<&str>,
    ) -> io::Result<()> {
        let path = Self::path(root);
        let result = write_manifest_durable(
            &path,
            schema_version,
            min_reader_version,
            active,
        );
        if let Err(error) = &result {
            log_storage_error("save session manifest", &path, error);
        }
        result
    }

    /// Persists session deletion by updating `manifest.json` first (fail-closed)
    /// and then removing `sessions/<session_id>.jsonl`.
    pub fn remove_session_log(
        root: &Path,
        session_id: &str,
        active: Option<&str>,
    ) -> io::Result<()> {
        Self::save_manifest(
            root,
            CURRENT_HISTORY_SCHEMA_VERSION,
            CURRENT_HISTORY_SCHEMA_VERSION,
            active,
        )?;
        let log_path = Self::session_log_path(root, session_id);
        ensure_no_symlink_components(&log_path)?;
        match fs::remove_file(&log_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => {
                log_storage_error("remove session jsonl", &log_path, &err);
                Err(err)
            }
        }
    }

    /// Moves `sessions/<session_id>.jsonl` into `sessions/archive/<session_id>.jsonl`.
    pub fn archive_session_log(
        root: &Path,
        session_id: &str,
    ) -> io::Result<Option<PathBuf>> {
        let source = Self::session_log_path(root, session_id);
        ensure_no_symlink_components(&source)?;
        if !source.exists() {
            return Ok(None);
        }
        let archive_dir = Self::archive_dir(root);
        ensure_no_symlink_components(&archive_dir)?;
        fs::create_dir_all(&archive_dir)?;
        let dest = archive_dir.join(safe_session_filename(session_id));
        ensure_no_symlink_components(&dest)?;
        fs::rename(&source, &dest)?;
        Ok(Some(dest))
    }

    /// Deletes archived `.jsonl` files under `sessions/archive/` older than
    /// `max_age` relative to `now`, delegating to Wave 0 [`SessionJsonlLog`].
    pub fn prune_archived_older_than(
        root: &Path,
        max_age: Duration,
        now: SystemTime,
    ) -> io::Result<usize> {
        let archive_dir = Self::archive_dir(root);
        SessionJsonlLog::prune_archived_older_than(&archive_dir, max_age, now)
            .map_err(map_store_error)
    }

    pub fn upsert(&mut self, record: SessionRecord) {
        if let Some(slot) =
            self.sessions.iter_mut().find(|row| row.id == record.id)
        {
            *slot = record;
        } else {
            self.sessions.push(record);
        }
        self.sessions
            .sort_by_key(|row| std::cmp::Reverse(row.updated_at));
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&SessionRecord> {
        self.sessions.iter().find(|row| row.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut SessionRecord> {
        self.sessions.iter_mut().find(|row| row.id == id)
    }

    pub fn remove(&mut self, id: &str) -> Option<SessionRecord> {
        let index = self.sessions.iter().position(|row| row.id == id)?;
        let record = self.sessions.remove(index);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        Some(record)
    }
}
