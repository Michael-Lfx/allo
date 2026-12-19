//! Durable personal-space primary Router binding, section-fold boundary store,
//! cross-window file locking, and per-turn workspace scope tracking.
//!
//! Persisted as `<store_root>/router_space.json` using `flowy_core::fs` and
//! `flowy_core::persistence::atomic_write_durable` (zero raw `std::fs`). Any
//! symlink/junction, non-regular file, corrupt JSON, or future
//! `min_reader_version` fails closed without overwriting disk state.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::{File, TryLockError};
use std::io::{self, BufRead as _, Seek as _, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use flowy_agent_core::{
    Engine, OutboundContextScope, SessionOrigin, SessionRecord, SessionRole,
    SubmissionOutcome, TurnState,
};
use serde::{Deserialize, Serialize};

use crate::handle::{
    AgentUpdate, FoldBoundary, FoldSectionOutcome, FoldState, HostState,
    PendingFoldIntent, PendingFoldResolution, PrimaryRouterStatus, lock,
    now_ms, observer,
};
use crate::index::AgentWorkspace;
use crate::projection::{ChatLine, TurnStatus};

const SPACE_STATE_FILE: &str = "router_space.json";
const SPACE_LOCK_FILE: &str = "router_space.lock";
const CURRENT_SPACE_SCHEMA_VERSION: u32 = 1;
const LOCK_RETRY_ATTEMPTS: usize = 120;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(10);
const MAX_SIDECAR_REPLACE_RETRIES: usize = 4;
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
/// Backed durably by `PendingRouterFollowup::turn_scope` and
/// `SessionRecord::submission_scopes`; the process-local cache accelerates
/// active turns while fresh OS restarts recover directly from disk records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::handle) struct TurnWorkspaceScope {
    pub(in crate::handle) origin: SessionOrigin,
    pub(in crate::handle) workspace: Option<AgentWorkspace>,
}

impl TurnWorkspaceScope {
    pub(in crate::handle) fn project_id(&self) -> Option<String> {
        match &self.origin {
            SessionOrigin::Project { project_id } => project_id
                .clone()
                .filter(|id| !id.trim().is_empty())
                .or_else(|| {
                    self.workspace
                        .as_ref()
                        .map(|ws| ws.project_id.trim())
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                }),
            _ => None,
        }
    }

    pub(in crate::handle) fn from_turn_scope(
        scope: &flowy_agent_core::TurnScope,
    ) -> Self {
        let workspace = match (&scope.origin, &scope.workspace) {
            (SessionOrigin::Project { project_id }, Some(ws)) => {
                Some(AgentWorkspace {
                    project_id: project_id.clone().unwrap_or_default(),
                    root: ws.root.clone(),
                })
            }
            _ => None,
        };
        Self {
            origin: scope.origin.clone(),
            workspace,
        }
    }

    pub(in crate::handle) fn to_turn_scope(
        &self,
    ) -> flowy_agent_core::TurnScope {
        match (&self.origin, &self.workspace) {
            (SessionOrigin::Project { project_id }, Some(ws)) => {
                flowy_agent_core::TurnScope::project(
                    project_id.clone().or_else(|| {
                        (!ws.project_id.trim().is_empty())
                            .then(|| ws.project_id.clone())
                    }),
                    ws.root.clone(),
                )
            }
            (SessionOrigin::Home, None) => flowy_agent_core::TurnScope::home(),
            (origin, ws) => flowy_agent_core::TurnScope {
                origin: origin.clone(),
                workspace: ws.as_ref().map(|w| {
                    flowy_agent_core::SessionWorkspace {
                        root: w.root.clone(),
                    }
                }),
            },
        }
    }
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

/// Owned OS exclusive lock guard backed by the persistent `router_space.lock`
/// sidecar file.
///
/// Dropping the guard closes the file handle so the OS kernel releases the
/// exclusive lock immediately (including on process crash) without ever
/// unlinking `router_space.lock`.
#[derive(Debug)]
pub(in crate::handle) struct LockFileGuard {
    _file: File,
}

fn primary_transaction_mutex(root: &Path) -> Arc<tokio::sync::Mutex<()>> {
    static MUTEXES: OnceLock<
        Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
    > = OnceLock::new();
    let key = normalize_store_root(root);
    let table = MUTEXES.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Arc::clone(
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
    )
}

/// Owned cross-process + in-process exclusive lease for a primary-Router
/// transaction (binding/creation through first-message commit or rollback).
///
/// Unlike the short `router_space.lock` critical sections, this guard stays
/// alive inside `PreparedPrimaryRouter` until the submission/rollback outcome
/// is settled. Dropping it (including on error/crash) releases ownership.
#[derive(Debug)]
pub(in crate::handle) struct PrimaryTransactionLease {
    _local: tokio::sync::OwnedMutexGuard<()>,
    _file: LockFileGuard,
}

fn is_unsafe_metadata(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
        || flowy_core::fs::is_windows_reparse_point(meta)
        || !meta.is_file()
}

fn open_safe_space_lock_sidecar(
    root: &Path,
    lock_path: &Path,
) -> io::Result<File> {
    flowy_core::persistence::ensure_no_symlink_components(lock_path)?;
    flowy_core::fs::create_dir_all(root)?;
    match flowy_core::fs::open_regular_reader(lock_path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            match flowy_core::fs::create_private_tmp_file(lock_path) {
                Ok(created) => {
                    drop(created);
                    flowy_core::fs::open_regular_reader(lock_path)
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    flowy_core::fs::open_regular_reader(lock_path)
                }
                Err(err) => Err(err),
            }
        }
        result => result,
    }
}

#[cfg(unix)]
fn locked_sidecar_matches_path(path: &Path, file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    flowy_core::persistence::ensure_no_symlink_components(path)?;
    let Some(cur_meta) = flowy_core::fs::probe_symlink_metadata(path)? else {
        return Ok(false);
    };
    if is_unsafe_metadata(&cur_meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "router_space.lock became symlink or non-regular file",
        ));
    }
    let locked_meta = file.metadata()?;
    Ok((cur_meta.dev(), cur_meta.ino())
        == (locked_meta.dev(), locked_meta.ino()))
}

#[cfg(not(unix))]
fn locked_sidecar_matches_path(path: &Path, _file: &File) -> io::Result<bool> {
    flowy_core::persistence::ensure_no_symlink_components(path)?;
    let Some(cur_meta) = flowy_core::fs::probe_symlink_metadata(path)? else {
        return Ok(false);
    };
    if is_unsafe_metadata(&cur_meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "router_space.lock became symlink or non-regular file",
        ));
    }
    Ok(true)
}

fn acquire_lock_file_with_budget(
    root: &Path,
    max_attempts: usize,
    retry_delay: Duration,
) -> io::Result<LockFileGuard> {
    let lock_path = space_lock_path(root);
    let attempts = max_attempts.max(1);
    let mut replace_retries = 0_usize;
    for attempt in 0..attempts {
        let file = match open_safe_space_lock_sidecar(root, &lock_path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                replace_retries += 1;
                if replace_retries >= MAX_SIDECAR_REPLACE_RETRIES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "router_space.lock removed repeatedly during open",
                    ));
                }
                continue;
            }
            Err(err) => return Err(err),
        };
        match file.try_lock() {
            Ok(()) => {
                if locked_sidecar_matches_path(&lock_path, &file)? {
                    return Ok(LockFileGuard { _file: file });
                }
                drop(file);
                replace_retries += 1;
                if replace_retries >= MAX_SIDECAR_REPLACE_RETRIES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "router_space.lock replaced repeatedly during lock",
                    ));
                }
            }
            Err(TryLockError::WouldBlock) => {
                drop(file);
                if attempt + 1 < attempts {
                    std::thread::sleep(retry_delay);
                }
            }
            Err(TryLockError::Error(err)) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "timed out waiting for router_space.lock",
    ))
}

fn acquire_lock_file(root: &Path) -> io::Result<LockFileGuard> {
    acquire_lock_file_with_budget(root, LOCK_RETRY_ATTEMPTS, LOCK_RETRY_DELAY)
}

/// Acquires the primary-Router transaction lease honored by every submission
/// path that can publish a first message to the single primary Router.
pub(in crate::handle) fn acquire_primary_transaction_lease(
    root: &Path,
) -> io::Result<PrimaryTransactionLease> {
    let local = primary_transaction_mutex(root);
    let attempts = (LOCK_RETRY_ATTEMPTS * 5).max(1);
    let mut local_guard = None;
    for attempt in 0..attempts {
        match local.clone().try_lock_owned() {
            Ok(guard) => {
                local_guard = Some(guard);
                break;
            }
            Err(_) if attempt + 1 < attempts => {
                std::thread::sleep(LOCK_RETRY_DELAY);
            }
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for in-process primary Router transaction",
                ));
            }
        }
    }
    let Some(local_guard) = local_guard else {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "primary Router transaction lease unavailable",
        ));
    };
    let file = acquire_lock_file_with_budget(root, attempts, LOCK_RETRY_DELAY)?;
    Ok(PrimaryTransactionLease {
        _local: local_guard,
        _file: file,
    })
}

/// Maps a primary-transaction lease acquisition failure to a retryable busy
/// key for contention/timeouts, or the storage key for genuine I/O errors.
pub(in crate::handle) fn primary_lease_error_key(
    err: &io::Error,
) -> &'static str {
    if err.kind() == io::ErrorKind::TimedOut {
        "notice.agent_busy"
    } else {
        "notice.session_storage_failed"
    }
}

/// Runs `f` while holding both the normalized in-process per-root mutex and
/// the persistent cross-process `router_space.lock` OS file lock.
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
    // Release OS exclusive lock before waking in-process root-mutex waiters.
    drop(file_lock);
    drop(in_proc);
    Ok(result)
}

#[cfg(test)]
pub(super) fn acquire_file_lock_with_budget_for_test(
    root: &Path,
    max_attempts: usize,
    retry_delay: Duration,
) -> io::Result<LockFileGuard> {
    acquire_lock_file_with_budget(root, max_attempts, retry_delay)
}

#[cfg(test)]
pub(super) fn with_file_lock_bypass_root_mutex_for_test<R>(
    root: &Path,
    f: impl FnOnce() -> R,
) -> io::Result<R> {
    let file_lock = acquire_lock_file(root)?;
    let result = f();
    drop(file_lock);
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
                for card in &rec.pending_cards {
                    if let Some(origin) = rec.card_origins.get(card.card_id()) {
                        keep.insert((rec.id.clone(), origin.clone()));
                    }
                }
                for staged in &rec.pending_card_resolutions {
                    if let Some(origin) = &staged.origin_message_id {
                        keep.insert((rec.id.clone(), origin.clone()));
                    }
                }
                if let Some(staged) = &rec.pending_card_resolution
                    && let Some(origin) = &staged.origin_message_id
                {
                    keep.insert((rec.id.clone(), origin.clone()));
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

/// Resolves a Router turn's effective workspace scope from the in-memory fast
/// path first, falling back to durable `SessionRecord::submission_scopes` so
/// scope survives OS process restarts, card resumes, and goal continuations.
pub(in crate::handle) fn lookup_turn_workspace_scope_with_record(
    root: &Path,
    parent: &flowy_agent_core::SessionRecord,
    submission_id: Option<&str>,
    origin_message_id: Option<&str>,
) -> Option<TurnWorkspaceScope> {
    if let Some(in_mem) = lookup_turn_workspace_scope(
        root,
        &parent.id,
        submission_id,
        origin_message_id,
    ) {
        return Some(in_mem);
    }
    let durable = submission_id
        .and_then(|sub| parent.submission_scopes.get(sub))
        .or_else(|| {
            origin_message_id
                .and_then(|orig| parent.submission_scopes.get(orig))
        })?;
    Some(TurnWorkspaceScope::from_turn_scope(durable))
}

/// Recovers the full live-validated `TurnScope` for a Router card resume from
/// the host's original card-origin/submission record. Both the durable B1 map
/// and its process-local mirror must agree when present; a hash-only or
/// missing record is rejected instead of borrowing the current Router window.
pub(in crate::handle) fn recover_card_resume_turn_scope(
    root: &Path,
    record: &flowy_agent_core::SessionRecord,
    origin_message_id: Option<&str>,
) -> Result<Option<flowy_agent_core::TurnScope>, &'static str> {
    if record.role != SessionRole::Router {
        return Ok(None);
    }
    let Some(origin) =
        origin_message_id.map(str::trim).filter(|id| !id.is_empty())
    else {
        return Err("project.folder_unavailable");
    };
    let durable = record.submission_scopes.get(origin).cloned();
    let in_memory =
        lookup_turn_workspace_scope(root, &record.id, None, Some(origin))
            .map(|scope| scope.to_turn_scope());
    let scope = match (durable, in_memory) {
        (Some(durable), Some(in_memory)) => {
            let durable_key = canonical_context_scope_key(
                &durable.origin,
                durable.workspace.as_ref().map(|ws| ws.root.as_path()),
            );
            let memory_key = canonical_context_scope_key(
                &in_memory.origin,
                in_memory.workspace.as_ref().map(|ws| ws.root.as_path()),
            );
            if durable_key.is_none() || durable_key != memory_key {
                return Err("project.folder_unavailable");
            }
            durable
        }
        (Some(durable), None) => durable,
        (None, Some(in_memory)) => in_memory,
        (None, None) => return Err("project.folder_unavailable"),
    };
    let verified = match crate::handle::sessions::validate_turn_scope(&scope) {
        Ok(verified) => verified,
        Err(reason) => return Err(reason.notice_key()),
    };
    Ok(Some(verified))
}

/// Computes the canonical, collision-resistant outbound context scope key
/// for a session/turn origin and optional workspace directory.
///
/// - `SessionOrigin::Home` -> `Some("home")` (ignores per-session internal
///   Home sandbox directories so the Home primary Router and Home Workers
///   share one scope without colliding with any project scope).
/// - `SessionOrigin::Project { project_id }` -> `Some("project:v1:<sha256>")`
///   hashing both trimmed `project_id` and normalized `workspace_root` (so
///   same-named project directories under different paths never collide), or
///   `None` when both are absent.
/// - `SessionOrigin::Unknown` -> `None` (fail-closed; never guesses ownership).
#[must_use]
pub fn canonical_context_scope_key(
    origin: &SessionOrigin,
    workspace_root: Option<&Path>,
) -> Option<String> {
    use sha2::{Digest as _, Sha256};

    match origin {
        SessionOrigin::Home => Some("home".to_owned()),
        SessionOrigin::Unknown => None,
        SessionOrigin::Project { project_id } => {
            let pid = project_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty());
            let norm_root = workspace_root
                .map(|root| {
                    normalize_store_root(root).to_string_lossy().into_owned()
                })
                .filter(|root| !root.trim().is_empty());
            let mut hasher = Sha256::new();
            match (pid, norm_root.as_deref()) {
                (Some(id), Some(root)) => {
                    hasher.update(b"id:");
                    hasher.update(id.as_bytes());
                    hasher.update(b"\0root:");
                    hasher.update(root.as_bytes());
                }
                (None, Some(root)) => {
                    hasher.update(b"root:");
                    hasher.update(root.as_bytes());
                }
                (Some(id), None) => {
                    hasher.update(b"id:");
                    hasher.update(id.as_bytes());
                }
                (None, None) => return None,
            }
            let digest = hasher.finalize();
            let mut hex = String::with_capacity(64);
            for byte in digest {
                use std::fmt::Write as _;
                let _ = write!(&mut hex, "{byte:02x}");
            }
            Some(format!("project:v1:{hex}"))
        }
    }
}

#[must_use]
pub(in crate::handle) fn outbound_scope_for_origin(
    origin: &SessionOrigin,
    workspace_root: Option<&Path>,
) -> OutboundContextScope {
    canonical_context_scope_key(origin, workspace_root).map_or(
        OutboundContextScope::UnknownFailClosed,
        OutboundContextScope::Scoped,
    )
}

#[must_use]
pub(in crate::handle) fn child_work_matches_scope(
    work: &super::ChildWorkSummary,
    scope: &OutboundContextScope,
) -> bool {
    let OutboundContextScope::Scoped(target) = scope else {
        return false;
    };
    canonical_context_scope_key(&work.origin, work.workspace_root.as_deref())
        .is_some_and(|key| key == *target)
}

#[must_use]
pub(in crate::handle) fn session_record_matches_scope(
    record: &SessionRecord,
    scope: &OutboundContextScope,
) -> bool {
    let OutboundContextScope::Scoped(target) = scope else {
        return false;
    };
    canonical_context_scope_key(
        &record.origin,
        record.workspace.as_ref().map(|ws| ws.root.as_path()),
    )
    .is_some_and(|key| key == *target)
}

/// Returns `true` when `message_id` has a recorded scope in
/// `router.turn_context_scopes` that explicitly disagrees with `scope` (or
/// when `scope` is `UnknownFailClosed`).
#[must_use]
pub(in crate::handle) fn message_recorded_scope_mismatch(
    router: &SessionRecord,
    message_id: &str,
    scope: &OutboundContextScope,
) -> bool {
    let OutboundContextScope::Scoped(target) = scope else {
        return true;
    };
    let Some(msg) = router.messages.iter().find(|m| m.id == message_id) else {
        return false;
    };
    let recorded = msg
        .turn_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|tid| router.turn_context_scopes.get(tid))
        .or_else(|| router.turn_context_scopes.get(&msg.id))
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    recorded.is_some_and(|recorded_key| recorded_key != target.as_str())
}

pub(in crate::handle) struct RouterTurnScopeQuery<'a> {
    pub(in crate::handle) store_root: &'a Path,
    pub(in crate::handle) core_session: &'a SessionRecord,
    pub(in crate::handle) submission_id: Option<&'a str>,
    pub(in crate::handle) origin_message_id: Option<&'a str>,
}

/// Resolves the confirmed `(OutboundContextScope, workspace_root)` for an
/// internal Router turn that did not arrive with an admitted `TurnScope`.
/// First uses the durable B1 submission/origin scope and its in-memory mirror,
/// then the recorded `origin_message_id` scope for card resume or goal
/// continuation. Anything else fails closed; Router record origin/workspace
/// and the active window are never guessed as a fallback owner.
#[must_use]
pub(in crate::handle) fn resolve_router_turn_scope(
    query: &RouterTurnScopeQuery<'_>,
) -> (OutboundContextScope, Option<PathBuf>) {
    if let Some(ws_scope) = lookup_turn_workspace_scope_with_record(
        query.store_root,
        query.core_session,
        query.submission_id,
        query.origin_message_id,
    ) {
        let ws_root = (ws_scope.origin != SessionOrigin::Home)
            .then(|| ws_scope.workspace.map(|ws| ws.root))
            .flatten();
        let scope =
            outbound_scope_for_origin(&ws_scope.origin, ws_root.as_deref());
        return (scope, ws_root);
    }

    if let Some(origin_id) = query
        .origin_message_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        && let Some(orig_msg) = query
            .core_session
            .messages
            .iter()
            .find(|msg| msg.id == origin_id)
    {
        let recorded = orig_msg
            .turn_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .and_then(|tid| query.core_session.turn_context_scopes.get(tid))
            .or_else(|| query.core_session.turn_context_scopes.get(origin_id))
            .map(String::as_str)
            .map(str::trim)
            .filter(|scope| !scope.is_empty());
        return match recorded {
            Some(key) => {
                let scope = OutboundContextScope::Scoped(key.to_owned());
                let ws_root = (key != "home"
                    && session_record_matches_scope(
                        query.core_session,
                        &scope,
                    ))
                .then(|| {
                    query
                        .core_session
                        .workspace
                        .as_ref()
                        .map(|ws| ws.root.clone())
                })
                .flatten();
                (scope, ws_root)
            }
            None => (OutboundContextScope::UnknownFailClosed, None),
        };
    }

    (OutboundContextScope::UnknownFailClosed, None)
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

const ARCHIVE_PROBE_TAIL_BYTES: u64 = 64 * 1024;
const ARCHIVE_PROBE_CACHE_MAX: usize = 1024;

type ArchiveProbeCacheEntry = (u64, Option<SystemTime>, bool);

fn archive_probe_cache()
-> &'static Mutex<HashMap<PathBuf, ArchiveProbeCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, ArchiveProbeCacheEntry>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_valid_session_log_id(session_id: &str) -> bool {
    !session_id.trim().is_empty()
        && !session_id.contains(['/', '\\', '\0'])
        && session_id != "."
        && session_id != ".."
}

fn log_path_has_committed_activity(log_path: &Path) -> bool {
    #[derive(Deserialize)]
    struct ActivityRecord {
        #[serde(default)]
        messages: Vec<serde_json::Value>,
        #[serde(default)]
        pending_router_followups: Vec<serde_json::Value>,
        #[serde(default)]
        dispatch_requests: BTreeMap<String, serde_json::Value>,
    }
    #[derive(Deserialize)]
    struct ActivityEntry {
        op: String,
        #[serde(default)]
        message: Option<serde_json::Value>,
        #[serde(default)]
        record: Option<ActivityRecord>,
    }
    if flowy_core::persistence::ensure_no_symlink_components(log_path).is_err()
    {
        return true;
    }
    let meta = match flowy_core::fs::probe_symlink_metadata(log_path) {
        Ok(Some(meta)) => meta,
        Ok(None) => return false,
        Err(_) => return true,
    };
    if is_unsafe_metadata(&meta) {
        return true;
    }
    let Ok(file) = flowy_core::fs::open(log_path) else {
        return true;
    };
    for line in io::BufReader::new(file).lines() {
        let Ok(line) = line else {
            return true;
        };
        let Ok(entry) = serde_json::from_str::<ActivityEntry>(&line) else {
            return true;
        };
        if entry.op == "append_message" && entry.message.is_some() {
            return true;
        }
        if matches!(entry.op.as_str(), "snapshot" | "metadata_patch")
            && let Some(rec) = entry.record
            && (!rec.messages.is_empty()
                || !rec.pending_router_followups.is_empty()
                || !rec.dispatch_requests.is_empty())
        {
            return true;
        }
    }
    false
}

/// Returns `true` when `sessions/<session_id>.jsonl` on disk already records
/// committed messages, queued follow-ups, or dispatches (including from
/// another window sharing the same store root), so pre-commit rollback never
/// wipes committed user history.
pub(in crate::handle) fn router_has_committed_activity_on_disk(
    root: &Path,
    session_id: &str,
) -> bool {
    if !is_valid_session_log_id(session_id) {
        return true;
    }
    let log_path =
        flowy_agent_core::SessionIndex::session_log_path(root, session_id);
    log_path_has_committed_activity(&log_path)
}

/// Returns `true` unless BOTH the active and archived logs for `session_id`
/// are confirmed absent. Errors and unsafe path entries return `true`
/// conservatively so a valid non-primary Project/legacy Router receipt is
/// never cancelled merely because it is not `primary_router_id`; callers then
/// either submit it normally or fail closed on storage without silent data
/// loss. A rolled-back fresh Router has had both logs removed and therefore
/// returns `false`, preventing stale receipts from resurrecting it.
pub(in crate::handle) fn router_target_log_exists_on_disk(
    root: &Path,
    session_id: &str,
) -> bool {
    if !is_valid_session_log_id(session_id) {
        return false;
    }
    let active =
        flowy_agent_core::SessionIndex::session_log_path(root, session_id);
    if flowy_core::persistence::ensure_no_symlink_components(&active).is_err() {
        return true;
    }
    match flowy_core::fs::probe_symlink_metadata(&active) {
        Ok(Some(_)) | Err(_) => return true,
        Ok(None) => {}
    }
    let archived = flowy_agent_core::SessionIndex::archived_session_log_path(
        root, session_id,
    );
    if flowy_core::persistence::ensure_no_symlink_components(&archived).is_err()
    {
        return true;
    }
    !matches!(flowy_core::fs::probe_symlink_metadata(&archived), Ok(None))
}

fn restore_or_merge_quarantined_log(active_log: &Path, quarantine: &Path) {
    match flowy_core::fs::probe_symlink_metadata(active_log) {
        Ok(None) => {
            if flowy_core::fs::rename(quarantine, active_log).is_err() {
                tracing::error!(
                    target: "flowy.router",
                    path = %quarantine.display(),
                    "failed to restore quarantined Router log after aborted rollback"
                );
            }
        }
        Ok(Some(_)) => {
            // A concurrent writer recreated the active log after our rename.
            // Preserve both streams in order: original snapshot first, then
            // the appended records from the recreated active path.
            let merged = flowy_core::fs::read(quarantine).and_then(|prefix| {
                flowy_core::fs::read(active_log).map(|tail| {
                    let mut merged = prefix;
                    merged.extend_from_slice(&tail);
                    merged
                })
            });
            if let Ok(bytes) = merged
                && flowy_core::persistence::atomic_write_durable(
                    active_log, &bytes,
                )
                .is_ok()
            {
                let _ = flowy_core::fs::remove_file(quarantine);
            }
        }
        Err(_) => {}
    }
}

/// Atomically claims the fresh Router's JSONL log before destructive rollback.
///
/// The active log is renamed to a private same-directory quarantine first,
/// then the **moved bytes** are scanned for committed activity. This closes
/// the probe-to-delete window: a message appended before the rename moves
/// with the file and aborts rollback; an active log recreated after the rename
/// also aborts rollback and is merged with the original snapshot. Any I/O or
/// parse uncertainty restores the original file and refuses deletion.
pub(in crate::handle) fn claim_fresh_router_log_for_rollback(
    root: &Path,
    session_id: &str,
) -> Result<Option<PathBuf>, ()> {
    if !is_valid_session_log_id(session_id) {
        return Err(());
    }
    let active_log =
        flowy_agent_core::SessionIndex::session_log_path(root, session_id);
    if flowy_core::persistence::ensure_no_symlink_components(&active_log)
        .is_err()
    {
        return Err(());
    }
    match flowy_core::fs::probe_symlink_metadata(&active_log) {
        Ok(None) => return Ok(None),
        Ok(Some(meta)) if !is_unsafe_metadata(&meta) => {}
        Ok(Some(_)) | Err(_) => return Err(()),
    }
    let Some(parent) = active_log.parent() else {
        return Err(());
    };
    if flowy_core::fs::create_dir_all(parent).is_err() {
        return Err(());
    }
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let quarantine = parent.join(format!(
        ".router-rollback-{}-{nanos}.jsonl",
        std::process::id()
    ));
    if flowy_core::persistence::ensure_no_symlink_components(&quarantine)
        .is_err()
        || flowy_core::fs::rename(&active_log, &quarantine).is_err()
    {
        return Err(());
    }
    let active_recreated = !matches!(
        flowy_core::fs::probe_symlink_metadata(&active_log),
        Ok(None)
    );
    if active_recreated || log_path_has_committed_activity(&quarantine) {
        restore_or_merge_quarantined_log(&active_log, &quarantine);
        return Err(());
    }
    Ok(Some(quarantine))
}

/// Returns `true` when `session_id` has been archived on disk (either moved to
/// `sessions/archive/<session_id>.jsonl` or carrying a latest `archived: true`
/// metadata record in `sessions/<session_id>.jsonl`).
///
/// Checking `sessions/archive/<id>.jsonl` in O(1) closes the cross-window
/// rename-before-patch race (never failing open during archive transitions)
/// and caching active `(len, mtime)` avoids scanning multi-MB active logs under
/// `state.live` on hot UI/drain paths.
pub(in crate::handle) fn router_archived_on_disk(
    root: &Path,
    session_id: &str,
) -> bool {
    #[derive(Deserialize)]
    struct LogHeaderRecord {
        #[serde(default)]
        archived: bool,
    }
    #[derive(Deserialize)]
    struct LogHeaderEntry {
        op: String,
        #[serde(default)]
        record: Option<LogHeaderRecord>,
    }
    if !is_valid_session_log_id(session_id) {
        return false;
    }
    let active_log_path =
        flowy_agent_core::SessionIndex::session_log_path(root, session_id);
    let archived_log_path =
        flowy_agent_core::SessionIndex::archived_session_log_path(
            root, session_id,
        );
    if flowy_core::persistence::ensure_no_symlink_components(&active_log_path)
        .is_err()
    {
        return true;
    }
    let Ok(active_meta) =
        flowy_core::fs::probe_symlink_metadata(&active_log_path)
    else {
        return true;
    };

    let Some(meta) = active_meta else {
        // Active log is absent: check archive directory in O(1) without reading
        // JSONL contents so cross-window rename -> metadata_patch transitions
        // and transient read errors fail closed (`true`).
        if flowy_core::persistence::ensure_no_symlink_components(
            &archived_log_path,
        )
        .is_err()
        {
            return true;
        }
        return match flowy_core::fs::probe_symlink_metadata(&archived_log_path)
        {
            // Any entry occupying the archived log path (regular file or an
            // unsafe symlink/directory substitute) is treated as archived:
            // never fail open during or after an archive transition.
            Ok(Some(_)) | Err(_) => true,
            Ok(None) => false,
        };
    };

    if is_unsafe_metadata(&meta) {
        return true;
    }
    let file_len = meta.len();
    let modified = meta.modified().ok();
    if let Some(&(cached_len, cached_mtime, cached_archived)) =
        lock(archive_probe_cache()).get(&active_log_path)
        && cached_len == file_len
        && cached_mtime == modified
    {
        return cached_archived;
    }

    let archived = match flowy_core::fs::open(&active_log_path) {
        Ok(mut file) => {
            let seek_start = file_len.saturating_sub(ARCHIVE_PROBE_TAIL_BYTES);
            let skipped_partial = seek_start > 0
                && file.seek(SeekFrom::Start(seek_start)).is_ok();
            let mut reader = io::BufReader::new(file);
            if skipped_partial {
                let mut discard = String::new();
                let _ = reader.read_line(&mut discard);
            }
            let scan =
                |reader: &mut dyn io::BufRead| -> Result<(bool, bool), ()> {
                    let mut state = false;
                    let mut header = false;
                    for line in reader.lines() {
                        let Ok(line) = line else {
                            return Err(());
                        };
                        // Only actual header records deserialize with the
                        // internally-tagged leading `op`. Message content or
                        // telemetry may legitimately contain the words
                        // "snapshot"/"metadata_patch" as text; those lines
                        // must be ignored rather than treated as corrupt
                        // headers (or worse, as archive state).
                        let trimmed = line.trim_start();
                        if !trimmed.starts_with("{\"op\":\"snapshot\"")
                            && !trimmed
                                .starts_with("{\"op\":\"metadata_patch\"")
                        {
                            continue;
                        }
                        let entry =
                            serde_json::from_str::<LogHeaderEntry>(trimmed)
                                .map_err(|_| ())?;
                        if matches!(
                            entry.op.as_str(),
                            "snapshot" | "metadata_patch"
                        ) {
                            let rec = entry.record.ok_or(())?;
                            state = rec.archived;
                            header = true;
                        } else {
                            // A truncated or forged header-looking line is unsafe.
                            return Err(());
                        }
                    }
                    Ok((state, header))
                };
            let Ok((mut seen_archived, saw_header)) = scan(&mut reader) else {
                return true;
            };
            if skipped_partial && !saw_header {
                // The tail began inside a record larger than the window (or
                // contains only non-header appends after an older patch).
                // Fall back to a full scan rather than guessing archived=false.
                let Ok(mut full) = flowy_core::fs::open(&active_log_path)
                else {
                    return true;
                };
                let mut fallback = io::BufReader::new(&mut full);
                match scan(&mut fallback) {
                    Ok((state, _)) => seen_archived = state,
                    Err(()) => return true,
                }
            }
            seen_archived
        }
        Err(_) => true,
    };

    let mut cache = lock(archive_probe_cache());
    if cache.len() >= ARCHIVE_PROBE_CACHE_MAX {
        cache.clear();
    }
    cache.insert(active_log_path, (file_len, modified, archived));
    archived
}

pub(in crate::handle) fn evaluate_primary_router_status(
    root: &Path,
    live: &HashMap<String, crate::handle::LiveSessionState>,
    doc: &SpaceStateDoc,
) -> PrimaryRouterStatus {
    if let Some(id) = doc.primary_router_id.as_deref() {
        let valid_in_live = live.get(id).is_some_and(|s| {
            s.role == SessionRole::Router
                && !s.archived
                && !router_archived_on_disk(root, id)
        });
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
        .filter(|(id, session)| {
            session.role != SessionRole::Worker
                && !session.archived
                && !router_archived_on_disk(root, id)
        })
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

/// Returns the sole existing active (non-archived) `SessionRole::Router` ID
/// when no active `Standard` or second active `Router` session exists in
/// `live`; otherwise returns `None`.
pub(in crate::handle) fn find_sole_unbound_router(
    root: &Path,
    live: &HashMap<String, crate::handle::LiveSessionState>,
) -> Option<String> {
    let mut found: Option<String> = None;
    for (id, session) in live {
        if session.archived || router_archived_on_disk(root, id) {
            continue;
        }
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
    let changed = with_space_lock(&state.root, || {
        reconcile_pending_fold_under_lease(state, engine, router_id)
    })??;
    if changed {
        state.push_update(AgentUpdate::Session {
            id: router_id.to_owned(),
        });
    }
    Ok(changed)
}

/// Same as [`reconcile_pending_fold`] for a caller that already holds the
/// exclusive `PrimaryTransactionLease` (which owns `router_space.lock`).
/// Re-opening `router_space.lock` from inside the lease self-deadlocks.
pub(in crate::handle) fn reconcile_pending_fold_under_lease(
    state: &HostState,
    engine: &Engine,
    router_id: &str,
) -> io::Result<bool> {
    let mut locked_doc = load_space_doc(&state.root)?;
    let (_, mutated) =
        resolve_pending_in_doc(state, engine, router_id, &mut locked_doc);
    if mutated {
        save_space_doc(&state.root, &locked_doc)?;
        Ok(true)
    } else {
        Ok(false)
    }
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
