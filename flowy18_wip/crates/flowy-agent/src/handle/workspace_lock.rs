//! Normalized directory-level read/write lease table for concurrent agent turns.
//!
//! Multiple turns may hold [`WorkspaceAccessMode::Read`] on overlapping
//! directories concurrently, whereas [`WorkspaceAccessMode::Write`] is strictly
//! exclusive against both writers and readers on the same canonicalized path
//! as well as any ancestor/descendant directory (preventing monorepo root vs.
//! sub-package write races). Independent directories (including distinct `Home`
//! session workspaces, distinct project roots, and sibling prefixes like
//! `proj` vs `proj-2`) never contend with one another.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::guards::resolve_deepest_ancestor;
use super::lock;

/// Access mode requested for a workspace directory during an agent turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkspaceAccessMode {
    /// Shared read-only inspection (e.g. Router / read-only analysis turns).
    Read,
    /// Exclusive write access (default for tool-capable agent turns).
    Write,
}

/// Write-lock granularity for a workspace directory lease.
///
/// Defaults fail-closed to [`Self::DirectoryExclusive`]; concurrent writes in
/// the same workspace are allowed ONLY when both leases hold disjoint
/// [`Self::TargetFiles`] sets derived from clean, static single-file paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::handle) enum WorkspaceLockScope {
    #[default]
    DirectoryExclusive,
    TargetFiles(BTreeSet<String>),
}

impl WorkspaceLockScope {
    /// Derives a fail-closed [`WorkspaceLockScope`] from declared `expected_files`.
    ///
    /// Returns [`Self::TargetFiles`] ONLY when `files` is non-empty and every
    /// entry normalizes to a clean workspace-relative single-file path (no
    /// wildcards, `..`, absolute/drive/UNC prefixes, reserved device names, or
    /// bare extension-only specs). Otherwise falls back to
    /// [`Self::DirectoryExclusive`].
    #[cfg(test)]
    #[must_use]
    pub(in crate::handle) fn from_expected_files(files: &[String]) -> Self {
        if files.is_empty() {
            return Self::DirectoryExclusive;
        }
        let mut normalized = BTreeSet::new();
        for raw in files {
            let Some(key) = normalize_target_file_key(raw) else {
                return Self::DirectoryExclusive;
            };
            normalized.insert(key);
        }
        if normalized.is_empty() {
            Self::DirectoryExclusive
        } else {
            Self::TargetFiles(normalized)
        }
    }

    /// Derives a fail-closed [`WorkspaceLockScope`] from declared
    /// `expected_files` validated against `workspace_root`.
    ///
    /// In addition to static path validation (`from_expected_files`), verifies
    /// confinement inside `workspace_root` and inspects every existing prefix
    /// and target segment via `symlink_metadata`. If any existing component is
    /// a symlink or Windows reparse point/junction (or metadata fails with an
    /// unexpected I/O error), fails closed to [`Self::DirectoryExclusive`] so
    /// aliased target files can never bypass disjoint lock conflict checks.
    #[must_use]
    pub(in crate::handle) fn from_expected_files_in_workspace(
        workspace_root: &Path,
        files: &[String],
    ) -> Self {
        if files.is_empty() {
            return Self::DirectoryExclusive;
        }
        let mut normalized = BTreeSet::new();
        for raw in files {
            let Some(raw_segments) = normalize_target_file_segments(raw) else {
                return Self::DirectoryExclusive;
            };
            let trimmed =
                raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
            if !super::guards::confined_to(workspace_root, trimmed) {
                return Self::DirectoryExclusive;
            }
            // Walk original-case normalized segments so mixed-case symlinks on
            // case-sensitive macOS APFS volumes are detected too.
            let mut cursor = workspace_root.to_path_buf();
            for segment in &raw_segments {
                cursor.push(segment);
                match flowy_core::fs::symlink_metadata(&cursor) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink()
                            || super::guards::is_windows_reparse_point(&meta)
                        {
                            return Self::DirectoryExclusive;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        break;
                    }
                    Err(_) => return Self::DirectoryExclusive,
                }
            }
            normalized.insert(fold_target_file_segments(&raw_segments));
        }
        if normalized.is_empty() {
            Self::DirectoryExclusive
        } else {
            Self::TargetFiles(normalized)
        }
    }

    #[must_use]
    pub(in crate::handle) const fn target_files(
        &self,
    ) -> Option<&BTreeSet<String>> {
        match self {
            Self::DirectoryExclusive => None,
            Self::TargetFiles(files) => Some(files),
        }
    }
}

/// Normalizes a workspace-relative single-file path into a canonical POSIX-style
/// lock key (case-folded on Windows/macOS). Returns `None` on any wildcard,
/// traversal, absolute/drive/UNC/device path, directory path, or bare extension spec.
#[must_use]
pub(in crate::handle) fn normalize_target_file_key(
    raw: &str,
) -> Option<String> {
    let segments = normalize_target_file_segments(raw)?;
    Some(fold_target_file_segments(&segments))
}

fn normalize_target_file_segments(raw: &str) -> Option<Vec<String>> {
    let trimmed = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
    if trimmed.is_empty()
        || trimmed.starts_with(['/', '\\', '~'])
        || trimmed.ends_with(['/', '\\'])
        || trimmed.contains(['*', '?', '\0', '[', ']', ':'])
        || crate::local_path::has_unc_or_device_prefix(trimmed)
        || flowy_agent_core::tools::has_reserved_device_component(Path::new(
            trimmed,
        ))
    {
        return None;
    }
    let normalized_slashes = trimmed.replace('\\', "/");
    let mut segments: Vec<String> = Vec::new();
    for component in Path::new(&normalized_slashes).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let seg = part.to_str()?.trim();
                if seg.is_empty() || seg.ends_with(['.', ' ']) {
                    return None;
                }
                segments.push(seg.to_owned());
            }
            Component::Prefix(_)
            | Component::RootDir
            | Component::ParentDir => return None,
        }
    }
    let last = segments.last()?;
    // Reject bare extension-only specs (`.md`, `md`, `markdown`) so only
    // explicit concrete filenames qualify for fine-grained file locking.
    let (stem, ext) = last.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    Some(segments)
}

fn fold_target_file_segments(segments: &[String]) -> String {
    #[cfg(any(windows, target_os = "macos"))]
    {
        segments
            .iter()
            .map(|seg| seg.to_lowercase())
            .collect::<Vec<_>>()
            .join("/")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        segments.join("/")
    }
}

#[derive(Clone, Debug)]
struct ActiveWriteLease {
    lease_id: u64,
    session_id: String,
    scope: WorkspaceLockScope,
}

#[derive(Debug, Default)]
struct LockEntry {
    writers: Vec<ActiveWriteLease>,
    readers: Vec<String>,
}

#[derive(Debug, Default)]
struct WorkspaceLockState {
    next_lease_id: AtomicU64,
    entries: Mutex<HashMap<String, LockEntry>>,
    released_cv: Condvar,
}

/// Thread-safe leaf lock table tracking active workspace leases by normalized
/// directory path.
///
/// Lock ordering: always a leaf lock; never acquire another host mutex while
/// holding `entries`.
#[derive(Clone, Debug, Default)]
pub(super) struct WorkspaceLockTable {
    inner: Arc<WorkspaceLockState>,
}

/// RAII workspace lease that releases its directory lock automatically on drop
/// (including normal completion, cancellation, `WaitingForUser`, or panic).
#[derive(Debug)]
pub(super) struct WorkspaceLease {
    table: WorkspaceLockTable,
    key: String,
    mode: WorkspaceAccessMode,
    lease_id: u64,
    session_id: String,
    released: bool,
}

impl WorkspaceLease {
    /// Eagerly release this workspace lease before scope exit (idempotent).
    pub(super) fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        {
            let mut entries = lock(&self.table.inner.entries);
            if let Some(entry) = entries.get_mut(&self.key) {
                match self.mode {
                    WorkspaceAccessMode::Write => {
                        if let Some(pos) = entry
                            .writers
                            .iter()
                            .position(|w| w.lease_id == self.lease_id)
                        {
                            entry.writers.swap_remove(pos);
                        }
                    }
                    WorkspaceAccessMode::Read => {
                        if let Some(pos) = entry
                            .readers
                            .iter()
                            .position(|holder| holder == &self.session_id)
                        {
                            entry.readers.swap_remove(pos);
                        }
                    }
                }
                if entry.writers.is_empty() && entry.readers.is_empty() {
                    entries.remove(&self.key);
                }
            }
            drop(entries);
        }
        self.table.inner.released_cv.notify_all();
    }
}

impl Drop for WorkspaceLease {
    fn drop(&mut self) {
        self.release();
    }
}

impl WorkspaceLockTable {
    #[must_use]
    pub(super) fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub(super) fn is_empty(&self) -> bool {
        lock(&self.inner.entries).is_empty()
    }

    /// Attempt a non-blocking acquisition for `path` in `mode` with fail-closed
    /// [`WorkspaceLockScope::DirectoryExclusive`] scope.
    #[must_use]
    pub(super) fn try_acquire(
        &self,
        path: &Path,
        mode: WorkspaceAccessMode,
        session_id: &str,
    ) -> Option<WorkspaceLease> {
        self.try_acquire_with_scope(
            path,
            mode,
            WorkspaceLockScope::DirectoryExclusive,
            session_id,
        )
    }

    /// Attempt a non-blocking acquisition for `path` in `mode` and `scope` on
    /// behalf of `session_id`.
    #[must_use]
    pub(super) fn try_acquire_with_scope(
        &self,
        path: &Path,
        mode: WorkspaceAccessMode,
        scope: WorkspaceLockScope,
        session_id: &str,
    ) -> Option<WorkspaceLease> {
        let key = normalize_workspace_key(path);
        let lease_id = self
            .inner
            .next_lease_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let acquired = {
            let mut entries = lock(&self.inner.entries);
            let ok = if has_conflict(&entries, &key, mode, &scope) {
                false
            } else {
                let entry = entries.entry(key.clone()).or_default();
                match mode {
                    WorkspaceAccessMode::Write => {
                        entry.writers.push(ActiveWriteLease {
                            lease_id,
                            session_id: session_id.to_owned(),
                            scope,
                        });
                    }
                    WorkspaceAccessMode::Read => {
                        entry.readers.push(session_id.to_owned());
                    }
                }
                true
            };
            drop(entries);
            ok
        };
        acquired.then(|| WorkspaceLease {
            table: self.clone(),
            key,
            mode,
            lease_id,
            session_id: session_id.to_owned(),
            released: false,
        })
    }

    /// Non-mutating check with fail-closed [`WorkspaceLockScope::DirectoryExclusive`].
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "DirectoryExclusive convenience wrapper is used by workspace_lock unit tests"
        )
    )]
    #[must_use]
    pub(super) fn is_locked_for(
        &self,
        path: &Path,
        mode: WorkspaceAccessMode,
    ) -> bool {
        self.is_locked_for_scope(
            path,
            mode,
            &WorkspaceLockScope::DirectoryExclusive,
        )
    }

    /// Non-mutating check used by queue pre-filtering to skip receipts whose
    /// workspace lease scope would contend.
    #[must_use]
    pub(super) fn is_locked_for_scope(
        &self,
        path: &Path,
        mode: WorkspaceAccessMode,
        scope: &WorkspaceLockScope,
    ) -> bool {
        let key = normalize_workspace_key(path);
        has_conflict(&lock(&self.inner.entries), &key, mode, scope)
    }

    /// Distinct session IDs currently holding a lease that conflicts with
    /// acquiring `path` in `mode` with fail-closed directory-exclusive scope.
    #[cfg(test)]
    #[must_use]
    pub(super) fn conflicting_holders(
        &self,
        path: &Path,
        mode: WorkspaceAccessMode,
    ) -> Vec<String> {
        self.conflicting_holders_for_scope(
            path,
            mode,
            &WorkspaceLockScope::DirectoryExclusive,
        )
    }

    /// Distinct session IDs currently holding a lease that conflicts with
    /// acquiring `path` in `mode` and `scope`.
    #[must_use]
    pub(super) fn conflicting_holders_for_scope(
        &self,
        path: &Path,
        mode: WorkspaceAccessMode,
        scope: &WorkspaceLockScope,
    ) -> Vec<String> {
        let key = normalize_workspace_key(path);
        let entries = lock(&self.inner.entries);
        let mut holders = BTreeSet::new();
        for (existing_key, entry) in entries.iter() {
            if !paths_overlap(&key, existing_key) {
                continue;
            }
            for writer in &entry.writers {
                if mode == WorkspaceAccessMode::Read
                    || write_scopes_conflict(
                        &key,
                        scope,
                        existing_key,
                        &writer.scope,
                    )
                {
                    holders.insert(writer.session_id.clone());
                }
            }
            if mode == WorkspaceAccessMode::Write {
                for reader in &entry.readers {
                    holders.insert(reader.clone());
                }
            }
        }
        drop(entries);
        holders.into_iter().collect()
    }

    /// Wait up to `timeout` on the release condvar until `path` has no
    /// conflicting leases for `mode` and `scope`. Returns `true` if now
    /// conflict-free.
    #[must_use]
    pub(super) fn wait_for_release_step_for_scope(
        &self,
        path: &Path,
        mode: WorkspaceAccessMode,
        scope: &WorkspaceLockScope,
        timeout: Duration,
    ) -> bool {
        let key = normalize_workspace_key(path);
        let deadline = Instant::now() + timeout;
        let mut guard = lock(&self.inner.entries);
        while has_conflict(&guard, &key, mode, scope) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                drop(guard);
                return false;
            }
            let (next, _) = self
                .inner
                .released_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next;
        }
        drop(guard);
        true
    }
}

fn has_conflict(
    entries: &HashMap<String, LockEntry>,
    key: &str,
    mode: WorkspaceAccessMode,
    scope: &WorkspaceLockScope,
) -> bool {
    entries.iter().any(|(existing_key, entry)| {
        paths_overlap(key, existing_key)
            && match mode {
                WorkspaceAccessMode::Write => {
                    !entry.readers.is_empty()
                        || entry.writers.iter().any(|writer| {
                            write_scopes_conflict(
                                key,
                                scope,
                                existing_key,
                                &writer.scope,
                            )
                        })
                }
                WorkspaceAccessMode::Read => !entry.writers.is_empty(),
            }
    })
}

fn write_scopes_conflict(
    req_key: &str,
    req_scope: &WorkspaceLockScope,
    existing_key: &str,
    existing_scope: &WorkspaceLockScope,
) -> bool {
    // Nested ancestor/descendant workspaces stay strictly fail-closed.
    if req_key != existing_key {
        return true;
    }
    match (req_scope, existing_scope) {
        (
            WorkspaceLockScope::TargetFiles(a),
            WorkspaceLockScope::TargetFiles(b),
        ) => target_file_sets_overlap(a, b),
        _ => true,
    }
}

fn target_file_sets_overlap(
    a: &BTreeSet<String>,
    b: &BTreeSet<String>,
) -> bool {
    a.iter().any(|left| {
        b.iter().any(|right| {
            left == right
                || is_rel_ancestor(left, right)
                || is_rel_ancestor(right, left)
        })
    })
}

fn is_rel_ancestor(ancestor: &str, descendant: &str) -> bool {
    descendant.len() > ancestor.len()
        && descendant.starts_with(ancestor)
        && descendant.as_bytes().get(ancestor.len()) == Some(&b'/')
}

fn paths_overlap(a: &str, b: &str) -> bool {
    a == b || is_ancestor_key(a, b) || is_ancestor_key(b, a)
}

fn is_ancestor_key(ancestor: &str, descendant: &str) -> bool {
    if ancestor.is_empty()
        || descendant.len() <= ancestor.len()
        || !descendant.starts_with(ancestor)
    {
        return false;
    }
    #[cfg(windows)]
    let sep = b'\\';
    #[cfg(not(windows))]
    let sep = b'/';
    ancestor.as_bytes().last() == Some(&sep)
        || descendant.as_bytes().get(ancestor.len()) == Some(&sep)
}

/// Normalize a workspace directory path into a canonical map key so equivalent
/// spellings (trailing slashes, `.` / `..`, Windows casing, `\\?\` / `\\?\UNC\`
/// extended prefixes, symlinks/junctions, and not-yet-created subdirectories)
/// always map to the exact same lock bucket.
#[must_use]
pub(super) fn normalize_workspace_key(path: &Path) -> String {
    // Windows may canonicalize `base\.` to an 8.3 short path while resolving
    // `base` to its long spelling. Removing CurDir first keeps both inputs on
    // the same deepest-existing-ancestor path without lexically resolving `..`
    // across junctions or symlinks.
    let without_cur_dir = strip_cur_dir_components(path);
    let resolved = resolve_deepest_ancestor(&without_cur_dir);
    let folded = fold_lexical_components(&resolved);
    let raw = folded.to_string_lossy();
    #[cfg(windows)]
    {
        let lowered = raw.replace('/', "\\").to_lowercase();
        let mut normalized =
            if let Some(unc) = lowered.strip_prefix(r"\\?\unc\") {
                format!(r"\\{unc}")
            } else if let Some(rest) = lowered.strip_prefix(r"\\?\") {
                rest.to_owned()
            } else {
                lowered
            };
        while normalized.len() > 3 && normalized.ends_with('\\') {
            normalized.pop();
        }
        normalized
    }
    #[cfg(not(windows))]
    {
        let mut normalized = raw.into_owned();
        while normalized.len() > 1 && normalized.ends_with('/') {
            normalized.pop();
        }
        normalized
    }
}

fn strip_cur_dir_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        if !matches!(component, Component::CurDir) {
            out.push(component.as_os_str());
        }
    }
    out
}

fn fold_lexical_components(path: &Path) -> PathBuf {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                } else {
                    parts.push(component);
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = PathBuf::new();
    for part in parts {
        out.push(part.as_os_str());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handle::next_stamp;

    #[test]
    fn same_workspace_exclusive_writes_serialize() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-wlock-write-{}", next_stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let table = WorkspaceLockTable::new();

        let lease_a = table
            .try_acquire(&dir, WorkspaceAccessMode::Write, "s-a")
            .expect("first writer acquires");
        assert!(table.is_locked_for(&dir, WorkspaceAccessMode::Write));
        assert!(table.is_locked_for(&dir, WorkspaceAccessMode::Read));
        assert!(
            table
                .try_acquire(&dir, WorkspaceAccessMode::Write, "s-b")
                .is_none(),
            "second writer on same workspace must be refused"
        );
        assert!(
            table
                .try_acquire(&dir, WorkspaceAccessMode::Read, "s-r")
                .is_none(),
            "reader must be refused while writer holds lock"
        );

        drop(lease_a);
        assert!(!table.is_locked_for(&dir, WorkspaceAccessMode::Write));
        let lease_b = table
            .try_acquire(&dir, WorkspaceAccessMode::Write, "s-b")
            .expect("second writer acquires after first drops");
        drop(lease_b);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_workspace_concurrent_reads_succeed_and_block_writer() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-wlock-read-{}", next_stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let table = WorkspaceLockTable::new();

        let r1 = table
            .try_acquire(&dir, WorkspaceAccessMode::Read, "s-r1")
            .expect("reader 1 acquires");
        let r2 = table
            .try_acquire(&dir, WorkspaceAccessMode::Read, "s-r2")
            .expect("reader 2 shares read lock");
        assert!(!table.is_locked_for(&dir, WorkspaceAccessMode::Read));
        assert!(table.is_locked_for(&dir, WorkspaceAccessMode::Write));
        assert!(
            table
                .try_acquire(&dir, WorkspaceAccessMode::Write, "s-w")
                .is_none(),
            "writer must wait until all readers release"
        );

        drop(r1);
        assert!(
            table.is_locked_for(&dir, WorkspaceAccessMode::Write),
            "remaining reader still blocks writer"
        );
        drop(r2);
        assert!(!table.is_locked_for(&dir, WorkspaceAccessMode::Write));
        let writer = table
            .try_acquire(&dir, WorkspaceAccessMode::Write, "s-w")
            .expect("writer acquires once all readers drop");
        drop(writer);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn different_workspaces_acquire_concurrent_write_leases() {
        let base = std::env::temp_dir()
            .join(format!("flowy-wlock-diff-{}", next_stamp()));
        let dir_a = base.join("proj-a");
        let dir_b = base.join("proj-b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let table = WorkspaceLockTable::new();

        let lease_a = table
            .try_acquire(&dir_a, WorkspaceAccessMode::Write, "s-a")
            .expect("writer A acquires");
        let lease_b = table
            .try_acquire(&dir_b, WorkspaceAccessMode::Write, "s-b")
            .expect("writer B acquires independent directory concurrently");
        assert!(table.is_locked_for(&dir_a, WorkspaceAccessMode::Write));
        assert!(table.is_locked_for(&dir_b, WorkspaceAccessMode::Write));

        drop(lease_a);
        assert!(!table.is_locked_for(&dir_a, WorkspaceAccessMode::Write));
        assert!(table.is_locked_for(&dir_b, WorkspaceAccessMode::Write));
        drop(lease_b);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parent_and_child_workspaces_serialize_writes_while_sibling_prefixes_run_concurrently()
     {
        let base = std::env::temp_dir()
            .join(format!("flowy-wlock-nested-{}", next_stamp()));
        let parent = base.join("proj");
        let child = parent.join("packages").join("app");
        let sibling = base.join("proj-2");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let table = WorkspaceLockTable::new();

        // Parent write blocks child write & read, but NOT sibling `proj-2`.
        let parent_write = table
            .try_acquire(&parent, WorkspaceAccessMode::Write, "s-parent")
            .expect("parent writer");
        assert!(table.is_locked_for(&child, WorkspaceAccessMode::Write));
        assert!(table.is_locked_for(&child, WorkspaceAccessMode::Read));
        assert_eq!(
            table.conflicting_holders(&child, WorkspaceAccessMode::Write),
            vec!["s-parent".to_owned()]
        );
        assert!(
            table
                .try_acquire(&child, WorkspaceAccessMode::Write, "s-child")
                .is_none(),
            "child write must be blocked by parent write"
        );
        let sibling_write = table
            .try_acquire(&sibling, WorkspaceAccessMode::Write, "s-sib")
            .expect(
                "sibling prefix `proj-2` must not false-conflict with `proj`",
            );
        drop(sibling_write);
        drop(parent_write);

        // Symmetric: child write blocks parent write!
        let child_write = table
            .try_acquire(&child, WorkspaceAccessMode::Write, "s-child")
            .expect("child writer");
        assert!(table.is_locked_for(&parent, WorkspaceAccessMode::Write));
        assert!(
            table
                .try_acquire(&parent, WorkspaceAccessMode::Write, "s-parent")
                .is_none(),
            "parent write must be blocked by active child write"
        );
        drop(child_write);

        // Nested reads share cleanly and block nested writes until both drop.
        let r_parent = table
            .try_acquire(&parent, WorkspaceAccessMode::Read, "s-rp")
            .expect("parent read");
        let r_child = table
            .try_acquire(&child, WorkspaceAccessMode::Read, "s-rc")
            .expect("child read shares with parent read");
        assert!(
            table
                .try_acquire(&child, WorkspaceAccessMode::Write, "s-w")
                .is_none()
        );
        assert!(
            table
                .try_acquire(&parent, WorkspaceAccessMode::Write, "s-w")
                .is_none()
        );
        drop(r_parent);
        assert!(table.is_locked_for(&parent, WorkspaceAccessMode::Write));
        drop(r_child);
        assert!(!table.is_locked_for(&parent, WorkspaceAccessMode::Write));
        assert!(table.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn drop_releases_entry_even_when_unwinding_from_panic() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-wlock-panic-{}", next_stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let table = WorkspaceLockTable::new();
        let table_clone = table.clone();
        let dir_clone = dir.clone();

        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let _lease = table_clone
                    .try_acquire(&dir_clone, WorkspaceAccessMode::Write, "s-p")
                    .expect("acquire");
                panic!("simulated worker unwind");
            }));
        assert!(outcome.is_err());
        assert!(
            !table.is_locked_for(&dir, WorkspaceAccessMode::Write),
            "RAII Drop must release lease on panic unwind"
        );
        assert!(table.is_empty(), "released lock bucket must be pruned");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn equivalent_spellings_and_trailing_slashes_normalize_to_same_key() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-wlock-norm-{}", next_stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let with_dot = dir.join(".");
        let with_parent = dir.join("sub").join("..");

        let key_plain = normalize_workspace_key(&dir);
        let key_dot = normalize_workspace_key(&with_dot);
        let key_parent = normalize_workspace_key(&with_parent);
        assert_eq!(key_plain, key_dot);
        assert_eq!(key_plain, key_parent);

        #[cfg(windows)]
        {
            let upper = PathBuf::from(format!(
                "{}\\",
                dir.to_string_lossy().to_uppercase().replace('\\', "/")
            ));
            let verbatim = PathBuf::from(format!(r"\\?\{}", dir.display()));
            assert_eq!(key_plain, normalize_workspace_key(&upper));
            assert_eq!(key_plain, normalize_workspace_key(&verbatim));
            // Case-insensitive `\\?\UNC\` / `\\?\unc\` normalization.
            let unc_upper = PathBuf::from(r"\\?\UNC\Server\Share\Repo\");
            let unc_lower = PathBuf::from(r"\\?\unc\server\share\repo");
            let unc_plain = PathBuf::from(r"\\SERVER\SHARE\Repo/");
            assert_eq!(
                normalize_workspace_key(&unc_upper),
                normalize_workspace_key(&unc_lower)
            );
            assert_eq!(
                normalize_workspace_key(&unc_upper),
                normalize_workspace_key(&unc_plain)
            );
            assert!(paths_overlap(r"c:\", r"c:\work\repo"));
            assert!(!paths_overlap(r"c:\", r"d:\work\repo"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nonexistent_subdirectories_resolve_through_deepest_existing_ancestor() {
        let base = std::env::temp_dir()
            .join(format!("flowy-wlock-ancestor-{}", next_stamp()));
        std::fs::create_dir_all(&base).unwrap();
        let future_a = base.join("future").join("nested");
        let future_b = base
            .join(".")
            .join("future")
            .join("x")
            .join("..")
            .join("nested");
        assert_eq!(
            normalize_workspace_key(&future_a),
            normalize_workspace_key(&future_b)
        );

        let table = WorkspaceLockTable::new();
        let lease = table
            .try_acquire(&future_a, WorkspaceAccessMode::Write, "s-1")
            .expect("acquire non-existent path");
        assert!(table.is_locked_for(&future_b, WorkspaceAccessMode::Write));
        // Creating the directory on disk afterwards must still match the same key.
        std::fs::create_dir_all(&future_a).unwrap();
        assert_eq!(
            normalize_workspace_key(&future_a),
            lease.key,
            "key before and after mkdir must remain identical"
        );
        drop(lease);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn nonexistent_dotdot_suffix_still_canonicalizes_ancestor_junction() {
        let base = std::env::temp_dir()
            .join(format!("flowy-wlock-junc-{}", next_stamp()));
        let real = base.join("real");
        let link = base.join("link");
        std::fs::create_dir_all(&real).unwrap();

        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .expect("invoke cmd mklink /J");
        assert!(status.success(), "mklink /J must succeed");

        let link_future = link
            .join(".")
            .join("future")
            .join("x")
            .join("..")
            .join("nested");
        let real_future = real.join("future").join("nested");
        assert_eq!(
            normalize_workspace_key(&link_future),
            normalize_workspace_key(&real_future)
        );

        let table = WorkspaceLockTable::new();
        let _lease = table
            .try_acquire(&real_future, WorkspaceAccessMode::Write, "s-real")
            .expect("acquire real future path");
        assert!(
            table.is_locked_for(&link_future, WorkspaceAccessMode::Write),
            "dotdot suffix under ancestor junction must contend with canonical target"
        );

        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn nonexistent_dotdot_back_to_existing_sibling_re_enables_canonicalization()
    {
        let base = std::env::temp_dir()
            .join(format!("flowy-wlock-reenter-{}", next_stamp()));
        let sub_real = base.join("sub_real");
        std::fs::create_dir_all(&sub_real).unwrap();

        #[cfg(windows)]
        let sub_alias = {
            let alias = base.join("sub_link");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&alias)
                .arg(&sub_real)
                .status()
                .expect("invoke cmd mklink /J");
            assert!(status.success(), "mklink /J must succeed");
            alias
        };
        #[cfg(not(windows))]
        let sub_alias = sub_real.clone();

        let reentered = base
            .join("nonexistent")
            .join("..")
            .join(sub_alias.file_name().unwrap());
        assert_eq!(
            normalize_workspace_key(&reentered),
            normalize_workspace_key(&sub_real)
        );

        #[cfg(windows)]
        let _ = std::fs::remove_dir(&sub_alias);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn w29a_target_files_disjoint_share_same_workspace_while_overlapping_and_exclusive_block()
     {
        let dir = std::env::temp_dir()
            .join(format!("flowy-wlock-target-files-{}", next_stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let table = WorkspaceLockTable::new();

        // Fail-closed derivation checks: empty, wildcards, traversal, absolute,
        // drive-qualified, bare extensions, and directory paths all fall back
        // to DirectoryExclusive.
        for unsafe_specs in [
            vec![],
            vec!["*.md".to_owned()],
            vec!["report?.md".to_owned()],
            vec!["../escape.md".to_owned()],
            vec!["/abs/report.md".to_owned()],
            vec!["C:report.md".to_owned()],
            vec![".md".to_owned()],
            vec!["md".to_owned()],
            vec!["subdir/".to_owned()],
            vec!["sales_summary.md".to_owned(), "*.md".to_owned()],
        ] {
            assert_eq!(
                WorkspaceLockScope::from_expected_files(&unsafe_specs),
                WorkspaceLockScope::DirectoryExclusive,
                "unsafe or vague expected_files must fail closed to DirectoryExclusive: {unsafe_specs:?}"
            );
        }

        let scope_a = WorkspaceLockScope::from_expected_files(&[
            "sales_summary.md".to_owned(),
        ]);
        let scope_b = WorkspaceLockScope::from_expected_files(&[
            "action_items.md".to_owned(),
        ]);
        let scope_a_dup = WorkspaceLockScope::from_expected_files(&[
            "./sales_summary.md".to_owned(),
        ]);
        assert!(scope_a.target_files().is_some());
        assert!(scope_b.target_files().is_some());

        // Disjoint TargetFiles in the SAME workspace acquire concurrently!
        let lease_a = table
            .try_acquire_with_scope(
                &dir,
                WorkspaceAccessMode::Write,
                scope_a.clone(),
                "w-a",
            )
            .expect("worker A acquires sales_summary.md");
        assert!(
            !table.is_locked_for_scope(
                &dir,
                WorkspaceAccessMode::Write,
                &scope_b
            ),
            "disjoint target file must not appear locked"
        );
        let lease_b = table
            .try_acquire_with_scope(
                &dir,
                WorkspaceAccessMode::Write,
                scope_b,
                "w-b",
            )
            .expect("worker B concurrently acquires disjoint action_items.md");

        // Overlapping TargetFiles and DirectoryExclusive stay strictly blocked.
        assert!(
            table.is_locked_for_scope(
                &dir,
                WorkspaceAccessMode::Write,
                &scope_a_dup
            ),
            "overlapping target file must conflict"
        );
        assert!(
            table
                .try_acquire_with_scope(
                    &dir,
                    WorkspaceAccessMode::Write,
                    scope_a_dup,
                    "w-dup",
                )
                .is_none()
        );
        assert!(
            table
                .try_acquire(&dir, WorkspaceAccessMode::Write, "w-excl")
                .is_none(),
            "DirectoryExclusive must conflict with active TargetFiles leases"
        );
        assert!(
            table
                .try_acquire(&dir, WorkspaceAccessMode::Read, "w-read")
                .is_none(),
            "Read lock must conflict with active TargetFiles writers"
        );

        // Path-guard write-scope enforcement blocks out-of-scope writes while
        // allowing declared targets and read_file.
        let targets_a = scope_a.target_files().unwrap();
        assert!(
            crate::handle::guards::check_target_files_write_scope(
                &dir,
                targets_a,
                "write_file",
                &serde_json::json!({ "path": "sales_summary.md" }),
            )
            .is_none()
        );
        assert!(
            crate::handle::guards::check_target_files_write_scope(
                &dir,
                targets_a,
                "read_file",
                &serde_json::json!({ "path": "alpha_data.csv" }),
            )
            .is_none()
        );
        for tool in [
            "write_file",
            "edit_file",
            "create_deck",
            "create_docx",
            "create_xlsx",
        ] {
            let err = crate::handle::guards::check_target_files_write_scope(
                &dir,
                targets_a,
                tool,
                &serde_json::json!({ "path": "action_items.md" }),
            );
            assert!(
                err.as_deref()
                    .is_some_and(|e| e.contains("WRITE_SCOPE_RESTRICTED")),
                "{tool} targeting undeclared file must be blocked fail-closed: {err:?}"
            );
        }

        drop(lease_a);
        assert!(!table.is_empty());
        drop(lease_b);
        assert!(table.is_empty());

        // DirectoryExclusive blocks any TargetFiles lease.
        let excl = table
            .try_acquire(&dir, WorkspaceAccessMode::Write, "w-excl")
            .expect("exclusive acquires after both release");
        assert!(
            table
                .try_acquire_with_scope(
                    &dir,
                    WorkspaceAccessMode::Write,
                    scope_a,
                    "w-a",
                )
                .is_none()
        );
        drop(excl);
        assert!(table.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w29a_target_files_shell_write_fence_and_missing_path_fail_closed() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-wlock-shell-fence-{}", next_stamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let scope = WorkspaceLockScope::from_expected_files_in_workspace(
            &dir,
            &["sales_summary.md".to_owned()],
        );
        let targets = scope.target_files().expect("clean target files");

        // Missing or empty `path` on file-mutating tools MUST fail closed.
        for tool in [
            "write_file",
            "edit_file",
            "create_deck",
            "create_docx",
            "create_xlsx",
        ] {
            for bad_args in [
                serde_json::json!({}),
                serde_json::json!({ "path": "" }),
                serde_json::json!({ "path": "   " }),
            ] {
                let err = crate::handle::guards::check_target_files_write_scope(
                    &dir, targets, tool, &bad_args,
                );
                assert!(
                    err.as_deref()
                        .is_some_and(|e| e.contains("WRITE_SCOPE_RESTRICTED")),
                    "{tool} with missing/empty path must fail closed: {err:?}"
                );
            }
        }

        // Verified read-only PowerShell CSV/date/arithmetic commands pass.
        #[expect(
            clippy::literal_string_with_formatting_args,
            reason = "PowerShell -f format literals intentionally contain {0}/{1:N2} placeholders"
        )]
        let allowed_ps = [
            r"Import-Csv alpha_data.csv | Group-Object city | Select-Object Name, @{N='Total';E={($_.Group | Measure-Object amount -Sum).Sum}}",
            r#"Get-Date -Format "yyyy-MM-dd HH:mm:ss""#,
            "420000+385000",
            "[math]::Round(420000 / 3.0, 2)",
            r#"Get-Content alpha_data.csv | Select-String "Beijing""#,
            r#"Write-Output ("{0}: {1:N2}" -f "Total", 12.34)"#,
        ];
        for command in allowed_ps {
            assert_eq!(
                crate::handle::guards::check_target_files_write_scope(
                    &dir,
                    targets,
                    "powershell",
                    &serde_json::json!({ "command": command }),
                ),
                None,
                "verified read-only PowerShell command must pass under TargetFiles: {command}"
            );
        }

        // Verified read-only bash commands pass.
        for command in [
            "cat alpha_data.csv | wc -l",
            r#"rg "Beijing" alpha_data.csv"#,
            "head -n 20 alpha_data.csv",
        ] {
            assert_eq!(
                crate::handle::guards::check_target_files_write_scope(
                    &dir,
                    targets,
                    "bash",
                    &serde_json::json!({ "command": command }),
                ),
                None,
                "verified read-only bash command must pass under TargetFiles: {command}"
            );
        }

        // Mutating PowerShell/bash commands, redirections, .NET writes, and
        // arbitrary interpreters MUST fail closed with WRITE_SCOPE_RESTRICTED.
        let blocked_ps = [
            "Set-Content action_items.md x",
            "echo x > action_items.md",
            "Remove-Item action_items.md",
            r#"python -c "open('action_items.md','w').write('x')""#,
            "py script.py",
            r"[IO.File]::WriteAllText('action_items.md', 'x')",
            r"Import-Csv alpha_data.csv | ForEach-Object { Set-Content action_items.md x }",
            "Out-String -File action_items.md",
            "Get-Content alpha_data.csv | Tee-Object action_items.md",
            "pwsh -Command 'Set-Content action_items.md x'",
            "node -e 'require(\"fs\").writeFileSync(\"action_items.md\", \"x\")'",
            "",
        ];
        for command in blocked_ps {
            let err = crate::handle::guards::check_target_files_write_scope(
                &dir,
                targets,
                "powershell",
                &serde_json::json!({ "command": command }),
            );
            assert!(
                err.as_deref()
                    .is_some_and(|e| e.contains("WRITE_SCOPE_RESTRICTED")),
                "hostile PowerShell command must fail closed under TargetFiles: {command:?} -> {err:?}"
            );
        }
        for command in [
            "echo x > action_items.md",
            "rm action_items.md",
            "python3 -c 'print(1)'",
            "find . -delete",
            "sort -o action_items.md alpha_data.csv",
        ] {
            let err = crate::handle::guards::check_target_files_write_scope(
                &dir,
                targets,
                "bash",
                &serde_json::json!({ "command": command }),
            );
            assert!(
                err.as_deref()
                    .is_some_and(|e| e.contains("WRITE_SCOPE_RESTRICTED")),
                "hostile bash command must fail closed under TargetFiles: {command:?} -> {err:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn w29a_target_files_symlink_junction_fallback_and_unicode_case_folding() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-wlock-alias-fold-{}", next_stamp()));
        let real_sub = dir.join("real_sub");
        std::fs::create_dir_all(&real_sub).unwrap();

        // 1) Unicode & ASCII case-folding conflict on case-insensitive OSes
        //    (Windows + macOS).
        let table = WorkspaceLockTable::new();
        let upper_unicode =
            WorkspaceLockScope::from_expected_files_in_workspace(
                &dir,
                &["Übung.md".to_owned()],
            );
        let lower_unicode =
            WorkspaceLockScope::from_expected_files_in_workspace(
                &dir,
                &["übung.md".to_owned()],
            );
        let mixed_ascii = WorkspaceLockScope::from_expected_files_in_workspace(
            &dir,
            &["Sales_Summary.md".to_owned()],
        );
        let lower_ascii = WorkspaceLockScope::from_expected_files_in_workspace(
            &dir,
            &["sales_summary.md".to_owned()],
        );
        #[cfg(any(windows, target_os = "macos"))]
        {
            assert_eq!(upper_unicode, lower_unicode);
            assert_eq!(mixed_ascii, lower_ascii);
            let _l1 = table
                .try_acquire_with_scope(
                    &dir,
                    WorkspaceAccessMode::Write,
                    upper_unicode,
                    "w-unicode-1",
                )
                .expect("acquire Übung.md");
            assert!(
                table
                    .try_acquire_with_scope(
                        &dir,
                        WorkspaceAccessMode::Write,
                        lower_unicode,
                        "w-unicode-2",
                    )
                    .is_none(),
                "Unicode case-folded Übung.md vs übung.md must conflict"
            );
            let _l2 = table
                .try_acquire_with_scope(
                    &dir,
                    WorkspaceAccessMode::Write,
                    mixed_ascii,
                    "w-ascii-1",
                )
                .expect("acquire Sales_Summary.md");
            assert!(
                table
                    .try_acquire_with_scope(
                        &dir,
                        WorkspaceAccessMode::Write,
                        lower_ascii,
                        "w-ascii-2",
                    )
                    .is_none(),
                "ASCII case-folded Sales_Summary.md vs sales_summary.md must conflict"
            );
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (
                table,
                upper_unicode,
                lower_unicode,
                mixed_ascii,
                lower_ascii,
            );
        }

        // 2) Symlink / Windows junction prefix MUST fail closed to
        //    DirectoryExclusive so aliased subtrees never bypass locking.
        let link_sub = dir.join("link_sub");
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_sub)
                .arg(&real_sub)
                .status()
                .expect("invoke cmd mklink /J");
            assert!(status.success(), "mklink /J must succeed");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real_sub, &link_sub)
                .expect("create unix symlink");
        }

        assert_eq!(
            WorkspaceLockScope::from_expected_files_in_workspace(
                &dir,
                &["link_sub/report.md".to_owned()],
            ),
            WorkspaceLockScope::DirectoryExclusive,
            "target path traversing a symlink/junction must fail closed to DirectoryExclusive"
        );
        assert!(
            WorkspaceLockScope::from_expected_files_in_workspace(
                &dir,
                &["real_sub/report.md".to_owned()],
            )
            .target_files()
            .is_some(),
            "non-aliased real directory path must still produce TargetFiles"
        );

        #[cfg(windows)]
        let _ = std::fs::remove_dir(&link_sub);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
