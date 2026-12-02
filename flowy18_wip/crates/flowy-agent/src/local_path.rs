//! Authoritative local filesystem path validation and top-down reparse-point
//! safety shared by `flowy-agent` and `flowy-studio`.
//!
//! Security invariants:
//! - Rejects UNC, verbatim-UNC, device (`\\.\`), non-disk verbatim namespaces,
//!   URLs, relative paths (including drive-relative `C:foo`), NUL bytes, and
//!   Windows reserved device names BEFORE any filesystem syscall.
//! - Walks ancestor directories **top-down** (root to leaf) on ALL platforms
//!   with bounded reparse/symlink hop resolution (`MAX_REPARSE_HOPS = 16`), so
//!   an ancestor junction/symlink pointing at `\\attacker\share` or looping is
//!   caught before OS traversal can trigger outbound SMB/NTLM probes.
//! - Distinguishes link reparse points (symlinks & NTFS junctions readable by
//!   `read_link`) from non-link cloud placeholders (Windows `OneDrive`), keeping
//!   leaf symlinks/junctions blocked while allowing `OneDrive` files/folders.

use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf, Prefix};

const MAX_REPARSE_HOPS: usize = 16;

/// Classification of a filesystem entry's reparse / symlink status.
#[derive(Debug, PartialEq, Eq)]
pub enum LocalReparseKind {
    Regular,
    CloudPlaceholder,
    Link(PathBuf),
    Unsafe,
}

fn strip_windows_unc_prefix(raw: &str) -> Option<&str> {
    let prefix = raw.get(..8)?;
    prefix.eq_ignore_ascii_case(r"\\?\unc\").then(|| &raw[8..])
}

const fn has_disk_drive_root(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Returns `true` when `path` is lexically unsafe before any filesystem syscall.
///
/// Rejects relative paths (including Windows drive-relative `C:foo`), NUL
/// bytes, URI schemes, UNC/verbatim-UNC/device/non-disk verbatim namespace
/// prefixes, and Windows reserved device names.
#[must_use]
pub fn is_unsafe_local_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') || raw.contains("://") {
        return true;
    }
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if !has_disk_drive_root(rest) {
            return true;
        }
    } else if raw.starts_with(r"\\") || raw.starts_with("//") {
        return true;
    }
    if !path.is_absolute() || crate::has_reserved_device_component(path) {
        return true;
    }
    let mut saw_disk_prefix = false;
    let mut saw_root_after_prefix = false;
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                if !matches!(
                    prefix.kind(),
                    Prefix::Disk(_) | Prefix::VerbatimDisk(_)
                ) {
                    return true;
                }
                saw_disk_prefix = true;
            }
            Component::RootDir if saw_disk_prefix => {
                saw_root_after_prefix = true;
            }
            _ => {}
        }
    }
    saw_disk_prefix && !saw_root_after_prefix
}

/// Strips trailing path separators while preserving filesystem roots (`/` and
/// Windows drive roots like `C:\` / `\\?\C:\`), so a trailing slash on a
/// Windows directory junction (`C:\base\junction\`) cannot bypass leaf checks.
fn trim_trailing_separators(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return path.to_path_buf();
    }
    if trimmed.ends_with(':') {
        return PathBuf::from(format!("{trimmed}\\"));
    }
    PathBuf::from(trimmed)
}

fn classify_reparse_result(
    is_symlink: bool,
    is_reparse: bool,
    read_link_result: Option<std::io::Result<PathBuf>>,
) -> LocalReparseKind {
    if !is_reparse {
        return LocalReparseKind::Regular;
    }
    match read_link_result {
        Some(Ok(target)) => LocalReparseKind::Link(target),
        Some(Err(err)) => {
            if is_symlink || err.kind() == std::io::ErrorKind::PermissionDenied
            {
                LocalReparseKind::Unsafe
            } else {
                // Non-link cloud placeholder reparse tags (e.g. OneDrive) are
                // not readable by `read_link` and remain regular files/dirs.
                LocalReparseKind::CloudPlaceholder
            }
        }
        None => LocalReparseKind::Unsafe,
    }
}

/// Classifies `path` using non-following metadata plus `read_link`, allowing
/// Windows `OneDrive` cloud placeholders while distinguishing symlinks and
/// NTFS junctions.
#[must_use]
pub fn classify_local_reparse(
    path: &Path,
    meta: &std::fs::Metadata,
) -> LocalReparseKind {
    let is_symlink = meta.file_type().is_symlink();
    #[cfg(windows)]
    let is_reparse = is_symlink || crate::is_windows_reparse_point(meta);
    #[cfg(not(windows))]
    let is_reparse = is_symlink;

    if !is_reparse {
        return LocalReparseKind::Regular;
    }
    classify_reparse_result(is_symlink, true, Some(std::fs::read_link(path)))
}

/// Returns `true` when `path` is a symlink, readable NTFS junction/mount point,
/// or unreadable/permission-denied symlink (allowing `OneDrive` cloud
/// placeholders through).
#[must_use]
pub fn is_link_or_unsafe_reparse(
    path: &Path,
    meta: &std::fs::Metadata,
) -> bool {
    matches!(
        classify_local_reparse(path, meta),
        LocalReparseKind::Link(_) | LocalReparseKind::Unsafe
    )
}

fn normalize_reparse_target(
    link_path: &Path,
    target: &Path,
) -> Option<PathBuf> {
    let raw = target.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    if raw.is_empty()
        || raw.contains('\0')
        || raw.contains("://")
        || lower.starts_with(r"\??\unc\")
        || lower.starts_with(r"\\?\unc\")
        || lower.starts_with(r"\\.\")
        || raw.starts_with("//")
    {
        return None;
    }
    if let Some(rest) = raw
        .strip_prefix(r"\??\")
        .or_else(|| raw.strip_prefix(r"\\?\"))
    {
        if !has_disk_drive_root(rest) {
            return None;
        }
        let local = PathBuf::from(rest);
        return (!is_unsafe_local_path(&local)).then_some(local);
    }
    if raw.starts_with(r"\\") {
        return None;
    }
    if crate::has_reserved_device_component(target) {
        return None;
    }
    if target.is_absolute() {
        return (!is_unsafe_local_path(target)).then(|| target.to_path_buf());
    }
    // Reject Windows drive-relative targets like `C:foo`.
    if target
        .components()
        .any(|c| matches!(c, Component::Prefix(_)))
    {
        return None;
    }
    let parent = link_path.parent()?;
    let joined = parent.join(target);
    (!is_unsafe_local_path(&joined)).then_some(joined)
}

fn strip_windows_verbatim_local(path: &Path) -> Option<PathBuf> {
    let raw = path.to_string_lossy();
    if strip_windows_unc_prefix(&raw).is_some() {
        return None;
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        let local = PathBuf::from(stripped);
        (!is_unsafe_local_path(&local)).then_some(local)
    } else if !is_unsafe_local_path(path) {
        Some(path.to_path_buf())
    } else {
        None
    }
}

/// Walks `path` strictly top-down (root -> leaf) on all platforms, following
/// safe local ancestor junctions/symlinks up to `MAX_REPARSE_HOPS` while
/// blocking UNC / device / chained-UNC / reserved-device targets before any OS
/// traversal can probe the network, and strictly rejecting leaf symlinks / leaf
/// NTFS junctions.
fn resolve_safe_local(path: &Path, expect_dir: bool) -> Option<PathBuf> {
    if is_unsafe_local_path(path) {
        return None;
    }
    let normalized = trim_trailing_separators(path);
    if is_unsafe_local_path(&normalized) {
        return None;
    }

    let mut pending: VecDeque<PathBuf> = normalized
        .components()
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();
    let mut resolved = PathBuf::new();
    let mut hops: usize = 0;

    while let Some(part) = pending.pop_front() {
        match part.components().next()? {
            Component::Prefix(_) | Component::RootDir => {
                resolved.push(&part);
                continue;
            }
            Component::CurDir => continue,
            Component::ParentDir => {
                if !resolved.pop() {
                    return None;
                }
                continue;
            }
            Component::Normal(name) => {
                if crate::has_reserved_device_component(Path::new(name)) {
                    return None;
                }
                resolved.push(name);
            }
        }

        let meta = std::fs::symlink_metadata(&resolved).ok()?;
        let is_leaf = pending.is_empty();
        match classify_local_reparse(&resolved, &meta) {
            LocalReparseKind::Unsafe => return None,
            LocalReparseKind::Link(target) => {
                if is_leaf {
                    return None;
                }
                hops += 1;
                if hops > MAX_REPARSE_HOPS {
                    return None;
                }
                let next_base = normalize_reparse_target(&resolved, &target)?;
                let mut next_parts: VecDeque<PathBuf> = next_base
                    .components()
                    .map(|c| PathBuf::from(c.as_os_str()))
                    .collect();
                while let Some(tail) = pending.pop_front() {
                    next_parts.push_back(tail);
                }
                pending = next_parts;
                resolved.clear();
            }
            LocalReparseKind::Regular | LocalReparseKind::CloudPlaceholder => {
                if is_leaf {
                    if expect_dir && !meta.is_dir() {
                        return None;
                    }
                    if !expect_dir && !meta.is_file() {
                        return None;
                    }
                }
            }
        }
    }

    if resolved.as_os_str().is_empty() {
        return None;
    }
    let canon = std::fs::canonicalize(&resolved).ok()?;
    let safe = strip_windows_verbatim_local(&canon)?;
    // Inspect `&canon` (extended-length safe on Windows >260 chars) to close
    // TOCTOU swaps between walk and canonicalize.
    let canon_meta = std::fs::symlink_metadata(&canon).ok()?;
    if is_link_or_unsafe_reparse(&canon, &canon_meta) {
        return None;
    }
    if expect_dir {
        canon_meta.is_dir().then_some(safe)
    } else {
        canon_meta.is_file().then_some(safe)
    }
}

/// Validates and canonicalizes a local regular file path.
///
/// Rejects UNC shares, device namespaces, URLs, relative paths,
/// unsafe ancestor reparse targets, and leaf symlinks / NTFS junctions.
#[must_use]
pub fn resolve_safe_local_file(raw: &str) -> Option<PathBuf> {
    resolve_safe_local(Path::new(raw), false)
}

/// Validates and canonicalizes a local directory path for workspaces or OS reveal.
///
/// Rejects URIs, UNC shares, device namespaces, reserved device names, unsafe
/// ancestor reparse targets, and leaf symlinks / NTFS junctions while
/// permitting Windows `OneDrive` cloud placeholders and bounded safe local
/// ancestor junctions.
#[must_use]
pub fn resolve_safe_local_dir(path: &Path) -> Option<PathBuf> {
    resolve_safe_local(path, true)
}

/// Resolves the validated parent directory of a local file path.
///
/// Rejects lexical tricks like `C:\work\payload.exe\x` while allowing files
/// located directly inside a redirected local junction by resolving the
/// canonical file first.
#[must_use]
pub fn resolve_safe_parent_dir(file_path: &str) -> Option<PathBuf> {
    if let Some(safe_file) = resolve_safe_local_file(file_path) {
        let parent =
            safe_file.parent().filter(|p| !p.as_os_str().is_empty())?;
        return resolve_safe_local_dir(parent);
    }
    let path = Path::new(file_path);
    if is_unsafe_local_path(path) {
        return None;
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    resolve_safe_local_dir(parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reparse_classification_allows_onedrive_cloud_placeholder_and_blocks_links()
     {
        assert_eq!(
            classify_reparse_result(false, false, None),
            LocalReparseKind::Regular
        );
        // Windows OneDrive folders carry FILE_ATTRIBUTE_REPARSE_POINT while
        // `is_symlink() == false` and `read_link` fails with non-permission
        // error (e.g. InvalidInput / ERROR_NOT_A_REPARSE_POINT).
        assert_eq!(
            classify_reparse_result(
                false,
                true,
                Some(Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "not a symbolic link or mount point"
                )))
            ),
            LocalReparseKind::CloudPlaceholder
        );
        // Permission-denied reparse points or unreadable symlinks fail closed.
        assert_eq!(
            classify_reparse_result(
                false,
                true,
                Some(Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "access denied"
                )))
            ),
            LocalReparseKind::Unsafe
        );
        assert_eq!(
            classify_reparse_result(
                true,
                true,
                Some(Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "unreadable symlink"
                )))
            ),
            LocalReparseKind::Unsafe
        );
        assert_eq!(
            classify_reparse_result(
                false,
                true,
                Some(Ok(PathBuf::from(r"C:\target")))
            ),
            LocalReparseKind::Link(PathBuf::from(r"C:\target"))
        );
    }

    #[test]
    fn rejects_unsafe_raw_paths_reserved_devices_and_verbatim_unc() {
        for raw in [
            "",
            "relative/dir",
            "C:",
            r"C:relative.txt",
            r"\\fileserver\share\workspace",
            r"\\?\UNC\fileserver\share\workspace",
            r"\\?\unc\fileserver\share\workspace",
            r"\\?\PIPE\flowy",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\a",
            r"\\.\PIPE\flowy",
            "//fileserver/share/workspace",
            "file:///C:/Users/alice/workspace",
            "https://example.com/workspace",
            r"C:\tmp\CON",
            r"C:\tmp\NUL",
            r"C:\tmp\AUX",
            r"C:\tmp\PRN",
            r"C:\tmp\COM1",
            r"C:\tmp\LPT9",
            r"C:\tmp\NUL.txt",
        ] {
            assert!(
                is_unsafe_local_path(Path::new(raw)),
                "expected unsafe path rejection for {raw:?}"
            );
            assert!(resolve_safe_local_dir(Path::new(raw)).is_none());
            assert!(resolve_safe_local_file(raw).is_none());
            assert!(resolve_safe_parent_dir(raw).is_none());
        }
        assert!(
            strip_windows_verbatim_local(Path::new(
                r"\\?\UNC\fileserver\share\report.txt"
            ))
            .is_none()
        );
        assert!(
            strip_windows_verbatim_local(Path::new(
                r"\\?\unc\fileserver\share\report.txt"
            ))
            .is_none()
        );
        #[cfg(windows)]
        assert_eq!(
            strip_windows_verbatim_local(Path::new(r"\\?\C:\项目\报告.md")),
            Some(PathBuf::from(r"C:\项目\报告.md"))
        );
        #[cfg(not(windows))]
        {
            assert!(
                strip_windows_verbatim_local(Path::new(r"\\?\C:\项目\报告.md"))
                    .is_none()
            );
            assert_eq!(
                strip_windows_verbatim_local(Path::new("/tmp/flowy/report.md")),
                Some(PathBuf::from("/tmp/flowy/report.md"))
            );
        }
        assert_eq!(
            trim_trailing_separators(Path::new(r"C:\")),
            PathBuf::from(r"C:\")
        );
        assert_eq!(
            trim_trailing_separators(Path::new(r"C:\base\junction\")),
            PathBuf::from(r"C:\base\junction")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_reparse_target_guard_blocks_unc_device_and_drive_relative() {
        let dummy = Path::new(r"C:\base\link");
        for bad in [
            r"\??\UNC\fileserver\share",
            r"\\?\unc\fileserver\share",
            r"\\fileserver\share",
            r"\\.\PIPE\flowy",
            r"\??\PIPE\flowy",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1",
            r"C:\tmp\CON",
            r"C:relative_dir",
        ] {
            assert!(
                normalize_reparse_target(dummy, Path::new(bad)).is_none(),
                "expected reparse target rejection for {bad:?}"
            );
        }
        for good in [r"C:\Users\alice\AppData", r"\??\C:\Users\alice\OneDrive"]
        {
            assert!(
                normalize_reparse_target(dummy, Path::new(good)).is_some(),
                "expected local reparse target to be allowed: {good:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_ancestor_symlink_loop_and_leaf_symlink_are_rejected() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join(format!(
            "flowy-unix-local-path-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let real = base.join("real");
        let nested = real.join("nested");
        std::fs::create_dir_all(&nested).expect("create test dirs");

        let ancestor_link = base.join("anc");
        std::os::unix::fs::symlink(&real, &ancestor_link)
            .expect("create ancestor symlink");
        assert!(
            resolve_safe_local_dir(&ancestor_link.join("nested")).is_some()
        );
        assert!(resolve_safe_local_dir(&ancestor_link).is_none());

        let loop_a = base.join("loop_a");
        let loop_b = base.join("loop_b");
        std::os::unix::fs::symlink(&loop_b, &loop_a).expect("loop a");
        std::os::unix::fs::symlink(&loop_a, &loop_b).expect("loop b");
        assert!(resolve_safe_local_dir(&loop_a.join("child")).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }
}
