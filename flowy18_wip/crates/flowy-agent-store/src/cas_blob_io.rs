//! Non-following CAS blob staging, integrity-verified publishing, atomic
//! corruption repair, and canonical root-key normalization.

use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::fs;
use flowy_core::persistence::ensure_no_symlink_components;

use crate::ids::ContentDigest;
#[cfg(unix)]
use crate::local_file_io::sync_dir_if_unix;
#[cfg(windows)]
use crate::local_file_io::validate_absolute_lexical_path;
use crate::local_file_io::{
    copy_stream_with_sha256, create_private_tmp_file,
    ensure_no_reparse_ancestors, has_unsafe_unc_or_device_prefix,
    is_unsafe_link_metadata, probe_symlink_metadata, remove_readonly_file,
    stream_hash_regular_file,
};
use crate::store_error::{StoreError, StoreResult};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct StagedBlob {
    pub temp_path: PathBuf,
    pub digest: ContentDigest,
    pub byte_len: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    Created,
    ReusedHealthy,
    Repaired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CasDirProbe {
    Found(PathBuf, String),
    NotFound,
    Unverifiable,
}

pub fn reject_unc_or_device_cas_root(path: &Path) -> StoreResult<()> {
    let raw = path.as_os_str().as_encoded_bytes();
    if raw.is_empty() || raw.contains(&0) {
        return Err(StoreError::InvalidCapabilityPath {
            reason: "CAS root path must be non-empty without NUL bytes"
                .to_owned(),
        });
    }
    if has_unsafe_unc_or_device_prefix(raw) {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "UNC or device-namespace CAS root forbidden: '{}'",
                path.display()
            ),
        });
    }
    if !path.is_absolute() {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "CAS root path must be absolute: '{}'",
                path.display()
            ),
        });
    }
    let is_sep = |&b: &u8| b == b'/' || (cfg!(windows) && b == b'\\');
    if raw.split(is_sep).any(|seg| seg == b"..") {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "parent traversal '..' forbidden in CAS root: '{}'",
                path.display()
            ),
        });
    }
    if path
        .components()
        .any(|comp| matches!(comp, Component::ParentDir))
    {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "parent traversal '..' forbidden in CAS root: '{}'",
                path.display()
            ),
        });
    }
    Ok(())
}

pub fn strip_cur_dir_components(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for comp in path.components() {
        if !matches!(comp, Component::CurDir) {
            clean.push(comp.as_os_str());
        }
    }
    clean
}

/// Unified fail-closed path validator shared by `CasStore::open`,
/// `CasStore::collect_garbage_across_roots`, and `reconcile_unique_legacy_roots`.
///
/// Uses OS-native path semantics: Windows rejects reserved device names,
/// trailing dots/spaces, and embedded colons; Unix preserves literal `\` and
/// other legal filename characters while still rejecting relative paths, `..`,
/// NUL bytes, UNC/device prefixes, symlinks, and unsafe reparse points.
pub fn validate_cas_root_path(path: &Path) -> StoreResult<PathBuf> {
    reject_unc_or_device_cas_root(path)?;
    let clean = strip_cur_dir_components(path);
    if clean.as_os_str().is_empty() || !clean.is_absolute() {
        return Err(StoreError::InvalidCapabilityPath {
            reason: format!(
                "CAS root path must be absolute: '{}'",
                path.display()
            ),
        });
    }
    #[cfg(windows)]
    validate_absolute_lexical_path(&clean)
        .map_err(|reason| StoreError::InvalidCapabilityPath { reason })?;
    ensure_no_symlink_components(&clean)?;
    ensure_no_reparse_ancestors(&clean)?;
    Ok(clean)
}

/// Computes an OS-truth canonical identity key for an existing local directory
/// without lossy text case-folding or Unix backslash rewriting.
///
/// - On Windows, `fs::canonicalize` (`GetFinalPathNameByHandleW`) already
///   resolves alternate legal spellings of the same NTFS directory (ASCII/NTFS
///   case aliases, `/` vs `\`, `.`, `\\?\`) to one verbatim path while keeping
///   distinct NTFS directories (such as `U+0130` vs `U+0069 U+0307`) distinct.
/// - On Unix, `fs::canonicalize` (`realpath` / `F_GETPATH`) preserves literal
///   backslashes and OS case semantics while unifying alternate spellings
///   (including macOS `/var` vs `/private/var`).
pub fn canonical_cas_root_key(root: &Path) -> Option<String> {
    let resolved = fs::canonicalize(root).ok()?;
    let resolved_str = resolved.to_str()?;
    if resolved_str.is_empty() || resolved_str.contains('\0') {
        return None;
    }

    #[cfg(windows)]
    {
        let stripped =
            resolved_str.strip_prefix(r"\\?\").unwrap_or(resolved_str);
        let bytes = stripped.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || bytes[2] != b'\\'
        {
            return None;
        }
        let drive = char::from(bytes[0].to_ascii_uppercase());
        let tail = if stripped.len() > 3 {
            stripped[3..].trim_end_matches('\\')
        } else {
            ""
        };
        if tail.is_empty() {
            Some(format!("{drive}:\\"))
        } else {
            Some(format!("{drive}:\\{tail}"))
        }
    }

    #[cfg(not(windows))]
    {
        if !resolved_str.starts_with('/') || resolved_str.starts_with("//") {
            return None;
        }
        let trimmed = resolved_str.trim_end_matches('/');
        if trimmed.is_empty() {
            Some("/".to_owned())
        } else {
            Some(trimmed.to_owned())
        }
    }
}

/// Returns `true` only when `a` and `b` are verified to refer to the exact
/// same existing physical directory on the local filesystem.
pub fn same_physical_dir(a: &Path, b: &Path) -> bool {
    let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) else {
        return false;
    };
    if ca != cb {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
            return false;
        };
        if !ma.is_dir() || !mb.is_dir() {
            return false;
        }
        let dev_same = ma.dev() == mb.dev();
        let ino_same = ma.ino() == mb.ino();
        dev_same && ino_same
    }
    #[cfg(not(unix))]
    {
        fs::symlink_metadata(&ca).is_ok_and(|m| m.is_dir())
    }
}

/// Checks OS-native canonical directory containment (`child_key` inside or equal
/// to `parent_key`) without lossy case-folding or Unix backslash rewriting.
pub fn os_canonical_dir_is_under(child_key: &str, parent_key: &str) -> bool {
    if child_key == parent_key {
        return true;
    }
    #[cfg(windows)]
    {
        if parent_key.ends_with('\\') {
            child_key.starts_with(parent_key)
        } else {
            child_key
                .strip_prefix(parent_key)
                .is_some_and(|rest| rest.starts_with('\\'))
        }
    }
    #[cfg(not(windows))]
    {
        if parent_key == "/" {
            child_key.starts_with('/')
        } else {
            child_key
                .strip_prefix(parent_key)
                .is_some_and(|rest| rest.starts_with('/'))
        }
    }
}

/// Walks upward from `target`'s parent and stops at the innermost `.flowy`
/// directory boundary without ever falling through past a missing, incomplete,
/// or unsafe inner `.flowy` directory.
pub fn find_innermost_cas_dir(target: &Path) -> CasDirProbe {
    let Ok(clean) = validate_cas_root_path(target) else {
        return CasDirProbe::Unverifiable;
    };
    let Some(parent) = clean.parent() else {
        return CasDirProbe::NotFound;
    };
    for ancestor in parent.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let flowy_dir = ancestor.join(".flowy");
        match probe_symlink_metadata(&flowy_dir) {
            Ok(None) => continue,
            Ok(Some(meta))
                if !is_unsafe_link_metadata(&flowy_dir, &meta)
                    && meta.is_dir() => {}
            Ok(Some(_)) | Err(_) => return CasDirProbe::Unverifiable,
        }
        let cas_dir = flowy_dir.join("cas");
        match probe_symlink_metadata(&cas_dir) {
            Ok(None) => return CasDirProbe::NotFound,
            Ok(Some(meta))
                if !is_unsafe_link_metadata(&cas_dir, &meta)
                    && meta.is_dir() =>
            {
                return canonical_cas_root_key(&cas_dir)
                    .map_or(CasDirProbe::Unverifiable, |key| {
                        CasDirProbe::Found(cas_dir, key)
                    });
            }
            Ok(Some(_)) | Err(_) => return CasDirProbe::Unverifiable,
        }
    }
    CasDirProbe::NotFound
}

/// Returns the OS-native canonical key for the deepest existing safe ancestor
/// directory of `target`.
pub fn deepest_existing_dir_key(target: &Path) -> Option<String> {
    let clean = validate_cas_root_path(target).ok()?;
    for ancestor in clean.parent()?.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match probe_symlink_metadata(ancestor) {
            Ok(None) => {}
            Ok(Some(meta))
                if !is_unsafe_link_metadata(ancestor, &meta)
                    && meta.is_dir() =>
            {
                return canonical_cas_root_key(ancestor);
            }
            Ok(Some(_)) | Err(_) => return None,
        }
    }
    None
}

/// Validates an existing safe local CAS directory without creating anything on
/// disk and returns its validated path plus OS-native canonical key.
pub fn probe_existing_safe_cas_dir(
    cas_dir: &Path,
) -> Option<(PathBuf, String)> {
    let clean = validate_cas_root_path(cas_dir).ok()?;
    let meta = probe_symlink_metadata(&clean).ok()??;
    if !meta.is_dir() || is_unsafe_link_metadata(&clean, &meta) {
        return None;
    }
    canonical_cas_root_key(&clean).map(|key| (clean, key))
}

/// Validates an existing safe `<workspace>/.flowy/cas` directory without
/// creating any directories on disk.
pub fn probe_existing_safe_workspace_cas_dir(
    workspace_root: &Path,
) -> Option<(PathBuf, String)> {
    let clean_ws = validate_cas_root_path(workspace_root).ok()?;
    let ws_meta = probe_symlink_metadata(&clean_ws).ok()??;
    if !ws_meta.is_dir() || is_unsafe_link_metadata(&clean_ws, &ws_meta) {
        return None;
    }
    let flowy_dir = clean_ws.join(".flowy");
    let flowy_meta = probe_symlink_metadata(&flowy_dir).ok()??;
    if !flowy_meta.is_dir() || is_unsafe_link_metadata(&flowy_dir, &flowy_meta)
    {
        return None;
    }
    probe_existing_safe_cas_dir(&flowy_dir.join("cas"))
}

/// Walks upward from `target`'s parent to find the innermost safe `.flowy/cas`.
///
/// Stops fail-closed at the first `.flowy` boundary without falling through to
/// any parent workspace.
pub fn find_innermost_safe_cas_dir(target: &Path) -> Option<(PathBuf, String)> {
    match find_innermost_cas_dir(target) {
        CasDirProbe::Found(dir, key) => Some((dir, key)),
        CasDirProbe::NotFound | CasDirProbe::Unverifiable => None,
    }
}

/// Deduplicates existing safe CAS directories using OS-native canonical keys.
///
/// Poisons both sides fail-closed if two distinct physical directories ever
/// collide on the same canonical key.
pub fn dedupe_existing_safe_cas_roots(
    cas_roots: &[PathBuf],
) -> Vec<(PathBuf, String)> {
    let mut seen_by_key: HashMap<String, usize> = HashMap::new();
    let mut poisoned_keys: HashSet<String> = HashSet::new();
    let mut candidates: Vec<(PathBuf, String)> = Vec::new();
    for root in cas_roots {
        let Some((clean, root_key)) = probe_existing_safe_cas_dir(root) else {
            continue;
        };
        if poisoned_keys.contains(&root_key) {
            continue;
        }
        if let Some(&prev_idx) = seen_by_key.get(&root_key) {
            if !same_physical_dir(&candidates[prev_idx].0, &clean) {
                poisoned_keys.insert(root_key);
            }
            continue;
        }
        seen_by_key.insert(root_key.clone(), candidates.len());
        candidates.push((clean, root_key));
    }
    candidates
        .into_iter()
        .filter(|(_, key)| !poisoned_keys.contains(key))
        .collect()
}

pub fn vacate_cas_object(cas_root: &Path, hex: &str) -> Option<PathBuf> {
    let src = cas_root.join(hex);
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cas_root.join(format!(".gc.{}.{seq}.tmp", std::process::id()));
    match fs::rename(&src, &tmp) {
        Ok(()) => Some(tmp),
        Err(_) => None,
    }
}

pub fn stage_stream(
    cas_root: &Path,
    mut r: impl Read,
) -> StoreResult<StagedBlob> {
    ensure_no_symlink_components(cas_root)?;
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cas_root.join(format!(".stage.{}.{seq}.tmp", std::process::id()));
    let res = (|| -> io::Result<StagedBlob> {
        let mut w = create_private_tmp_file(&tmp)?;
        let (digest, byte_len) = copy_stream_with_sha256(&mut r, Some(&mut w))?;
        drop(r);
        w.sync_all()?;
        drop(w);
        let mut perms = fs::metadata(&tmp)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(&tmp, perms)?;
        Ok(StagedBlob {
            temp_path: tmp.clone(),
            digest,
            byte_len,
        })
    })();
    if res.is_err() {
        let _ = remove_readonly_file(&tmp);
    }
    res.map_err(StoreError::Io)
}

pub fn publish_staged(
    staged: &StagedBlob,
    dst: &Path,
    root: &Path,
) -> StoreResult<PublishOutcome> {
    ensure_no_symlink_components(root)?;

    if let Some(meta) = probe_symlink_metadata(dst)? {
        return verify_or_repair_existing_dst(staged, dst, root, &meta);
    }

    match fs::rename(&staged.temp_path, dst) {
        Ok(()) => {
            #[cfg(unix)]
            sync_dir_if_unix(root)?;
            Ok(PublishOutcome::Created)
        }
        Err(rename_err) => {
            if let Some(meta) = probe_symlink_metadata(dst)? {
                return verify_or_repair_existing_dst(staged, dst, root, &meta);
            }
            Err(StoreError::Io(rename_err))
        }
    }
}

fn verify_or_repair_existing_dst(
    staged: &StagedBlob,
    dst: &Path,
    root: &Path,
    meta: &Metadata,
) -> StoreResult<PublishOutcome> {
    let is_link = is_unsafe_link_metadata(dst, meta);
    if is_link || !meta.is_file() {
        let reason = if is_link {
            "destination is a symlink or unsafe reparse point"
        } else {
            "destination is not a regular file"
        };
        return Err(StoreError::CasIntegrityFailed {
            digest: staged.digest.to_hex(),
            reason: reason.to_owned(),
        });
    }

    let mismatch_reason = if meta.len() == staged.byte_len {
        match stream_hash_regular_file(dst) {
            Ok((observed_digest, observed_len))
                if observed_digest == staged.digest
                    && observed_len == staged.byte_len =>
            {
                let _ = remove_readonly_file(&staged.temp_path);
                return Ok(PublishOutcome::ReusedHealthy);
            }
            Ok((observed_digest, observed_len)) => format!(
                "SHA-256 or length mismatch (observed {observed_digest}, len {observed_len})"
            ),
            Err(err) if err.kind() == io::ErrorKind::InvalidInput => {
                return Err(StoreError::CasIntegrityFailed {
                    digest: staged.digest.to_hex(),
                    reason: format!(
                        "destination failed non-following regular-file check: {err}"
                    ),
                });
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                fs::rename(&staged.temp_path, dst)?;
                #[cfg(unix)]
                sync_dir_if_unix(root)?;
                return Ok(PublishOutcome::Created);
            }
            Err(err) => return Err(StoreError::Io(err)),
        }
    } else {
        format!(
            "byte length mismatch (expected {}, observed {})",
            staged.byte_len,
            meta.len()
        )
    };

    tracing::warn!(
        target: "flowy.storage",
        digest = %staged.digest,
        expected_len = staged.byte_len,
        reason = %mismatch_reason,
        "detected corrupted CAS blob; atomically repairing from verified staged file"
    );
    replace_corrupted_regular_file(
        &staged.temp_path,
        dst,
        root,
        staged.digest,
    )?;
    Ok(PublishOutcome::Repaired)
}

fn replace_corrupted_regular_file(
    staged: &Path,
    dst: &Path,
    root: &Path,
    digest: ContentDigest,
) -> StoreResult<()> {
    if let Some(cur_meta) = probe_symlink_metadata(dst)? {
        if is_unsafe_link_metadata(dst, &cur_meta) || !cur_meta.is_file() {
            return Err(StoreError::CasIntegrityFailed {
                digest: digest.to_hex(),
                reason: "destination became a symlink or non-regular file during repair"
                    .to_owned(),
            });
        }
        #[cfg(windows)]
        {
            let mut perms = cur_meta.permissions();
            if perms.readonly() {
                #[expect(
                    clippy::permissions_set_readonly_false,
                    reason = "Windows requires clearing read-only attribute before replacing a corrupted CAS blob"
                )]
                perms.set_readonly(false);
                fs::set_permissions(dst, perms)?;
            }
        }
    }

    match fs::rename(staged, dst) {
        Ok(()) => {
            #[cfg(unix)]
            sync_dir_if_unix(root)?;
            Ok(())
        }
        Err(first_err) => {
            #[cfg(windows)]
            {
                let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
                let backup = root
                    .join(format!(".repair.{}.{seq}.tmp", std::process::id()));
                if fs::rename(dst, &backup).is_ok() {
                    match fs::rename(staged, dst) {
                        Ok(()) => {
                            let _ = remove_readonly_file(&backup);
                            return Ok(());
                        }
                        Err(second_err) => {
                            let _ = fs::rename(&backup, dst);
                            return Err(StoreError::Io(second_err));
                        }
                    }
                }
            }
            #[cfg(not(any(unix, windows)))]
            let _ = root;
            Err(StoreError::Io(first_err))
        }
    }
}
