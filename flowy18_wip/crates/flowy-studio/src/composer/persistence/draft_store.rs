//! Persistent composer drafts (`composer_drafts.json`) with symlink/reparse
//! fail-closed safety, atomic writes, corrupt recovery, and separate Home vs
//! Chat restore policies.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_ui::{InlineToken, InputContent};
use serde::{Deserialize, Serialize};

use crate::composer::input::inline_tokens::{
    ComposerTokenCatalog, ComposerTokenMetadata,
};
use crate::quote::ActiveQuote;

const FORMAT: &str = "flowy.composer_drafts";
const VERSION: u32 = 1;
const FILE_NAME: &str = "composer_drafts.json";

/// Debounce delay (milliseconds) before flushing draft edits to disk.
pub const DRAFT_SAVE_DEBOUNCE_MS: u64 = 300;
/// Key used for the Home Fresh Desk draft snapshot.
pub const HOME_DRAFT_KEY: &str = "__home__";

/// Outcome reported when loading `composer_drafts.json` at startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftLoadStatus {
    Loaded,
    NotFound,
    CorruptRecovered,
    RejectedUnsafePath,
}

/// Serialized inline token span stored inside a [`ComposerDraftSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftTokenRecord {
    pub range_start: usize,
    pub range_end: usize,
    pub token_id: String,
    pub canonical_text: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ComposerTokenMetadata>,
}

/// Serialized attachment tray item stored inside a [`ComposerDraftSnapshot`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftAttachmentRecord {
    pub path: PathBuf,
    pub mime: String,
    pub display_name: String,
    pub byte_len: u64,
    #[serde(default)]
    pub staged: bool,
}

/// Durable snapshot of one conversation's (or Home's) in-progress draft.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerDraftSnapshot {
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tokens: Vec<DraftTokenRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_quote: Option<ActiveQuote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<DraftAttachmentRecord>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

impl ComposerDraftSnapshot {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.tokens.is_empty()
            && self.active_quote.is_none()
            && self.attachments.is_empty()
    }

    /// Captures a serializable draft including attachment metadata.
    #[must_use]
    pub fn from_parts(
        content: &InputContent,
        catalog: &ComposerTokenCatalog,
        active_quote: Option<ActiveQuote>,
        attachments: Vec<DraftAttachmentRecord>,
    ) -> Self {
        let tokens = content
            .tokens()
            .iter()
            .map(|span| {
                let id = span.token().id().to_string();
                let range = span.range();
                DraftTokenRecord {
                    range_start: range.start,
                    range_end: range.end,
                    canonical_text: span.token().text().to_string(),
                    label: span.token().label().to_string(),
                    metadata: catalog.get(&id).cloned(),
                    token_id: id,
                }
            })
            .collect();
        Self {
            text: content.text().to_string(),
            tokens,
            active_quote,
            attachments,
            updated_at_ms: now_ms(),
        }
    }

    /// Reconstructs [`InputContent`] and restores token metadata into
    /// `catalog`, safely discarding any malformed/out-of-bounds token spans.
    #[must_use]
    pub fn restore_into_content(
        &self,
        catalog: &mut ComposerTokenCatalog,
    ) -> InputContent {
        let mut content = InputContent::new(self.text.clone());
        let mut sorted = self.tokens.clone();
        sorted.sort_by_key(|rec| rec.range_start);

        let mut last_end = 0_usize;
        for record in sorted {
            if record.range_start < last_end
                || record.range_start >= record.range_end
                || record.range_end > self.text.len()
                || !self.text.is_char_boundary(record.range_start)
                || !self.text.is_char_boundary(record.range_end)
            {
                continue;
            }
            let slice = &self.text[record.range_start..record.range_end];
            if slice != record.canonical_text {
                continue;
            }
            let token = InlineToken::new(
                record.token_id.clone(),
                record.canonical_text.clone(),
            )
            .with_label(record.label.clone());
            if let Ok(next) = content
                .clone()
                .with_token(record.range_start..record.range_end, token)
            {
                content = next;
                last_end = record.range_end;
                if let Some(meta) = record.metadata {
                    catalog.register(record.token_id, meta);
                }
            }
        }
        content
    }
}

#[derive(Serialize, Deserialize)]
struct DraftStoreFile {
    format: String,
    version: u32,
    #[serde(default)]
    drafts: HashMap<String, ComposerDraftSnapshot>,
}

/// Disk-backed composer draft store persisted at `<store_root>/composer_drafts.json`.
#[derive(Clone, Debug)]
pub struct ComposerDraftStore {
    root: Option<PathBuf>,
    entries: HashMap<String, ComposerDraftSnapshot>,
}

impl Default for ComposerDraftStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl ComposerDraftStore {
    /// Creates an in-memory store (used in headless composer unit tests).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            root: None,
            entries: HashMap::new(),
        }
    }

    #[must_use]
    pub fn file_path(root: &Path) -> PathBuf {
        root.join(FILE_NAME)
    }

    /// Loads `composer_drafts.json` safely, validating ancestor directories
    /// top-down, rejecting symlinks / NTFS reparse points, opening via
    /// `open_safe_local_regular_file`, and recovering cleanly from corrupt JSON.
    #[must_use]
    pub fn load(root: &Path) -> (Self, DraftLoadStatus) {
        let Some(safe_root) = validate_storage_root(root) else {
            tracing::warn!(
                target: "flowy.composer",
                root = %root.display(),
                "rejected unsafe symlink or reparse root while loading composer drafts"
            );
            return (
                Self {
                    root: Some(root.to_path_buf()),
                    entries: HashMap::new(),
                },
                DraftLoadStatus::RejectedUnsafePath,
            );
        };
        let path = Self::file_path(&safe_root);
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return (
                    Self {
                        root: Some(safe_root),
                        entries: HashMap::new(),
                    },
                    DraftLoadStatus::NotFound,
                );
            }
            Ok(meta)
                if meta.file_type().is_symlink()
                    || crate::ports::is_link_or_unsafe_reparse(
                        &path, &meta,
                    ) =>
            {
                tracing::warn!(
                    target: "flowy.composer",
                    path = %path.display(),
                    "rejected unsafe symlink or reparse file while loading composer drafts"
                );
                return (
                    Self {
                        root: Some(safe_root),
                        entries: HashMap::new(),
                    },
                    DraftLoadStatus::RejectedUnsafePath,
                );
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(
                    target: "flowy.composer",
                    error = %err,
                    "failed inspecting composer_drafts.json; starting clean"
                );
                return (
                    Self {
                        root: Some(safe_root),
                        entries: HashMap::new(),
                    },
                    DraftLoadStatus::CorruptRecovered,
                );
            }
        }
        let mut bytes = Vec::new();
        let read_result = crate::ports::open_safe_local_regular_file(&path)
            .and_then(|(_, mut file, _)| file.read_to_end(&mut bytes));
        if let Err(err) = read_result {
            if err.kind() == io::ErrorKind::NotFound {
                return (
                    Self {
                        root: Some(safe_root),
                        entries: HashMap::new(),
                    },
                    DraftLoadStatus::RejectedUnsafePath,
                );
            }
            tracing::warn!(
                target: "flowy.composer",
                error = %err,
                "failed reading composer_drafts.json; starting clean"
            );
            return (
                Self {
                    root: Some(safe_root),
                    entries: HashMap::new(),
                },
                DraftLoadStatus::CorruptRecovered,
            );
        }
        let parsed: DraftStoreFile = match serde_json::from_slice::<
            DraftStoreFile,
        >(&bytes)
        {
            Ok(file) if file.format == FORMAT && file.version == VERSION => {
                file
            }
            Ok(_) | Err(_) => {
                tracing::warn!(
                    target: "flowy.composer",
                    "corrupt or unsupported composer_drafts.json; recovering cleanly"
                );
                return (
                    Self {
                        root: Some(safe_root),
                        entries: HashMap::new(),
                    },
                    DraftLoadStatus::CorruptRecovered,
                );
            }
        };
        (
            Self {
                root: Some(safe_root),
                entries: parsed.drafts,
            },
            DraftLoadStatus::Loaded,
        )
    }

    /// Upserts a draft snapshot (removing the key if `snapshot.is_empty()`).
    pub fn upsert(
        &mut self,
        key: impl Into<String>,
        snapshot: ComposerDraftSnapshot,
    ) {
        let key = key.into();
        if snapshot.is_empty() {
            self.entries.remove(&key);
        } else {
            self.entries.insert(key, snapshot);
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }

    pub(in crate::composer) fn take(
        &mut self,
        key: &str,
    ) -> Option<ComposerDraftSnapshot> {
        self.entries.remove(key)
    }

    /// Removes already-submitted attachments from a persisted in-flight
    /// follow-up draft so promoted staged paths cannot poison a later restore.
    pub(in crate::composer) fn prune_attachments(
        &mut self,
        key: &str,
        removed_keys: &[String],
    ) -> bool {
        let Some(snapshot) = self.entries.get_mut(key) else {
            return false;
        };
        let before = snapshot.attachments.len();
        snapshot.attachments.retain(|rec| {
            let k =
                crate::ports::canonical_path_key(&rec.path.to_string_lossy());
            !removed_keys.iter().any(|r| r == &k)
        });
        let changed = snapshot.attachments.len() != before;
        if changed && snapshot.is_empty() {
            self.entries.remove(key);
        }
        changed
    }

    /// Chat sessions auto-restore their persisted draft when opened.
    #[must_use]
    pub fn chat_draft_for(
        &self,
        session_id: &str,
    ) -> Option<&ComposerDraftSnapshot> {
        self.entries
            .get(session_id)
            .filter(|snapshot| !snapshot.is_empty())
    }

    /// Home starts on a clean Fresh Desk while keeping the prior Home draft
    /// available for the restart recovery pill.
    #[must_use]
    pub fn recoverable_home_draft(&self) -> Option<&ComposerDraftSnapshot> {
        self.entries
            .get(HOME_DRAFT_KEY)
            .filter(|snapshot| !snapshot.is_empty())
    }

    #[must_use]
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Collects all `staging_id`s and canonical file paths referenced by any
    /// saved draft so orphan GC never deletes active staged pastes/images.
    #[must_use]
    pub fn referenced_staging_ids_and_paths(
        &self,
    ) -> (HashSet<String>, HashSet<String>) {
        let mut ids = HashSet::new();
        let mut paths = HashSet::new();
        for snap in self.entries.values() {
            for att in &snap.attachments {
                paths.insert(crate::ports::canonical_path_key(
                    &att.path.to_string_lossy(),
                ));
            }
            for tok in &snap.tokens {
                if let Some(id) = tok.token_id.strip_prefix("pasted:") {
                    ids.insert(id.to_owned());
                }
                if let Some(meta) = &tok.metadata
                    && let Some(flowy_agent::ContextReference::PastedSnippet {
                        staging_id,
                        staged_path,
                        ..
                    }) = &meta.reference
                {
                    ids.insert(staging_id.clone());
                    if let Some(p) = staged_path {
                        paths.insert(crate::ports::canonical_path_key(
                            &p.to_string_lossy(),
                        ));
                    }
                }
            }
        }
        (ids, paths)
    }

    /// Atomically persists the draft store to `<root>/composer_drafts.json`,
    /// failing closed if either the root directory or target file is a symlink
    /// or unsafe reparse point.
    ///
    /// # Errors
    ///
    /// Returns [`io::ErrorKind::PermissionDenied`] if the path is an unsafe
    /// symlink/reparse point, or forwards underlying serialization/filesystem
    /// errors.
    pub fn save(&self) -> io::Result<()> {
        let Some(root) = self.root.as_deref() else {
            return Ok(());
        };
        let Some(safe_root) = validate_storage_root(root) else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to write composer drafts through symlink or reparse root",
            ));
        };
        let path = Self::file_path(&safe_root);
        if path_is_link_or_reparse(&path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to write composer drafts through symlink or reparse file",
            ));
        }
        let payload = DraftStoreFile {
            format: FORMAT.to_owned(),
            version: VERSION,
            drafts: self.entries.clone(),
        };
        let bytes =
            serde_json::to_vec_pretty(&payload).map_err(io::Error::other)?;
        flowy_core::persistence::atomic_write(&path, &bytes)
    }
}

/// Validates `root` top-down via `resolve_safe_local_dir` (normalizing trailing
/// slashes so Windows junctions like `C:\dir\junc\` cannot bypass checks). When
/// `root` does not yet exist, validates its deepest existing ancestor and
/// ensures pending child segments are ordinary directory names.
pub(super) fn validate_storage_root(root: &Path) -> Option<PathBuf> {
    let raw = root.to_string_lossy();
    let trimmed = trim_trailing_separators(&raw);
    if trimmed.is_empty() {
        return None;
    }
    let normalized = PathBuf::from(trimmed);
    if fs::symlink_metadata(&normalized).is_ok() {
        return crate::ports::resolve_safe_local_dir(&normalized);
    }
    let mut pending: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = normalized.as_path();
    loop {
        if fs::symlink_metadata(cursor).is_ok() {
            let safe_ancestor = crate::ports::resolve_safe_local_dir(cursor)?;
            let mut out = safe_ancestor;
            for part in pending.into_iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        let name = cursor.file_name()?;
        if matches!(
            cursor.components().next_back(),
            Some(Component::ParentDir | Component::CurDir)
        ) {
            return None;
        }
        pending.push(name.to_os_string());
        cursor = cursor.parent()?;
    }
}

fn trim_trailing_separators(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() <= 3
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
    {
        return raw;
    }
    if raw == "/" || raw == "\\" {
        return raw;
    }
    raw.trim_end_matches(['/', '\\'])
}

pub(super) fn path_is_link_or_reparse(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.file_type().is_symlink()
            || crate::ports::is_link_or_unsafe_reparse(path, &meta)
    })
}

fn now_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_chips::ContextChipKind;
    use crate::quote::QuoteRole;
    use flowy_agent::ContextReference;

    fn make_temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "flowy-draft-store-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).expect("create temp draft dir");
        dir
    }

    #[test]
    fn four_path_save_load_clear_and_corrupt_recovery_preserve_tokens_and_home_policy()
     {
        let root = make_temp_dir("four-path");

        // 1. Fresh load -> NotFound.
        let (mut store, status) = ComposerDraftStore::load(&root);
        assert_eq!(status, DraftLoadStatus::NotFound);

        // 2. Normal write with inline token + quote + Home vs Chat entries.
        let mut catalog = ComposerTokenCatalog::new();
        let meta = ComposerTokenMetadata {
            kind: ContextChipKind::WorkspaceFile,
            display_label: "spec.md".into(),
            canonical_text: "@spec.md".into(),
            skill: None,
            reference: Some(ContextReference::WorkspaceFile {
                path: PathBuf::from("docs/spec.md"),
                display_label: Some("spec.md".into()),
                is_dir: false,
            }),
            attachment: None,
        };
        catalog.register("file:docs/spec.md", meta.clone());
        let content = InputContent::new("Check @spec.md today")
            .with_token(
                6..14,
                ComposerTokenCatalog::build_inline_token(
                    "file:docs/spec.md",
                    &meta,
                ),
            )
            .expect("valid token span");
        let quote =
            ActiveQuote::plain(QuoteRole::Assistant, "Previous summary");
        let chat_snap = ComposerDraftSnapshot::from_parts(
            &content,
            &catalog,
            Some(quote.clone()),
            Vec::new(),
        );
        store.upsert("session-1", chat_snap);
        store.upsert(
            HOME_DRAFT_KEY,
            ComposerDraftSnapshot {
                text: "Unsent Home idea".into(),
                tokens: Vec::new(),
                active_quote: None,
                attachments: Vec::new(),
                updated_at_ms: 42,
            },
        );
        store.save().expect("atomic save succeeds");

        // 3. Reload -> verify token + metadata + quote roundtrip and Home vs Chat split.
        let (mut reloaded, reload_status) = ComposerDraftStore::load(&root);
        assert_eq!(reload_status, DraftLoadStatus::Loaded);
        let restored_snap = reloaded
            .chat_draft_for("session-1")
            .expect("chat draft must auto-restore");
        assert_eq!(restored_snap.active_quote.as_ref(), Some(&quote));
        let mut restored_catalog = ComposerTokenCatalog::new();
        let restored_content =
            restored_snap.restore_into_content(&mut restored_catalog);
        assert_eq!(restored_content.text(), "Check @spec.md today");
        assert_eq!(restored_content.tokens().len(), 1);
        assert_eq!(
            restored_catalog.get("file:docs/spec.md"),
            Some(&meta),
            "persisted token metadata must roundtrip cleanly"
        );
        assert_eq!(
            reloaded.recoverable_home_draft().map(|s| s.text.as_str()),
            Some("Unsent Home idea")
        );

        // 4. Clear & overwrite -> persists deletion.
        reloaded.remove("session-1");
        reloaded.save().expect("save after clear succeeds");
        let (after_clear, _) = ComposerDraftStore::load(&root);
        assert!(after_clear.chat_draft_for("session-1").is_none());
        assert!(after_clear.recoverable_home_draft().is_some());

        // 5. Corrupt JSON -> recovers cleanly without crashing.
        fs::write(ComposerDraftStore::file_path(&root), b"{not valid json")
            .expect("write corrupt json");
        let (recovered, corrupt_status) = ComposerDraftStore::load(&root);
        assert_eq!(corrupt_status, DraftLoadStatus::CorruptRecovered);
        assert!(recovered.chat_draft_for("session-1").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_symlink_or_reparse_root_fail_closed() {
        let base = make_temp_dir("reparse-base");
        let real_dir = base.join("real");
        let link_dir = base.join("linked");
        fs::create_dir_all(&real_dir).expect("create real dir");

        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_dir.to_string_lossy(),
                &real_dir.to_string_lossy(),
            ])
            .output()
            .is_ok_and(|o| o.status.success());

        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&real_dir, &link_dir).is_ok();

        assert!(linked, "test environment must create junction/symlink");
        fs::write(
            ComposerDraftStore::file_path(&real_dir),
            b"{\"format\":\"flowy.composer_drafts\",\"version\":1,\"drafts\":{}}",
        )
        .expect("seed file in real target");

        let (mut store, status) = ComposerDraftStore::load(&link_dir);
        assert_eq!(status, DraftLoadStatus::RejectedUnsafePath);
        // Trailing separator on Windows (`...\linked\`) must also fail closed.
        let trailing = PathBuf::from(format!("{}\\", link_dir.display()));
        let (_, trailing_status) = ComposerDraftStore::load(&trailing);
        assert_eq!(trailing_status, DraftLoadStatus::RejectedUnsafePath);
        // Nested child under a junction ancestor must also fail closed.
        let nested_under_link = link_dir.join("nested-sub");
        let (_, nested_status) = ComposerDraftStore::load(&nested_under_link);
        assert_eq!(nested_status, DraftLoadStatus::RejectedUnsafePath);
        store.upsert(
            "s1",
            ComposerDraftSnapshot {
                text: "blocked".into(),
                ..Default::default()
            },
        );
        let err = store
            .save()
            .expect_err("saving through symlink/junction must fail closed");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let _ = fs::remove_dir(&link_dir);
        let _ = fs::remove_dir_all(&base);
    }
}
