//! Per-session append-only `.jsonl` storage, manifest anchor, and archive GC.
//!
//! Wires Wave 0 [`flowy_agent_store::SessionJsonlLog`] so single-session writes
//! touch only `sessions/<session_id>.jsonl` in O(1) time instead of rewriting a
//! monolithic `sessions/history.json`.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use flowy_agent_store::SessionJsonlLog;
use serde::{Deserialize, Serialize};

use super::legacy_migration::{
    migrate_inline_manifest_sessions, migrate_legacy_history_if_present,
};
use super::manifest_store::{
    collect_session_log_paths, ensure_anchor_healthy_or_init, load_manifest,
    log_storage_error, map_store_error, move_log_file,
    quarantine_corrupt_storage, remove_file_if_present, replay_session_log,
    resolve_log_path, safe_session_filename, write_manifest_durable,
    write_snapshot_file,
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
    MetadataPatch {
        #[serde(default = "default_history_schema_version")]
        schema_version: u32,
        #[serde(default = "default_history_schema_version")]
        min_reader_version: u32,
        record: Box<SessionRecord>,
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
    let log_path = resolve_log_path(root, session_id, false);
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

    /// Path of the append-only `.jsonl` log for an active session.
    #[must_use]
    pub fn session_log_path(root: &Path, session_id: &str) -> PathBuf {
        Self::sessions_dir(root).join(safe_session_filename(session_id))
    }

    /// Path of the archived `.jsonl` log under `sessions/archive/`.
    #[must_use]
    pub fn archived_session_log_path(root: &Path, session_id: &str) -> PathBuf {
        Self::archive_dir(root).join(safe_session_filename(session_id))
    }

    /// Quarantines corrupt `manifest.json`, legacy `history.json`, and corrupt
    /// or symlinked `.jsonl` files under `sessions/` and `sessions/archive/`.
    pub fn quarantine_corrupt_storage(root: &Path) -> io::Result<()> {
        quarantine_corrupt_storage(root)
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
        let mut all_paths =
            collect_session_log_paths(&Self::sessions_dir(root))?;
        all_paths.extend(collect_session_log_paths(&Self::archive_dir(root))?);
        for path in all_paths {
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
            let mut keep_active = HashSet::new();
            let mut keep_archived = HashSet::new();
            for record in &self.sessions {
                let file_name = safe_session_filename(&record.id);
                let log_path = if record.archived {
                    keep_archived.insert(file_name.clone());
                    Self::archive_dir(root).join(&file_name)
                } else {
                    keep_active.insert(file_name.clone());
                    Self::sessions_dir(root).join(&file_name)
                };
                write_snapshot_file(
                    &log_path,
                    self.schema_version,
                    self.min_reader_version,
                    record,
                )?;
            }
            for (dir, keep, op) in [
                (
                    Self::sessions_dir(root),
                    &keep_active,
                    "remove stale session jsonl",
                ),
                (
                    Self::archive_dir(root),
                    &keep_archived,
                    "remove stale archived session jsonl",
                ),
            ] {
                for path in collect_session_log_paths(&dir)? {
                    if let Some(name) =
                        path.file_name().and_then(|n| n.to_str())
                        && !keep.contains(name)
                    {
                        remove_file_if_present(&path, op)?;
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = &result {
            log_storage_error("save structured history", &manifest_path, error);
        }
        result
    }

    /// O(1) incremental delta append writing ONLY new messages, new telemetry,
    /// and a stripped metadata-only [`SessionLogEntry::MetadataPatch`].
    pub fn append_session_delta(
        root: &Path,
        active: Option<&str>,
        archived: bool,
        session_id: &str,
        new_messages: &[Message],
        new_telemetry: &[InvocationTelemetryRecord],
        metadata_record: &SessionRecord,
    ) -> io::Result<()> {
        let log_path = resolve_log_path(root, session_id, archived);
        let result = (|| -> io::Result<()> {
            ensure_anchor_healthy_or_init(root, active)?;
            let log = SessionJsonlLog::new(&log_path);
            for message in new_messages {
                log.append_record(&SessionLogEntry::AppendMessage {
                    message: Box::new(message.clone()),
                })
                .map_err(map_store_error)?;
            }
            if !new_telemetry.is_empty() {
                log.append_record(&SessionLogEntry::AppendTelemetry {
                    entries: new_telemetry.to_vec(),
                })
                .map_err(map_store_error)?;
            }
            log.append_record(&SessionLogEntry::MetadataPatch {
                schema_version: CURRENT_HISTORY_SCHEMA_VERSION,
                min_reader_version: CURRENT_HISTORY_SCHEMA_VERSION,
                record: Box::new(metadata_record.clone()),
            })
            .map_err(map_store_error)?;
            Ok(())
        })();
        if let Err(error) = &result {
            log_storage_error("append session delta", &log_path, error);
        }
        result
    }

    /// Atomically compacts a single session's `.jsonl` log into one durable
    /// [`SessionLogEntry::Snapshot`] via `atomic_write_durable`.
    pub fn compact_session_snapshot(
        root: &Path,
        active: Option<&str>,
        record: &SessionRecord,
    ) -> io::Result<()> {
        let log_path = resolve_log_path(root, &record.id, record.archived);
        let result = (|| -> io::Result<()> {
            ensure_anchor_healthy_or_init(root, active)?;
            write_snapshot_file(
                &log_path,
                CURRENT_HISTORY_SCHEMA_VERSION,
                CURRENT_HISTORY_SCHEMA_VERSION,
                record,
            )
        })();
        if let Err(error) = &result {
            log_storage_error("compact session snapshot", &log_path, error);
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
    /// and then removing `sessions/<session_id>.jsonl` and any archived copy.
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
        remove_file_if_present(
            &Self::session_log_path(root, session_id),
            "remove session jsonl",
        )?;
        remove_file_if_present(
            &Self::archived_session_log_path(root, session_id),
            "remove archived session jsonl",
        )
    }

    /// Moves `sessions/<session_id>.jsonl` into `sessions/archive/<session_id>.jsonl`.
    pub fn archive_session_log(
        root: &Path,
        session_id: &str,
    ) -> io::Result<Option<PathBuf>> {
        move_log_file(
            &Self::session_log_path(root, session_id),
            &Self::archived_session_log_path(root, session_id),
        )
    }

    /// Restores `sessions/archive/<session_id>.jsonl` back into `sessions/<session_id>.jsonl`.
    pub fn unarchive_session_log(
        root: &Path,
        session_id: &str,
    ) -> io::Result<Option<PathBuf>> {
        move_log_file(
            &Self::archived_session_log_path(root, session_id),
            &Self::session_log_path(root, session_id),
        )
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

#[cfg(test)]
mod tests {
    use super::{SessionIndex, SessionRecord};

    #[test]
    fn last_route_key_persists_across_snapshot_metadata_patch_and_reload() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-core-last-route-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let key_a = "v1:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let key_b = "v1:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

        let mut index = SessionIndex::default();
        let mut rec = SessionRecord {
            id: "sess-route-1".to_owned(),
            title: "Route Check".to_owned(),
            updated_at: 100,
            last_route_key: Some(key_a.to_owned()),
            ..SessionRecord::default()
        };
        index.upsert(rec.clone());
        index.save(&root).expect("save snapshot");

        // Reload snapshot verifies persisted `last_route_key`.
        let loaded = SessionIndex::load(&root).expect("load snapshot");
        assert_eq!(
            loaded
                .get("sess-route-1")
                .and_then(|r| r.last_route_key.as_deref()),
            Some(key_a)
        );

        // Incremental O(1) MetadataPatch updates `last_route_key` without rewriting snapshot.
        rec.last_route_key = Some(key_b.to_owned());
        SessionIndex::append_session_delta(
            &root,
            Some("sess-route-1"),
            false,
            "sess-route-1",
            &[],
            &[],
            &rec,
        )
        .expect("append metadata patch");

        let reloaded = SessionIndex::load(&root).expect("reload after patch");
        assert_eq!(
            reloaded
                .get("sess-route-1")
                .and_then(|r| r.last_route_key.as_deref()),
            Some(key_b),
            "JSONL replay of MetadataPatch must preserve updated last_route_key"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn matter_id_persists_across_snapshot_metadata_patch_and_reload() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-core-matter-id-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let mut index = SessionIndex::default();
        let mut rec = SessionRecord {
            id: "sess-matter-1".to_owned(),
            title: "Matter Check".to_owned(),
            updated_at: 100,
            matter_id: Some("sub-matter-a".to_owned()),
            ..SessionRecord::default()
        };
        index.upsert(rec.clone());
        index.save(&root).expect("save snapshot");

        let loaded = SessionIndex::load(&root).expect("load snapshot");
        assert_eq!(
            loaded
                .get("sess-matter-1")
                .and_then(|r| r.matter_id.as_deref()),
            Some("sub-matter-a")
        );

        rec.matter_id = Some("sub-matter-b".to_owned());
        SessionIndex::append_session_delta(
            &root,
            Some("sess-matter-1"),
            false,
            "sess-matter-1",
            &[],
            &[],
            &rec,
        )
        .expect("append update metadata patch");
        let reloaded = SessionIndex::load(&root).expect("reload updated");
        assert_eq!(
            reloaded
                .get("sess-matter-1")
                .and_then(|r| r.matter_id.as_deref()),
            Some("sub-matter-b")
        );

        rec.matter_id = None;
        SessionIndex::append_session_delta(
            &root,
            Some("sess-matter-1"),
            false,
            "sess-matter-1",
            &[],
            &[],
            &rec,
        )
        .expect("append clear metadata patch");
        let cleared = SessionIndex::load(&root).expect("reload cleared");
        assert_eq!(
            cleared
                .get("sess-matter-1")
                .and_then(|r| r.matter_id.as_deref()),
            None,
            "clearing matter_id via MetadataPatch must survive replay"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
