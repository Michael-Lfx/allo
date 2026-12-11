//! Non-following parent directory pinning, subtree member verification,
//! on-demand file handle lifecycle, and `.flowy/reports/<task_id>/` slot isolation.
//!
//! Uses zero `unsafe` and zero third-party sandbox crates, building directly on
//! `flowy_agent_core::safe_file`, `crate::local_path`, and `flowy_core::persistence`.

use std::collections::BTreeSet;
use std::fs::File;
#[cfg(not(windows))]
use std::io;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use flowy_agent_core::safe_file::{
    PinnedFile, open_pinned_relative_allowing_cloud,
};
use flowy_agent_store::{ContentDigest, TaskId, TaskScopeId, VolumeFileId};
use flowy_core::fs;
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components,
};

use crate::local_path::{is_link_or_unsafe_reparse, strip_verbatim_prefix};
use crate::scope::ScopeError;
use crate::scope::member_probe::{
    inspect_member_at_root, map_pinned_open_error, normalize_strict_rel_path,
    verify_no_reparse_chain_at,
};
use crate::scope::volume_probe::{
    VolumeFilesystemInspector, probe_volume_with,
};

const MAX_INVENTORY_DEPTH: usize = 16;
const MAX_INVENTORY_ENTRIES: usize = 4_096;

/// Directory pinning strategy for a bound [`TaskScopeGuard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PinMode {
    /// Holds a non-following parent directory handle for the lifetime of the scope.
    ParentDirHandle,
    /// Fallback mode: freezes the initial directory inventory and forbids creating
    /// new subdirectories at runtime.
    FrozenSubtreeInventory,
}

/// Caller identity distinguishing model tools from the trusted host verifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WriteActor {
    ModelTool,
    HostVerifier,
}

/// Verified metadata & digest snapshot of one regular workspace member file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedMemberInfo {
    pub rel_path: PathBuf,
    pub volume_file_id: VolumeFileId,
    pub byte_len: u64,
    pub sha256: ContentDigest,
}

/// Capability guard binding one task to its verified local workspace root.
#[derive(Debug)]
pub struct TaskScopeGuard {
    task_id: TaskId,
    scope_id: TaskScopeId,
    root: PathBuf,
    pin_mode: PinMode,
    parent_dir_handle: Option<File>,
    frozen_dirs: BTreeSet<PathBuf>,
}

impl TaskScopeGuard {
    /// Probes the target volume, rejects symlinks/reparse roots, pins the parent
    /// directory (or freezes subtree directories), and registers `.flowy/reports/<task_id>/`.
    pub fn open(
        task_id: TaskId,
        scope_id: TaskScopeId,
        root_dir: &Path,
        pin_mode: PinMode,
        inspector: &dyn VolumeFilesystemInspector,
    ) -> Result<Self, ScopeError> {
        let volume = probe_volume_with(root_dir, inspector)?;
        let root = strip_verbatim_prefix(&volume.canonical_root);
        ensure_no_symlink_components(&root).map_err(|_| {
            ScopeError::SymlinkOrReparseRejected { path: root.clone() }
        })?;
        let root_meta = fs::symlink_metadata(&root)?;
        if !root_meta.is_dir() || is_link_or_unsafe_reparse(&root, &root_meta) {
            return Err(ScopeError::SymlinkOrReparseRejected { path: root });
        }

        let parent_dir_handle = match pin_mode {
            PinMode::ParentDirHandle => Some(open_pinned_dir_handle(&root)?),
            PinMode::FrozenSubtreeInventory => None,
        };
        let frozen_dirs = snapshot_subtree_dirs(&root);

        Ok(Self {
            task_id,
            scope_id,
            root,
            pin_mode,
            parent_dir_handle,
            frozen_dirs,
        })
    }

    pub const fn task_id(&self) -> &TaskId {
        &self.task_id
    }

    pub const fn scope_id(&self) -> &TaskScopeId {
        &self.scope_id
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub const fn has_open_parent_handle(&self) -> bool {
        self.parent_dir_handle.is_some()
    }

    /// Explicitly drops the pinned parent directory handle immediately.
    pub fn close(mut self) {
        self.parent_dir_handle = None;
    }

    /// Returns `true` if `rel_path` targets any path under `.flowy/reports/`.
    pub fn is_reserved_report_path(rel_path: &Path) -> bool {
        let parts = lexical_normalized_segments(rel_path);
        parts.len() >= 2
            && parts[0].eq_ignore_ascii_case(".flowy")
            && parts[1].eq_ignore_ascii_case("reports")
    }

    /// Returns `true` if `rel_path` targets any `.flowy/` host metadata path
    /// (such as `.flowy/cas/`, `.flowy/reports/`, or runtime DB files).
    pub fn is_reserved_host_metadata_path(rel_path: &Path) -> bool {
        lexical_normalized_segments(rel_path)
            .first()
            .is_some_and(|seg| seg.eq_ignore_ascii_case(".flowy"))
    }

    /// Returns `true` only when `rel_path` targets a file inside this task's
    /// pre-registered `.flowy/reports/<task_id>/...` slot without traversal.
    pub fn is_task_report_slot(&self, rel_path: &Path) -> bool {
        let Ok(norm) = normalize_strict_rel_path(rel_path) else {
            return false;
        };
        let parts: Vec<String> = norm
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        parts.len() >= 4
            && parts[0].eq_ignore_ascii_case(".flowy")
            && parts[1].eq_ignore_ascii_case("reports")
            && parts[2] == self.task_id.as_str()
    }

    /// Opens a workspace member on demand using non-following handle pinning.
    /// Callers must drop [`PinnedFile`] promptly so Windows never holds lingering locks.
    pub fn open_member_read(
        &self,
        rel_path: &Path,
    ) -> Result<PinnedFile, ScopeError> {
        let norm = normalize_strict_rel_path(rel_path)?;
        verify_no_reparse_chain_at(
            &self.root,
            self.parent_dir_handle.as_ref(),
            &norm,
            true,
        )?;
        open_pinned_relative_allowing_cloud(&self.root, &norm)
            .map_err(|err| map_pinned_open_error(&self.root.join(&norm), err))
    }

    /// Reads all bytes of a workspace member and immediately drops the OS handle.
    pub fn read_member_bytes(
        &self,
        rel_path: &Path,
    ) -> Result<Vec<u8>, ScopeError> {
        let mut pinned = self.open_member_read(rel_path)?;
        let mut buf = Vec::new();
        pinned.file.read_to_end(&mut buf)?;
        drop(pinned);
        Ok(buf)
    }

    /// Re-verifies no symlink/reparse injection, size ceiling, and live SHA-256
    /// of one workspace member while dropping the file handle immediately.
    pub fn inspect_member_live(
        &self,
        rel_path: &Path,
        max_bytes: u64,
    ) -> Result<PinnedMemberInfo, ScopeError> {
        let norm = normalize_strict_rel_path(rel_path)?;
        inspect_member_at_root(
            &self.root,
            &norm,
            max_bytes,
            self.parent_dir_handle.as_ref(),
        )
        .map(|(info, _)| info)
    }

    /// Atomically writes `bytes` to `rel_path` enforcing `.flowy/reports/` actor
    /// boundaries, frozen-mode subdir restrictions, symlink checks, and immediate
    /// handle closure.
    pub fn write_member_atomic(
        &self,
        rel_path: &Path,
        bytes: &[u8],
        actor: WriteActor,
    ) -> Result<ContentDigest, ScopeError> {
        if Self::is_reserved_report_path(rel_path) {
            if actor == WriteActor::ModelTool
                || !self.is_task_report_slot(rel_path)
            {
                return Err(ScopeError::ReservedReportSlotDenied {
                    path: rel_path.to_path_buf(),
                });
            }
        } else if actor == WriteActor::ModelTool
            && Self::is_reserved_host_metadata_path(rel_path)
        {
            return Err(ScopeError::PolicyDenied {
                code: "RESERVED_HOST_METADATA_PATH",
                reason: format!(
                    "model tools cannot write inside .flowy/ host metadata: {}",
                    rel_path.display()
                ),
            });
        }

        let norm = normalize_strict_rel_path(rel_path)?;
        if self.pin_mode == PinMode::FrozenSubtreeInventory
            && !(actor == WriteActor::HostVerifier
                && self.is_task_report_slot(&norm))
        {
            let parent_rel =
                norm.parent().map_or_else(PathBuf::new, Path::to_path_buf);
            if !self.frozen_dirs.contains(&parent_rel) {
                return Err(ScopeError::SubdirCreationForbidden {
                    path: parent_rel,
                });
            }
        }

        verify_no_reparse_chain_at(
            &self.root,
            self.parent_dir_handle.as_ref(),
            &norm,
            false,
        )?;
        let full = self.root.join(&norm);
        atomic_write_durable(&full, bytes)?;
        Ok(ContentDigest::from_bytes(bytes))
    }
}

fn lexical_normalized_segments(path: &Path) -> Vec<String> {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let mut stack: Vec<String> = Vec::new();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = stack.pop();
            }
            other => {
                let clean = other.trim_end_matches(['.', ' ']);
                if !clean.is_empty() {
                    stack.push(clean.to_owned());
                }
            }
        }
    }
    stack
}

fn open_pinned_dir_handle(dir: &Path) -> Result<File, ScopeError> {
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const FLAGS: u32 = 0x0200_0000 | 0x0020_0000;
        let mut options = OpenOptions::new();
        options.access_mode(0).share_mode(3).custom_flags(FLAGS);
        let handle = fs::open_with(dir, &options)?;
        let meta = handle.metadata()?;
        if (meta.file_attributes() & 0x0010 == 0)
            || is_link_or_unsafe_reparse(dir, &meta)
        {
            return Err(ScopeError::SymlinkOrReparseRejected {
                path: dir.to_path_buf(),
            });
        }
        Ok(handle)
    }
    #[cfg(unix)]
    {
        use rustix::fs::{CWD, Mode, OFlags, openat};
        let fl = OFlags::RDONLY
            | OFlags::DIRECTORY
            | OFlags::NOFOLLOW
            | OFlags::CLOEXEC;
        let fd = openat(CWD, dir, fl, Mode::empty()).map_err(|e| {
            if matches!(e, rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR)
            {
                ScopeError::SymlinkOrReparseRejected {
                    path: dir.to_path_buf(),
                }
            } else {
                ScopeError::Io(io::Error::from(e))
            }
        })?;
        Ok(File::from(fd))
    }
    #[cfg(not(any(windows, unix)))]
    Err(ScopeError::Io(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported platform for directory handle pinning",
    )))
}

fn snapshot_subtree_dirs(root: &Path) -> BTreeSet<PathBuf> {
    let mut dirs = BTreeSet::new();
    dirs.insert(PathBuf::new());
    let mut stack = vec![(root.to_path_buf(), 0_usize)];
    let mut visited = 0_usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth >= MAX_INVENTORY_DEPTH || visited >= MAX_INVENTORY_ENTRIES {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if visited >= MAX_INVENTORY_ENTRIES {
                break;
            }
            visited += 1;
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_dir() || is_link_or_unsafe_reparse(&path, &meta) {
                continue;
            }
            if let Ok(rel) = path.strip_prefix(root) {
                dirs.insert(rel.to_path_buf());
                stack.push((path, depth + 1));
            }
        }
    }
    dirs
}
