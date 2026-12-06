use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::projection::{ChatLine, TurnStatus};
use flowy_agent_core::{
    SessionOrigin, SessionRole, SessionWorkspace, WorkAccessMode,
};

/// An external local workspace attached to a chat session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWorkspace {
    #[serde(default)]
    pub project_id: String,
    pub root: PathBuf,
}

impl AgentWorkspace {
    /// Construct a session-attached workspace bound directly to `root`
    /// without requiring a legacy named project identifier.
    #[must_use]
    pub const fn for_root(root: PathBuf) -> Self {
        Self {
            project_id: String::new(),
            root,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
    #[serde(default)]
    pub lines: Vec<ChatLine>,
    #[serde(default)]
    pub status: TurnStatus,
    #[serde(default)]
    pub titled: bool,
    #[serde(default)]
    pub workspace: Option<AgentWorkspace>,
    #[serde(default)]
    pub origin: SessionOrigin,
    #[serde(default)]
    pub session_workspace: Option<SessionWorkspace>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "SessionRole::is_default")]
    pub role: SessionRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "WorkAccessMode::is_default")]
    pub access_mode: WorkAccessMode,
    /// Maps canonical projected card keys (`verify:...` / `artifact:...`) to
    /// the Worker dispatch `receipt_id` that produced each card.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub card_receipts: BTreeMap<String, String>,
    /// Dispatch `receipt_id` for the currently active (or latest) Worker turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_dispatch_receipt_id: Option<String>,
}

/// Current on-disk schema version written to `sessions/index.json`.
pub const CURRENT_INDEX_SCHEMA_VERSION: u32 = 1;

const fn default_index_schema_version() -> u32 {
    CURRENT_INDEX_SCHEMA_VERSION
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionIndex {
    #[serde(default = "default_index_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_index_schema_version")]
    pub min_reader_version: u32,
    pub active: Option<String>,
    pub sessions: Vec<SessionRecord>,
}

impl Default for SessionIndex {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_INDEX_SCHEMA_VERSION,
            min_reader_version: CURRENT_INDEX_SCHEMA_VERSION,
            active: None,
            sessions: Vec::new(),
        }
    }
}

impl SessionIndex {
    #[must_use]
    pub fn path(root: &Path) -> PathBuf {
        root.join("sessions").join("index.json")
    }

    pub fn load(root: &Path) -> io::Result<Self> {
        let path = Self::path(root);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                log_storage_error("load session index", &path, &error);
                return Err(error);
            }
        };
        let index: Self = serde_json::from_slice(&bytes).map_err(|error| {
            let error = io::Error::new(io::ErrorKind::InvalidData, error);
            log_storage_error("parse session index", &path, &error);
            error
        })?;
        if index.min_reader_version > CURRENT_INDEX_SCHEMA_VERSION {
            let error = io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "session index requires reader version {} (supported <= {})",
                    index.min_reader_version, CURRENT_INDEX_SCHEMA_VERSION
                ),
            );
            log_storage_error(
                "check session index schema version",
                &path,
                &error,
            );
            return Err(error);
        }
        Ok(index)
    }

    pub fn save(&self, root: &Path) -> io::Result<()> {
        let path = Self::path(root);
        let result = save_json(&path, self);
        if let Err(error) = &result {
            log_storage_error("save session index", &path, error);
        }
        result
    }
}

/// Check the projected session index with the same decoder used during boot.
pub fn validate_session_index(root: &Path) -> io::Result<()> {
    SessionIndex::load(root).map(drop)
}

fn log_storage_error(operation: &'static str, path: &Path, error: &io::Error) {
    tracing::error!(
        target: "flowy.storage",
        operation,
        path = %path.display(),
        kind = ?error.kind(),
        error = %error,
        "storage operation failed"
    );
}

pub fn save_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    static REPLACE: Mutex<()> = Mutex::new(());
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::create_dir_all(dir).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("create {}: {error}", dir.display()),
        )
    })?;
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    let (tmp, mut file) = loop {
        let number = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let tmp =
            dir.join(format!(".flowy.{}.{}.tmp", std::process::id(), number));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(file) => break (tmp, file),
            Err(error) => {
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
    };
    let result = (|| {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        // Windows can deny two simultaneous replacements of the same file.
        let _replace = REPLACE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fs::rename(&tmp, path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("replace {}: {error}", path.display()),
            )
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn concurrent_saves_do_not_share_temporary_files() {
        let root = std::env::temp_dir().join(format!(
            "flowy-index-concurrent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        const WRITERS: usize = 8;
        let barrier = Arc::new(Barrier::new(WRITERS));
        let writers: Vec<_> = (0..WRITERS)
            .map(|id| {
                let root = root.clone();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    let index = SessionIndex {
                        active: Some(format!("writer-{id}")),
                        sessions: Vec::new(),
                        ..SessionIndex::default()
                    };
                    barrier.wait();
                    index.save(&root)
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap().unwrap();
        }
        let saved = SessionIndex::load(&root).unwrap();
        assert!(saved.active.unwrap().starts_with("writer-"));
        assert!(
            fs::read_dir(root.join("sessions"))
                .unwrap()
                .all(|entry| entry.unwrap().file_name() == "index.json")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_sessions_without_workspace_remain_unassigned() {
        let json = br#"{
            "active": "s-legacy",
            "sessions": [{
                "id": "s-legacy",
                "title": "old session",
                "updated_at": 1,
                "lines": [],
                "titled": false
            }]
        }"#;
        let index: SessionIndex = serde_json::from_slice(json).unwrap();
        assert!(index.sessions[0].workspace.is_none());
    }

    #[test]
    fn workspace_roundtrips_with_session_index() {
        let root = std::env::temp_dir().join(format!(
            "flowy-index-workspace-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let workspace = AgentWorkspace {
            project_id: "project-1".into(),
            root: root.join("project-root"),
        };
        SessionIndex {
            active: Some("s-1".into()),
            sessions: vec![SessionRecord {
                id: "s-1".into(),
                title: "task".into(),
                updated_at: 1,
                lines: Vec::new(),
                status: TurnStatus::Idle,
                titled: false,
                workspace: Some(workspace.clone()),
                origin: SessionOrigin::default(),
                session_workspace: None,
                pinned: true,
                archived: false,
                ..SessionRecord::default()
            }],
            ..SessionIndex::default()
        }
        .save(&root)
        .unwrap();

        let loaded = SessionIndex::load(&root).unwrap();
        assert_eq!(loaded.schema_version, CURRENT_INDEX_SCHEMA_VERSION);
        assert_eq!(loaded.min_reader_version, CURRENT_INDEX_SCHEMA_VERSION);
        assert_eq!(loaded.sessions[0].workspace.as_ref(), Some(&workspace));
        assert!(loaded.sessions[0].pinned);
        assert!(!loaded.sessions[0].archived);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn index_schema_version_defaults_on_legacy_and_rejects_future_reader() {
        let fresh = SessionIndex::default();
        assert_eq!(fresh.schema_version, CURRENT_INDEX_SCHEMA_VERSION);
        assert_eq!(fresh.min_reader_version, CURRENT_INDEX_SCHEMA_VERSION);

        let root = std::env::temp_dir().join(format!(
            "flowy-index-schema-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = SessionIndex::path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();

        fs::write(&path, br#"{"active":null,"sessions":[]}"#).unwrap();
        let legacy = SessionIndex::load(&root).unwrap();
        assert_eq!(legacy.schema_version, CURRENT_INDEX_SCHEMA_VERSION);
        assert_eq!(legacy.min_reader_version, CURRENT_INDEX_SCHEMA_VERSION);

        let future = br#"{"schema_version":99,"min_reader_version":99,"active":null,"sessions":[]}"#;
        fs::write(&path, future).unwrap();
        let err = SessionIndex::load(&root).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert_eq!(fs::read(&path).unwrap(), future);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_writes_compact_index_and_loads_pretty_identically() {
        struct ScratchDir(PathBuf);
        impl Drop for ScratchDir {
            fn drop(&mut self) {
                if self.0.exists() {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = ScratchDir(std::env::temp_dir().join(format!(
            "flowy-index-compact-{}-{}-{seq}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        let mut card_receipts = BTreeMap::new();
        card_receipts.insert("artifact:a-1".into(), "rcpt-1".into());
        let index = SessionIndex {
            active: Some("s-compact".into()),
            sessions: vec![SessionRecord {
                id: "s-compact".into(),
                title: "Compact UI Index".into(),
                updated_at: 42,
                lines: vec![
                    ChatLine::User {
                        text: "hello\nworld".into(),
                        message_id: Some("m-1".into()),
                        submission: None,
                    },
                    ChatLine::Assistant {
                        text: "done".into(),
                        message_id: Some("m-2".into()),
                    },
                ],
                status: TurnStatus::Completed,
                titled: true,
                workspace: Some(AgentWorkspace {
                    project_id: "proj-1".into(),
                    root: root.0.join("ws"),
                }),
                origin: SessionOrigin::Home,
                session_workspace: None,
                pinned: true,
                archived: false,
                card_receipts,
                ..SessionRecord::default()
            }],
            ..SessionIndex::default()
        };

        index.save(&root.0).unwrap();
        let path = SessionIndex::path(&root.0);
        let on_disk = fs::read(&path).unwrap();
        let expected_compact = serde_json::to_vec(&index).unwrap();
        let pretty_bytes = serde_json::to_vec_pretty(&index).unwrap();
        assert!(
            !on_disk.contains(&b'\n'),
            "compact index.json must not contain formatting newlines"
        );
        assert_eq!(on_disk, expected_compact);
        assert!(on_disk.len() < pretty_bytes.len());

        let loaded_compact = SessionIndex::load(&root.0).unwrap();
        fs::write(&path, &pretty_bytes).unwrap();
        let loaded_pretty = SessionIndex::load(&root.0).unwrap();

        assert_eq!(loaded_compact.schema_version, CURRENT_INDEX_SCHEMA_VERSION);
        assert_eq!(
            serde_json::to_value(&loaded_compact).unwrap(),
            serde_json::to_value(&loaded_pretty).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&loaded_compact).unwrap(),
            serde_json::to_value(&index).unwrap()
        );
    }
}
