//! Durable personal-space primary Router binding, section-fold boundary store,
//! cross-window file locking, and per-turn workspace scope tracking.
//!
//! Persisted as `<store_root>/router_space.json` using `flowy_core::fs` and
//! `flowy_core::persistence::atomic_write_durable` (zero raw `std::fs`). Any
//! symlink/junction, non-regular file, corrupt JSON, or future
//! `min_reader_version` fails closed without overwriting disk state.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{self, BufRead as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use flowy_agent_core::{
    Engine, SessionOrigin, SessionRole, SubmissionOutcome, TurnState,
};
use serde::{Deserialize, Serialize};

use crate::handle::{
    AgentUpdate, FoldBoundary, FoldSectionOutcome, FoldState, HostState,
    PendingFoldIntent, PendingFoldResolution, PrimaryRouterStatus, lock,
    next_stamp, now_ms, observer,
};
use crate::index::AgentWorkspace;
use crate::projection::{ChatLine, TurnStatus};

const SPACE_STATE_FILE: &str = "router_space.json";
const SPACE_LOCK_FILE: &str = "router_space.lock";
const CURRENT_SPACE_SCHEMA_VERSION: u32 = 1;
const STALE_LOCK_MAX_AGE: Duration = Duration::from_secs(30);
const LOCK_RETRY_ATTEMPTS: usize = 120;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(10);
const MAX_TURN_WORKSPACE_SCOPES: usize = 128;
const MAX_TURN_WORKSPACE_SCOPES_HARD: usize = 4_096;

const EXTRA_INTERNAL_LINE_PREFIXES: &[&str] = &[
    "[ScopeApproved]",
    "[ScopeApprovalInvalidated]",
    "[ApprovalInvalidated]",
    "[GoalContinuation]",
    "[Scheduled automation result]",
    "[Scheduled automation result (summary)]",
    "[\u{5df2}\u{786e}\u{8ba4}\u{4fee}\u{6539}\u{76ee}\u{6807}\u{ff1a}",
];

const fn default_schema_version() -> u32 {
    CURRENT_SPACE_SCHEMA_VERSION
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::handle) struct FoldBoundaryDoc {
    pub(in crate::handle) end_turn_id: String,
    pub(in crate::handle) end_turn_index: usize,
    #[serde(default)]
    pub(in crate::handle) created_at_ms: u64,
}

impl From<FoldBoundaryDoc> for FoldBoundary {
    fn from(doc: FoldBoundaryDoc) -> Self {
        Self {
            end_turn_id: doc.end_turn_id,
            end_turn_index: doc.end_turn_index,
            created_at_ms: doc.created_at_ms,
        }
    }
}

impl From<FoldBoundary> for FoldBoundaryDoc {
    fn from(value: FoldBoundary) -> Self {
        Self {
            end_turn_id: value.end_turn_id,
            end_turn_index: value.end_turn_index,
            created_at_ms: value.created_at_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::handle) struct PendingFoldIntentDoc {
    pub(in crate::handle) target_turn_id: String,
    pub(in crate::handle) target_turn_index: usize,
    #[serde(default)]
    pub(in crate::handle) requested_at_ms: u64,
}

impl From<PendingFoldIntentDoc> for PendingFoldIntent {
    fn from(doc: PendingFoldIntentDoc) -> Self {
        Self {
            target_turn_id: doc.target_turn_id,
            target_turn_index: doc.target_turn_index,
            requested_at_ms: doc.requested_at_ms,
        }
    }
}

impl From<PendingFoldIntent> for PendingFoldIntentDoc {
    fn from(value: PendingFoldIntent) -> Self {
        Self {
            target_turn_id: value.target_turn_id,
            target_turn_index: value.target_turn_index,
            requested_at_ms: value.requested_at_ms,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(in crate::handle) enum PendingFoldResolutionDoc {
    Folded { target_turn_id: String },
    Cancelled { target_turn_id: String },
    Failed { target_turn_id: String },
    Missing { target_turn_id: String },
}

impl From<PendingFoldResolutionDoc> for PendingFoldResolution {
    fn from(doc: PendingFoldResolutionDoc) -> Self {
        match doc {
            PendingFoldResolutionDoc::Folded { target_turn_id } => {
                Self::Folded { target_turn_id }
            }
            PendingFoldResolutionDoc::Cancelled { target_turn_id } => {
                Self::Cancelled { target_turn_id }
            }
            PendingFoldResolutionDoc::Failed { target_turn_id } => {
                Self::Failed { target_turn_id }
            }
            PendingFoldResolutionDoc::Missing { target_turn_id } => {
                Self::Missing { target_turn_id }
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::handle) struct RouterFoldDoc {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(in crate::handle) boundaries: Vec<FoldBoundaryDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::handle) pending: Option<PendingFoldIntentDoc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::handle) last_resolution: Option<PendingFoldResolutionDoc>,
}

impl RouterFoldDoc {
    fn normalize(&mut self) {
        self.boundaries.sort_by(|a, b| {
            a.end_turn_index
                .cmp(&b.end_turn_index)
                .then_with(|| a.end_turn_id.cmp(&b.end_turn_id))
        });
        let mut seen: HashSet<String> =
            HashSet::with_capacity(self.boundaries.len());
        self.boundaries
            .retain(|item| seen.insert(item.end_turn_id.clone()));
    }

    const fn is_empty(&self) -> bool {
        self.boundaries.is_empty()
            && self.pending.is_none()
            && self.last_resolution.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::handle) struct SpaceStateDoc {
    #[serde(default = "default_schema_version")]
    pub(in crate::handle) schema_version: u32,
    #[serde(default = "default_schema_version")]
    pub(in crate::handle) min_reader_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::handle) primary_router_id: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(in crate::handle) folds: BTreeMap<String, RouterFoldDoc>,
}

impl Default for SpaceStateDoc {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SPACE_SCHEMA_VERSION,
            min_reader_version: CURRENT_SPACE_SCHEMA_VERSION,
            primary_router_id: None,
            folds: BTreeMap::new(),
        }
    }
}

impl SpaceStateDoc {
    fn normalize_in_memory(&mut self) {
        for entry in self.folds.values_mut() {
            entry.normalize();
        }
    }

    fn prune_empty_entries(&mut self) {
        self.folds.retain(|_, entry| !entry.is_empty());
    }

    pub(in crate::handle) fn boundaries_for(
        &self,
        router_id: &str,
    ) -> Vec<FoldBoundary> {
        self.folds.get(router_id).map_or_default(|entry| {
            entry.boundaries.iter().cloned().map(Into::into).collect()
        })
    }
}

/// Per-turn project/Home workspace scope bound at submission time so switching
/// projects (or returning to `Home`) on the single primary Router routes newly
/// spawned Workers without mutating running Workers or reading mutable draft
/// state.
///
/// NOTE: Retained strictly in memory (cleared on turn settlement and submit
/// rollback; active/pending turns are protected against FIFO eviction up to
/// `MAX_TURN_WORKSPACE_SCOPES_HARD`). A process restart while a
/// `pending_router_followup` is still queued does not restore an in-memory
/// per-turn override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::handle) struct TurnWorkspaceScope {
    pub(in crate::handle) origin: SessionOrigin,
    pub(in crate::handle) workspace: Option<AgentWorkspace>,
}

type TurnScopeEntry = (PathBuf, String, String, TurnWorkspaceScope);

static ROOT_MUTEXES: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    OnceLock::new();
static TURN_WORKSPACE_SCOPES: OnceLock<Mutex<VecDeque<TurnScopeEntry>>> =
    OnceLock::new();

#[cfg(test)]
pub(super) fn space_state_path(root: &Path) -> PathBuf {
    root.join(SPACE_STATE_FILE)
}

fn space_state_file_path(root: &Path) -> PathBuf {
    root.join(SPACE_STATE_FILE)
}

fn space_lock_path(root: &Path) -> PathBuf {
    root.join(SPACE_LOCK_FILE)
}

fn normalize_store_root(root: &Path) -> PathBuf {
    let resolved = if let Ok(canon) = flowy_core::fs::canonicalize(root) {
        canon
    } else {
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let mut cursor = root;
        let base = loop {
            if let Ok(canon) = flowy_core::fs::canonicalize(cursor) {
                break Some(canon);
            }
            if let Some(name) = cursor.file_name() {
                tail.push(name.to_os_string());
            }
            match cursor.parent() {
                Some(parent) if parent != cursor => cursor = parent,
                _ => break None,
            }
        };
        if let Some(mut rebuilt) = base {
            for segment in tail.into_iter().rev() {
                rebuilt.push(segment);
            }
            rebuilt
        } else {
            let mut cleaned = PathBuf::new();
            for component in root.components() {
                if !matches!(component, Component::CurDir) {
                    cleaned.push(component.as_os_str());
                }
            }
            cleaned
        }
    };
    let stripped = crate::local_path::strip_verbatim_prefix(&resolved);
    #[cfg(windows)]
    {
        let lowered = stripped
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        PathBuf::from(lowered)
    }
    #[cfg(not(windows))]
    {
        stripped
    }
}

fn root_mutex(root: &Path) -> Arc<Mutex<()>> {
    let key = normalize_store_root(root);
    let table = ROOT_MUTEXES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = Arc::clone(
        guard.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))),
    );
    drop(guard);
    entry
}

struct LockFileGuard {
    path: PathBuf,
    token: Vec<u8>,
}

fn remove_lock_if_token_matches(
    path: &Path,
    expected_token: &[u8],
) -> io::Result<()> {
    flowy_core::persistence::ensure_no_symlink_components(path)?;
    let Some(meta) = flowy_core::fs::probe_symlink_metadata(path)? else {
        return Ok(());
    };
    if is_unsafe_metadata(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to remove unsafe router_space.lock",
        ));
    }
    let current = match flowy_core::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if current.as_slice() != expected_token {
        return Ok(());
    }
    match flowy_core::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

impl Drop for LockFileGuard {
    fn drop(&mut self) {
        // Verify owner `pid+nonce` token before unlink so a delayed drop after
        // stale recovery cannot delete a newer owner's lock file.
        let _ = remove_lock_if_token_matches(&self.path, &self.token);
    }
}

fn is_unsafe_metadata(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
        || flowy_core::fs::is_windows_reparse_point(meta)
        || !meta.is_file()
}

fn acquire_lock_file(root: &Path) -> io::Result<LockFileGuard> {
    let lock_path = space_lock_path(root);
    flowy_core::persistence::ensure_no_symlink_components(&lock_path)?;
    flowy_core::fs::create_dir_all(root)?;
    let token = format!("pid={};nonce={}\n", std::process::id(), next_stamp())
        .into_bytes();
    for _ in 0..LOCK_RETRY_ATTEMPTS {
        flowy_core::persistence::ensure_no_symlink_components(&lock_path)?;
        match flowy_core::fs::create_new(&lock_path) {
            Ok(mut file) => {
                if let Err(err) = file.write_all(&token) {
                    drop(file);
                    let _ = flowy_core::fs::remove_file(&lock_path);
                    return Err(err);
                }
                let _ = file.flush();
                return Ok(LockFileGuard {
                    path: lock_path,
                    token,
                });
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let Some(meta) =
                    flowy_core::fs::probe_symlink_metadata(&lock_path)?
                else {
                    continue;
                };
                if is_unsafe_metadata(&meta) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "refusing to use unsafe router_space.lock",
                    ));
                }
                let is_stale = meta
                    .modified()
                    .ok()
                    .and_then(|mtime| {
                        SystemTime::now().duration_since(mtime).ok()
                    })
                    .is_some_and(|age| age >= STALE_LOCK_MAX_AGE);
                if is_stale {
                    let stale_bytes = match flowy_core::fs::read(&lock_path) {
                        Ok(bytes) => bytes,
                        Err(rem) if rem.kind() == io::ErrorKind::NotFound => {
                            continue;
                        }
                        Err(rem) => return Err(rem),
                    };
                    // Re-verify metadata AFTER reading `stale_bytes` so a fresh
                    // lock created by a racing peer between the initial stat
                    // and `read` cannot have its own token read and unlinked.
                    let Some(after_meta) =
                        flowy_core::fs::probe_symlink_metadata(&lock_path)?
                    else {
                        continue;
                    };
                    if is_unsafe_metadata(&after_meta) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "refusing to use unsafe router_space.lock",
                        ));
                    }
                    let still_stale = after_meta
                        .modified()
                        .ok()
                        .and_then(|mtime| {
                            SystemTime::now().duration_since(mtime).ok()
                        })
                        .is_some_and(|age| age >= STALE_LOCK_MAX_AGE)
                        && after_meta.modified().ok() == meta.modified().ok();
                    if still_stale {
                        remove_lock_if_token_matches(&lock_path, &stale_bytes)?;
                    }
                    continue;
                }
                std::thread::sleep(LOCK_RETRY_DELAY);
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "timed out waiting for router_space.lock",
    ))
}

/// Runs `f` while holding both the normalized in-process per-root mutex and
/// the cross-process `router_space.lock` file.
pub(in crate::handle) fn with_space_lock<R>(
    root: &Path,
    f: impl FnOnce() -> R,
) -> io::Result<R> {
    let mutex = root_mutex(root);
    let in_proc = mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let file_lock = acquire_lock_file(root)?;
    let result = f();
    drop(file_lock);
    drop(in_proc);
    Ok(result)
}

pub(in crate::handle) fn load_space_doc(
    root: &Path,
) -> io::Result<SpaceStateDoc> {
    let path = space_state_file_path(root);
    flowy_core::persistence::ensure_no_symlink_components(&path)?;
    let Some(meta) = flowy_core::fs::probe_symlink_metadata(&path)? else {
        return Ok(SpaceStateDoc::default());
    };
    if is_unsafe_metadata(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "router_space.json is not a regular safe file",
        ));
    }
    let bytes = flowy_core::fs::read(&path)?;
    let mut doc: SpaceStateDoc = serde_json::from_slice(&bytes)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    if doc.min_reader_version > CURRENT_SPACE_SCHEMA_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "unsupported router_space.json min_reader_version {}",
                doc.min_reader_version
            ),
        ));
    }
    for (router_id, entry) in &doc.folds {
        if entry
            .boundaries
            .iter()
            .any(|item| item.end_turn_id.trim().is_empty())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("fold boundary missing end_turn_id for {router_id}"),
            ));
        }
        if entry
            .pending
            .as_ref()
            .is_some_and(|item| item.target_turn_id.trim().is_empty())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("pending fold missing target_turn_id for {router_id}"),
            ));
        }
    }
    doc.normalize_in_memory();
    Ok(doc)
}

pub(in crate::handle) fn save_space_doc(
    root: &Path,
    doc: &SpaceStateDoc,
) -> io::Result<()> {
    let path = space_state_file_path(root);
    flowy_core::persistence::ensure_no_symlink_components(&path)?;
    if let Some(meta) = flowy_core::fs::probe_symlink_metadata(&path)?
        && is_unsafe_metadata(&meta)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "router_space.json destination is not a regular safe file",
        ));
    }
    let mut bytes = serde_json::to_vec_pretty(doc)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    bytes.push(b'\n');
    flowy_core::persistence::atomic_write_durable(&path, &bytes)
}

fn insert_turn_workspace_scope_raw(
    key_root: &Path,
    router_id: &str,
    submission_id: &str,
    scope: TurnWorkspaceScope,
) -> Vec<(String, String)> {
    let table =
        TURN_WORKSPACE_SCOPES.get_or_init(|| Mutex::new(VecDeque::new()));
    let mut guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|(r, rid, sid, _)| {
        !(r.as_path() == key_root && rid == router_id && sid == submission_id)
    });
    guard.push_back((
        key_root.to_path_buf(),
        router_id.to_owned(),
        submission_id.to_owned(),
        scope,
    ));
    let overflow = if guard.len() > MAX_TURN_WORKSPACE_SCOPES {
        guard
            .iter()
            .filter(|(r, _, _, _)| r.as_path() == key_root)
            .map(|(_, rid, sid, _)| (rid.clone(), sid.clone()))
            .collect()
    } else {
        Vec::new()
    };
    drop(guard);
    overflow
}

#[cfg(test)]
pub(in crate::handle) fn record_turn_workspace_scope(
    root: &Path,
    router_id: &str,
    submission_id: &str,
    scope: TurnWorkspaceScope,
) {
    let key_root = normalize_store_root(root);
    let _ = insert_turn_workspace_scope_raw(
        &key_root,
        router_id,
        submission_id,
        scope,
    );
}

/// Records a per-turn workspace scope without silently evicting currently
/// active or queued `pending_router_followups` entries (never calls `Engine`
/// while holding `TURN_WORKSPACE_SCOPES`).
pub(in crate::handle) fn record_turn_workspace_scope_with_engine(
    root: &Path,
    router_id: &str,
    submission_id: &str,
    scope: TurnWorkspaceScope,
    engine: &Engine,
) {
    let key_root = normalize_store_root(root);
    let candidates = insert_turn_workspace_scope_raw(
        &key_root,
        router_id,
        submission_id,
        scope,
    );
    if candidates.is_empty() {
        return;
    }
    let protected: HashSet<(String, String)> =
        engine.with_sessions_snapshot(|records, active_ids| {
            let mut keep: HashSet<(String, String)> = HashSet::new();
            for rec in records {
                let is_active = active_ids.contains(&rec.id);
                if is_active {
                    for (rid, sid) in &candidates {
                        if rid == &rec.id {
                            keep.insert((rid.clone(), sid.clone()));
                        }
                    }
                }
                for item in &rec.pending_router_followups {
                    keep.insert((rec.id.clone(), item.submission_id.clone()));
                }
            }
            keep
        });
    let Some(table) = TURN_WORKSPACE_SCOPES.get() else {
        return;
    };
    let mut guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut idx = 0_usize;
    while guard.len() > MAX_TURN_WORKSPACE_SCOPES && idx < guard.len() {
        let should_evict = guard.get(idx).is_some_and(|(r, rid, sid, _)| {
            !(rid == router_id && sid == submission_id)
                && (r != &key_root
                    || !protected.contains(&(rid.clone(), sid.clone())))
        });
        if should_evict {
            guard.remove(idx);
        } else {
            idx += 1;
        }
    }
    while guard.len() > MAX_TURN_WORKSPACE_SCOPES_HARD {
        guard.pop_front();
    }
    drop(guard);
}

pub(in crate::handle) fn remove_turn_workspace_scope(
    root: &Path,
    router_id: &str,
    submission_id: &str,
) {
    let key_root = normalize_store_root(root);
    let Some(table) = TURN_WORKSPACE_SCOPES.get() else {
        return;
    };
    let mut guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.retain(|(r, rid, sid, _)| {
        !(r == &key_root && rid == router_id && sid == submission_id)
    });
    drop(guard);
}

pub(in crate::handle) fn lookup_turn_workspace_scope(
    root: &Path,
    router_id: &str,
    submission_id: Option<&str>,
    origin_message_id: Option<&str>,
) -> Option<TurnWorkspaceScope> {
    if submission_id.is_none() && origin_message_id.is_none() {
        return None;
    }
    let key_root = normalize_store_root(root);
    let table = TURN_WORKSPACE_SCOPES.get()?;
    let guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let found = guard.iter().rev().find_map(|(r, rid, sid, scope)| {
        if r != &key_root || rid != router_id {
            return None;
        }
        let matches_sub = submission_id == Some(sid.as_str());
        let matches_origin = origin_message_id == Some(sid.as_str());
        (matches_sub || matches_origin).then(|| scope.clone())
    });
    drop(guard);
    found
}

/// Returns `true` for internal host control prompts that must be excluded from
/// precise search hits and section-fold boundaries.
pub(in crate::handle) fn is_internal_hidden_line_text(text: &str) -> bool {
    if observer::is_internal_control_line_text(text) {
        return true;
    }
    let trimmed = text.trim_start();
    EXTRA_INTERNAL_LINE_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

pub(in crate::handle) fn stable_user_turn_id(
    message_id: Option<&str>,
    turn_index: usize,
) -> String {
    if let Some(id) = message_id {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    format!("turn:{turn_index}")
}

/// Returns the owning fold boundary `end_turn_id` for `(turn_index, turn_id)`
/// assuming `boundaries` are sorted ascending by `end_turn_index`.
pub(in crate::handle) fn fold_boundary_for_turn<'a>(
    boundaries: &'a [FoldBoundary],
    turn_index: usize,
    turn_id: Option<&str>,
) -> Option<&'a str> {
    if let Some(id) = turn_id
        && let Some(exact) = boundaries.iter().find(|b| b.end_turn_id == id)
    {
        return Some(exact.end_turn_id.as_str());
    }
    boundaries
        .iter()
        .find(|b| b.end_turn_index >= turn_index)
        .map(|b| b.end_turn_id.as_str())
}

/// Returns the effective outbound fold boundary `end_turn_id` for `router_id`
/// using a strictly read-only disk load (never acquires `router_space.lock`).
///
/// Fails closed on any storage, symlink/reparse, corruption, blank
/// `end_turn_id`/`target_turn_id`, or unsupported `min_reader_version` error.
/// When an unreconciled `pending` fold intent exists (e.g. from a non-interactive
/// `CardResume`/`WorkEventBatch`/drain submission before settlement finished),
/// advances the effective boundary to `pending.target_turn_id` when it is at or
/// beyond the latest durable boundary so pending-folded history cannot leak.
pub(in crate::handle) fn resolve_outbound_fold_boundary(
    root: &Path,
    router_id: &str,
) -> io::Result<Option<String>> {
    let doc = load_space_doc(root)?;
    let Some(entry) = doc.folds.get(router_id) else {
        return Ok(None);
    };
    let latest = entry
        .boundaries
        .last()
        .map(|b| (b.end_turn_index, b.end_turn_id.clone()));
    let pending = entry
        .pending
        .as_ref()
        .map(|p| (p.target_turn_index, p.target_turn_id.clone()));
    let effective = match (latest, pending) {
        (Some((l_idx, l_id)), Some((p_idx, p_id))) => {
            if p_idx >= l_idx {
                Some(p_id)
            } else {
                Some(l_id)
            }
        }
        (Some((_, l_id)), None) => Some(l_id),
        (None, Some((_, p_id))) => Some(p_id),
        (None, None) => None,
    };
    Ok(effective)
}

pub(in crate::handle) fn folded_section_count(
    root: &Path,
    router_id: &str,
) -> io::Result<usize> {
    let doc = load_space_doc(root)?;
    Ok(doc
        .folds
        .get(router_id)
        .map_or(0, |entry| entry.boundaries.len()))
}

#[derive(Deserialize)]
struct LogHeaderRecord {
    #[serde(default)]
    role: SessionRole,
    #[serde(default)]
    archived: bool,
}

#[derive(Deserialize)]
struct LogHeaderEntry {
    op: String,
    #[serde(default)]
    record: Option<LogHeaderRecord>,
}

/// Checks that `session_id` exists as a non-archived, safe regular-file
/// `SessionRole::Router` `.jsonl` log on disk (excluding archived logs,
/// `Worker`/`Standard` sessions, and symlinks/reparse points).
pub(in crate::handle) fn active_router_exists_on_disk(
    root: &Path,
    session_id: &str,
) -> bool {
    let log_path =
        flowy_agent_core::SessionIndex::session_log_path(root, session_id);
    if flowy_core::persistence::ensure_no_symlink_components(&log_path).is_err()
    {
        return false;
    }
    let Ok(Some(meta)) = flowy_core::fs::probe_symlink_metadata(&log_path)
    else {
        return false;
    };
    if is_unsafe_metadata(&meta) {
        return false;
    }
    let Ok(file) = flowy_core::fs::open(&log_path) else {
        return false;
    };
    let mut role: Option<SessionRole> = None;
    let mut archived = false;
    for line in io::BufReader::new(file).lines() {
        let Ok(line) = line else {
            return false;
        };
        if !line.contains("\"snapshot\"")
            && !line.contains("\"metadata_patch\"")
        {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<LogHeaderEntry>(&line) else {
            return false;
        };
        if matches!(entry.op.as_str(), "snapshot" | "metadata_patch")
            && let Some(rec) = entry.record
        {
            role = Some(rec.role);
            archived = rec.archived;
        }
    }
    role == Some(SessionRole::Router) && !archived
}

pub(in crate::handle) fn evaluate_primary_router_status(
    root: &Path,
    live: &HashMap<String, crate::handle::LiveSessionState>,
    doc: &SpaceStateDoc,
) -> PrimaryRouterStatus {
    if let Some(id) = doc.primary_router_id.as_deref() {
        let valid_in_live = live
            .get(id)
            .is_some_and(|s| s.role == SessionRole::Router && !s.archived);
        let valid_other_window =
            !live.contains_key(id) && active_router_exists_on_disk(root, id);
        if valid_in_live || valid_other_window {
            return PrimaryRouterStatus::Bound {
                router_id: id.to_owned(),
            };
        }
    }
    let mut non_workers: Vec<String> = live
        .iter()
        .filter(|(_, session)| session.role != SessionRole::Worker)
        .map(|(id, _)| id.clone())
        .collect();
    non_workers.sort();
    if non_workers.len() >= 2 {
        PrimaryRouterStatus::LegacyMultiRoot {
            root_ids: non_workers,
        }
    } else {
        PrimaryRouterStatus::Unbound
    }
}

/// Returns the sole existing `SessionRole::Router` ID when no `Standard` or
/// second `Router` session exists in `live`; otherwise returns `None`.
pub(in crate::handle) fn find_sole_unbound_router(
    live: &HashMap<String, crate::handle::LiveSessionState>,
) -> Option<String> {
    let mut found: Option<String> = None;
    for (id, session) in live {
        match session.role {
            SessionRole::Router => {
                if found.is_some() {
                    return None;
                }
                found = Some(id.clone());
            }
            SessionRole::Standard => return None,
            SessionRole::Worker => {}
        }
    }
    found
}

fn can_fold_entry(
    entry: Option<&RouterFoldDoc>,
    latest_user: Option<&(String, usize)>,
) -> bool {
    let Some((latest_id, latest_idx)) = latest_user else {
        return false;
    };
    let Some(entry) = entry else {
        return true;
    };
    let already_folded =
        entry.boundaries.iter().any(|b| b.end_turn_id == *latest_id)
            || entry
                .boundaries
                .last()
                .is_some_and(|b| *latest_idx <= b.end_turn_index);
    let already_pending = entry
        .pending
        .as_ref()
        .is_some_and(|p| p.target_turn_id == *latest_id);
    !already_folded && !already_pending
}

fn build_fold_state(
    entry: Option<&RouterFoldDoc>,
    latest_user: Option<&(String, usize)>,
) -> FoldState {
    let can_fold = can_fold_entry(entry, latest_user);
    let Some(entry) = entry else {
        return FoldState {
            can_fold,
            ..FoldState::default()
        };
    };
    FoldState {
        boundaries: entry.boundaries.iter().cloned().map(Into::into).collect(),
        pending: entry.pending.clone().map(Into::into),
        last_resolution: entry.last_resolution.clone().map(Into::into),
        can_fold,
    }
}

struct LiveFoldProbe {
    exists_non_worker: bool,
    latest_user: Option<(String, usize)>,
    target_present: bool,
    newer_turn_after_target: bool,
    status: TurnStatus,
    active_turn_is_internal: bool,
}

fn probe_live_fold(
    state: &HostState,
    router_id: &str,
    pending_target_id: Option<&str>,
) -> LiveFoldProbe {
    let live = lock(&state.live);
    let Some(session) = live.get(router_id) else {
        drop(live);
        return LiveFoldProbe {
            exists_non_worker: false,
            latest_user: None,
            target_present: false,
            newer_turn_after_target: false,
            status: TurnStatus::Idle,
            active_turn_is_internal: false,
        };
    };
    let exists_non_worker = session.role != SessionRole::Worker;
    let mut turn_index = 0_usize;
    let mut latest_user: Option<(String, usize)> = None;
    let mut target_present = false;
    let mut newer_turn_after_target = false;
    for line in &session.projection.lines {
        if let ChatLine::User {
            text, message_id, ..
        } = line
        {
            let current = turn_index;
            turn_index = turn_index.saturating_add(1);
            if !is_internal_hidden_line_text(text) {
                let id = stable_user_turn_id(message_id.as_deref(), current);
                if target_present {
                    newer_turn_after_target = true;
                }
                if pending_target_id == Some(id.as_str()) {
                    target_present = true;
                }
                latest_user = Some((id, current));
            }
        }
    }
    let status = session.status.clone();
    let active_turn_is_internal = session.active_turn_is_internal;
    drop(live);
    LiveFoldProbe {
        exists_non_worker,
        latest_user,
        target_present,
        newer_turn_after_target,
        status,
        active_turn_is_internal,
    }
}

pub(in crate::handle) fn resolve_pending_if_settled_locked(
    state: &HostState,
    engine: &Engine,
    router_id: &str,
    doc: &mut SpaceStateDoc,
) -> bool {
    let (_, mutated) = resolve_pending_in_doc(state, engine, router_id, doc);
    mutated
}

fn resolve_pending_in_doc(
    state: &HostState,
    engine: &Engine,
    router_id: &str,
    doc: &mut SpaceStateDoc,
) -> (LiveFoldProbe, bool) {
    let pending = doc
        .folds
        .get(router_id)
        .and_then(|entry| entry.pending.clone());
    let probe = probe_live_fold(
        state,
        router_id,
        pending.as_ref().map(|p| p.target_turn_id.as_str()),
    );
    let Some(intent) = pending else {
        return (probe, false);
    };
    if probe.active_turn_is_internal {
        return (probe, false);
    }
    let engine_active = engine.is_active(router_id);
    let target_still_running = !probe.newer_turn_after_target
        && (probe.status.is_busy() || engine_active);
    if target_still_running {
        return (probe, false);
    }
    let (outcome, engine_status, present_in_engine) = engine
        .with_session(router_id, |rec| {
            let outcome =
                rec.submission_outcomes.get(&intent.target_turn_id).cloned();
            let status = rec.status.clone();
            let has_msg = rec.messages.iter().any(|msg| {
                msg.role == flowy_agent_core::types::Role::User
                    && msg.id == intent.target_turn_id
            });
            (outcome, Some(status), has_msg)
        })
        .unwrap_or((None, None, false));

    // Only promote to `Folded` when `submission_outcomes` explicitly records a
    // completed/partial settlement; retain `pending` whenever outcome or engine
    // state is absent/ambiguous so a suspended or in-flight turn is never
    // blindly folded.
    let resolution = match outcome {
        Some(
            SubmissionOutcome::Completed | SubmissionOutcome::Partial { .. },
        ) => PendingFoldResolutionDoc::Folded {
            target_turn_id: intent.target_turn_id.clone(),
        },
        Some(SubmissionOutcome::Aborted) => {
            PendingFoldResolutionDoc::Cancelled {
                target_turn_id: intent.target_turn_id.clone(),
            }
        }
        Some(SubmissionOutcome::Failed { .. }) => {
            PendingFoldResolutionDoc::Failed {
                target_turn_id: intent.target_turn_id.clone(),
            }
        }
        None if engine_status.is_none() => {
            return (probe, false);
        }
        None if !probe.target_present && !present_in_engine => {
            PendingFoldResolutionDoc::Missing {
                target_turn_id: intent.target_turn_id.clone(),
            }
        }
        None => match (&engine_status, &probe.status) {
            (Some(TurnState::Stopped), _) | (_, TurnStatus::Stopped) => {
                PendingFoldResolutionDoc::Cancelled {
                    target_turn_id: intent.target_turn_id.clone(),
                }
            }
            (Some(TurnState::Error { .. }), _)
            | (_, TurnStatus::Error { .. }) => {
                PendingFoldResolutionDoc::Failed {
                    target_turn_id: intent.target_turn_id.clone(),
                }
            }
            _ => return (probe, false),
        },
    };

    let entry = doc.folds.entry(router_id.to_owned()).or_default();
    if matches!(resolution, PendingFoldResolutionDoc::Folded { .. }) {
        entry.boundaries.push(FoldBoundaryDoc {
            end_turn_id: intent.target_turn_id,
            end_turn_index: intent.target_turn_index,
            created_at_ms: now_ms(),
        });
        entry.normalize();
    }
    entry.pending = None;
    entry.last_resolution = Some(resolution);
    doc.prune_empty_entries();
    (probe, true)
}

/// Reconciles any settled `PendingFoldIntent` for `router_id` under the space
/// lock and returns `Ok(true)` if `router_space.json` changed, propagating any
/// storage/corruption/lock error fail-closed.
pub(in crate::handle) fn reconcile_pending_fold(
    state: &HostState,
    engine: &Engine,
    router_id: &str,
) -> io::Result<bool> {
    let doc = load_space_doc(&state.root)?;
    let has_pending = doc
        .folds
        .get(router_id)
        .is_some_and(|entry| entry.pending.is_some());
    if !has_pending {
        return Ok(false);
    }
    let changed = with_space_lock(&state.root, || -> io::Result<bool> {
        let mut locked_doc = load_space_doc(&state.root)?;
        let (_, mutated) =
            resolve_pending_in_doc(state, engine, router_id, &mut locked_doc);
        if mutated {
            save_space_doc(&state.root, &locked_doc)?;
            Ok(true)
        } else {
            Ok(false)
        }
    })??;
    if changed {
        state.push_update(AgentUpdate::Session {
            id: router_id.to_owned(),
        });
    }
    Ok(changed)
}

/// Strictly read-only fold state snapshot: never calls `reconcile_pending_fold`
/// and never acquires `router_space.lock` (reconciliation runs only on turn
/// settlement and submission boundaries).
pub(in crate::handle) fn read_fold_state(
    state: &HostState,
    router_id: &str,
) -> FoldState {
    let Ok(doc) = load_space_doc(&state.root) else {
        return FoldState::default();
    };
    let probe = probe_live_fold(state, router_id, None);
    if !probe.exists_non_worker {
        return FoldState::default();
    }
    build_fold_state(doc.folds.get(router_id), probe.latest_user.as_ref())
}

pub(in crate::handle) fn request_fold_section_for_router(
    state: &HostState,
    engine: &Engine,
    router_id: &str,
) -> Result<FoldSectionOutcome, &'static str> {
    let outcome = with_space_lock(&state.root, || {
        let mut doc = load_space_doc(&state.root)
            .map_err(|_| "notice.session_storage_failed")?;
        let (probe, reconciled) =
            resolve_pending_in_doc(state, engine, router_id, &mut doc);
        if !probe.exists_non_worker {
            return Err("notice.agent_failed");
        }
        let Some((latest_id, latest_idx)) = probe.latest_user else {
            if reconciled {
                save_space_doc(&state.root, &doc)
                    .map_err(|_| "notice.session_storage_failed")?;
            }
            return Ok((FoldSectionOutcome::EmptySection, reconciled));
        };
        if let Some(entry) = doc.folds.get(router_id) {
            let already_folded =
                entry.boundaries.iter().any(|b| b.end_turn_id == latest_id)
                    || entry
                        .boundaries
                        .last()
                        .is_some_and(|b| latest_idx <= b.end_turn_index);
            if already_folded {
                if reconciled {
                    save_space_doc(&state.root, &doc)
                        .map_err(|_| "notice.session_storage_failed")?;
                }
                return Ok((FoldSectionOutcome::EmptySection, reconciled));
            }
            if let Some(existing) = entry
                .pending
                .as_ref()
                .filter(|p| p.target_turn_id == latest_id)
            {
                let intent: PendingFoldIntent = existing.clone().into();
                return Ok((
                    FoldSectionOutcome::ScheduledForActiveTurn { intent },
                    reconciled,
                ));
            }
        }
        let router_busy_non_internal = !probe.active_turn_is_internal
            && (probe.status.is_busy() || engine.is_active(router_id));
        let entry = doc.folds.entry(router_id.to_owned()).or_default();
        let result = if router_busy_non_internal {
            let intent = PendingFoldIntent {
                target_turn_id: latest_id,
                target_turn_index: latest_idx,
                requested_at_ms: now_ms(),
            };
            entry.pending = Some(intent.clone().into());
            FoldSectionOutcome::ScheduledForActiveTurn { intent }
        } else {
            let boundary = FoldBoundary {
                end_turn_id: latest_id,
                end_turn_index: latest_idx,
                created_at_ms: now_ms(),
            };
            entry.boundaries.push(boundary.clone().into());
            entry.normalize();
            FoldSectionOutcome::Folded { boundary }
        };
        save_space_doc(&state.root, &doc)
            .map_err(|_| "notice.session_storage_failed")?;
        Ok((result, true))
    })
    .map_err(|_| "notice.session_storage_failed")??;

    if outcome.1 {
        state.push_update(AgentUpdate::Session {
            id: router_id.to_owned(),
        });
    }
    Ok(outcome.0)
}
