//! Non-following parent directory pinning, subtree member verification,
//! on-demand file handle lifecycle, and `.flowy/reports/<task_id>/` slot isolation.
//!
//! Uses zero `unsafe` and zero third-party sandbox crates, building directly on
//! `flowy_agent_core::safe_file`, `crate::local_path`, and `flowy_core::persistence`.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use flowy_agent_core::safe_file::{
    PinnedFile, open_pinned_relative_allowing_cloud,
};
use flowy_agent_core::tools::has_reserved_device_component;
use flowy_agent_store::{ContentDigest, TaskId, TaskScopeId, VolumeFileId};
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components,
};
use sha2::{Digest, Sha256};

use crate::local_path::{is_link_or_unsafe_reparse, strip_verbatim_prefix};
use crate::scope::ScopeError;
use crate::scope::volume_probe::{
    VolumeFilesystemInspector, probe_volume_with,
};

const MAX_INVENTORY_DEPTH: usize = 16;
const MAX_INVENTORY_ENTRIES: usize = 4_096;
const HASH_CHUNK_BYTES: usize = 64 * 1024;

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
        self.verify_no_reparse_chain(&norm, true)?;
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
        self.verify_no_reparse_chain(&norm, true)?;
        let full = self.root.join(&norm);
        let lmeta = fs::symlink_metadata(&full)?;
        if !lmeta.is_file() || is_link_or_unsafe_reparse(&full, &lmeta) {
            return Err(ScopeError::SymlinkOrReparseRejected { path: full });
        }
        check_size_cap(&norm, lmeta.len(), max_bytes)?;

        let mut pinned = open_pinned_relative_allowing_cloud(&self.root, &norm)
            .map_err(|err| map_pinned_open_error(&full, err))?;
        let handle_meta = pinned.file.metadata()?;
        if !handle_meta.is_file() {
            return Err(ScopeError::SymlinkOrReparseRejected { path: full });
        }
        check_size_cap(&norm, handle_meta.len(), max_bytes)?;

        let (sha256, byte_len) =
            stream_hash_bounded(&mut pinned.file, &norm, max_bytes)?;
        let volume_file_id = derive_volume_file_id(&full, &handle_meta);
        drop(pinned);

        Ok(PinnedMemberInfo {
            rel_path: norm,
            volume_file_id,
            byte_len,
            sha256,
        })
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

        self.verify_no_reparse_chain(&norm, false)?;
        let full = self.root.join(&norm);
        atomic_write_durable(&full, bytes)?;
        Ok(ContentDigest::from_bytes(bytes))
    }

    /// Verifies that `self.root` and every existing component along `norm_rel`
    /// contain zero symlinks, NTFS junctions, or unsafe reparse points.
    fn verify_no_reparse_chain(
        &self,
        norm_rel: &Path,
        require_leaf_exists: bool,
    ) -> Result<(), ScopeError> {
        let root_meta = fs::symlink_metadata(&self.root)?;
        let bad_root = !root_meta.is_dir()
            || is_link_or_unsafe_reparse(&self.root, &root_meta);
        if bad_root {
            return Err(ScopeError::SymlinkOrReparseRejected {
                path: self.root.clone(),
            });
        }
        #[cfg(unix)]
        if let Some(ref pinned) = self.parent_dir_handle {
            use std::os::unix::fs::MetadataExt;
            let pm = pinned.metadata()?;
            if (pm.dev(), pm.ino()) != (root_meta.dev(), root_meta.ino()) {
                return Err(ScopeError::SymlinkOrReparseRejected {
                    path: self.root.clone(),
                });
            }
        }
        let mut cursor = self.root.clone();
        let comps: Vec<_> = norm_rel.components().collect();
        for (idx, comp) in comps.iter().enumerate() {
            let Component::Normal(part) = comp else {
                return Err(ScopeError::OutOfScope {
                    path: norm_rel.into(),
                });
            };
            cursor.push(part);
            let is_leaf = idx + 1 == comps.len();
            match fs::symlink_metadata(&cursor) {
                Ok(meta) if is_link_or_unsafe_reparse(&cursor, &meta) => {
                    return Err(ScopeError::SymlinkOrReparseRejected {
                        path: cursor,
                    });
                }
                Ok(meta) if !is_leaf && !meta.is_dir() => {
                    return Err(ScopeError::UnsafePath {
                        path: cursor,
                        reason: "intermediate component is not a dir".into(),
                    });
                }
                Ok(_) => {}
                Err(e)
                    if e.kind() == io::ErrorKind::NotFound
                        && !require_leaf_exists =>
                {
                    break;
                }
                Err(e) => return Err(ScopeError::Io(e)),
            }
        }
        Ok(())
    }
}

pub(super) fn normalize_strict_rel_path(
    rel: &Path,
) -> Result<PathBuf, ScopeError> {
    let oos = || ScopeError::OutOfScope {
        path: rel.to_path_buf(),
    };
    let bad = |reason: String| ScopeError::UnsafePath {
        path: rel.to_path_buf(),
        reason,
    };
    let raw = rel.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') || rel.is_absolute() {
        return Err(oos());
    }
    let bad_char = |c: char| c.is_control() || ":/\\<>\"|?*".contains(c);
    let mut out = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| bad("non-utf8 component".into()))?;
                if s.is_empty()
                    || matches!(s, "." | "..")
                    || s.ends_with(['.', ' '])
                    || s.chars().any(bad_char)
                    || has_reserved_device_component(Path::new(part))
                {
                    return Err(bad(format!("unsafe path component '{s}'")));
                }
                out.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => return Err(oos()),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(oos());
    }
    Ok(out)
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
        let handle = OpenOptions::new()
            .access_mode(0)
            .share_mode(3)
            .custom_flags(FLAGS)
            .open(dir)?;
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

fn check_size_cap(path: &Path, obs: u64, cap: u64) -> Result<(), ScopeError> {
    if obs > cap {
        return Err(ScopeError::SizeCeilingExceeded {
            path: path.to_path_buf(),
            observed_bytes: obs,
            ceiling_bytes: cap,
        });
    }
    Ok(())
}

fn stream_hash_bounded(
    file: &mut File,
    rel_path: &Path,
    max_bytes: u64,
) -> Result<(ContentDigest, u64), ScopeError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let (mut hasher, mut buf, mut total) =
        (Sha256::new(), vec![0_u8; HASH_CHUNK_BYTES], 0_u64);
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        check_size_cap(rel_path, total, max_bytes)?;
        hasher.update(&buf[..n]);
    }
    let mut hex = String::with_capacity(64);
    for b in hasher.finalize() {
        hex.push(HEX[usize::from(b >> 4)] as char);
        hex.push(HEX[usize::from(b & 0x0f)] as char);
    }
    Ok((ContentDigest::from_hex(&hex)?, total))
}

fn derive_volume_file_id(
    canonical_path: &Path,
    meta: &fs::Metadata,
) -> VolumeFileId {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let _ = canonical_path;
        VolumeFileId::new(meta.dev(), u128::from(meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        let clean = strip_verbatim_prefix(canonical_path)
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        let vh = Sha256::digest(clean.get(..2).unwrap_or("local").as_bytes());
        let fh = Sha256::digest(clean.as_bytes());
        let (mut vb, mut ib) = ([0_u8; 8], [0_u8; 16]);
        vb.copy_from_slice(&vh[..8]);
        ib.copy_from_slice(&fh[..16]);
        VolumeFileId::new(u64::from_be_bytes(vb), u128::from_be_bytes(ib))
    }
}

fn map_pinned_open_error(path: &Path, err: io::Error) -> ScopeError {
    if err.kind() == io::ErrorKind::InvalidInput {
        ScopeError::SymlinkOrReparseRejected {
            path: path.to_path_buf(),
        }
    } else {
        ScopeError::Io(err)
    }
}
