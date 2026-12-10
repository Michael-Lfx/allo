//! Atomic file persistence via temporary file + rename.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

/// Writes bytes to `path` through a temporary file and rename.
///
/// On Unix the temporary file is created with mode `0o600`. A failed rename
/// leaves an existing destination in place.
///
/// # Errors
///
/// Returns an [`io::Error`] if the directory cannot be created or the file
/// cannot be replaced.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_via_temp_rename(path, bytes, false)
}

/// Rejects symlinks on `path` and on any existing non-system ancestor directory.
///
/// Strips trailing path separators (preserving filesystem roots) so OS
/// `symlink_metadata` calls cannot silently follow a symlink or NTFS junction.
/// Treats [`io::ErrorKind::NotFound`] as absent and fails closed on any other
/// metadata error (such as `PermissionDenied`).
pub fn ensure_no_symlink_components(path: &Path) -> io::Result<()> {
    let normalized = normalize_trailing_separators(path);
    if is_root_or_empty_ancestor(&normalized) {
        return Ok(());
    }
    check_not_symlink(&normalized)?;
    for ancestor in normalized.ancestors().skip(1) {
        if is_root_or_empty_ancestor(ancestor) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if matches!(ancestor.to_str(), Some("/var" | "/tmp" | "/etc")) {
            continue;
        }
        check_not_symlink(ancestor)?;
    }
    Ok(())
}

fn normalize_trailing_separators(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        normalized.push(component.as_os_str());
    }
    normalized
}

fn check_not_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            let is_link = is_symlink_or_link_reparse(path, &meta)?;
            #[cfg(not(windows))]
            let is_link = meta.file_type().is_symlink();
            if is_link {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to follow symlink path '{}'",
                        path.display()
                    ),
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
fn is_symlink_or_link_reparse(
    path: &Path,
    meta: &fs::Metadata,
) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    if meta.file_type().is_symlink() {
        return Ok(true);
    }
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(false);
    }
    match fs::read_link(path) {
        Ok(_) => Ok(true),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
            ) =>
        {
            Err(err)
        }
        // Allow non-link reparse points such as Windows OneDrive cloud placeholders.
        Err(_) => Ok(false),
    }
}

fn is_root_or_empty_ancestor(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return true;
    }
    path.parent().is_none()
}

/// Crash-durable atomic file replacement that rejects symlink destinations.
///
/// Flushes file contents via `File::sync_all` (`F_FULLFSYNC` on macOS) and, on
/// Unix, syncs the parent directory entry before returning. The temporary file
/// handle is explicitly dropped before renaming so Windows callers never hold a
/// lingering file lock after returning.
///
/// # Errors
///
/// Returns [`io::ErrorKind::InvalidInput`] if `path` or an existing ancestor
/// directory is a symlink, or any underlying [`io::Error`] from metadata check,
/// directory creation, write, flush, or rename.
pub fn atomic_write_durable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    ensure_no_symlink_components(path)?;
    write_via_temp_rename(path, bytes, true)
}

fn write_via_temp_rename(
    path: &Path,
    bytes: &[u8],
    sync_parent_dir: bool,
) -> io::Result<()> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("flowy");
    let temporary = path.with_file_name(format!(
        ".{file_name}.{}.{stamp}.{seq}.tmp",
        std::process::id()
    ));

    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);

        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        if sync_parent_dir {
            sync_directory(parent)?;
        }
        #[cfg(not(unix))]
        let _ = sync_parent_dir;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(unix)]
fn sync_directory(dir: &Path) -> io::Result<()> {
    let dir_handle = fs::File::open(dir)?;
    dir_handle.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch_path(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/flowy-test-data")
            .join(format!("{name}-{}-{stamp}.tmp", std::process::id()))
    }

    #[test]
    fn atomic_write_replaces_existing_content() {
        let path = scratch_path("atomic");
        atomic_write(&path, b"first").unwrap();
        atomic_write(&path, b"second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn atomic_write_durable_replaces_and_releases_handle() {
        let path = scratch_path("atomic-durable");
        atomic_write_durable(&path, b"alpha").unwrap();
        atomic_write_durable(&path, b"beta").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "beta");
        let reopened = OpenOptions::new().read(true).write(true).open(&path);
        assert!(reopened.is_ok());
        drop(reopened);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn atomic_write_durable_rejects_leaf_and_parent_symlinks() {
        let root = scratch_path("symlink-dir");
        fs::create_dir_all(&root).unwrap();
        let target_file = root.join("real.txt");
        fs::write(&target_file, b"original").unwrap();
        let leaf_link = root.join("leaf-link.txt");

        #[cfg(unix)]
        let leaf_created = std::os::unix::fs::symlink(&target_file, &leaf_link);
        #[cfg(windows)]
        let leaf_created =
            std::os::windows::fs::symlink_file(&target_file, &leaf_link);

        match leaf_created {
            Ok(()) => {
                let err =
                    atomic_write_durable(&leaf_link, b"hijack").unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
                assert_eq!(
                    fs::read_to_string(&target_file).unwrap(),
                    "original"
                );
            }
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(1314) => {}
            Err(err) => panic!("unexpected symlink_file error: {err}"),
        }

        let target_dir = root.join("real-dir");
        fs::create_dir_all(&target_dir).unwrap();
        let dir_link = root.join("dir-link");

        #[cfg(unix)]
        let dir_created = std::os::unix::fs::symlink(&target_dir, &dir_link);
        #[cfg(windows)]
        let dir_created =
            std::os::windows::fs::symlink_dir(&target_dir, &dir_link);

        match dir_created {
            Ok(()) => {
                let err = atomic_write_durable(
                    &dir_link.join("child.txt"),
                    b"hijack",
                )
                .unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
                assert!(!target_dir.join("child.txt").exists());
            }
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    || err.raw_os_error() == Some(1314) => {}
            Err(err) => panic!("unexpected symlink_dir error: {err}"),
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn ensure_no_symlink_components_rejects_windows_ntfs_junctions_and_allows_regular_dirs()
     {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-core-ntfs-junction-{}-{stamp}",
            std::process::id()
        ));
        let real_sub = root.join("real-target").join("nested");
        fs::create_dir_all(&real_sub).unwrap();
        let real_file = real_sub.join("secret.txt");
        fs::write(&real_file, b"original").unwrap();

        // Positive: ordinary nested directory and file pass cleanly.
        assert!(ensure_no_symlink_components(&real_file).is_ok());

        // Hostile: NTFS directory junction at leaf and as ancestor fails closed.
        let junc = root.join("junc-link");
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junc)
            .arg(root.join("real-target"))
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("invoke cmd mklink /J");
        assert!(
            output.status.success(),
            "mklink /J must succeed on Windows: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let leaf_err = ensure_no_symlink_components(&junc).unwrap_err();
        assert_eq!(leaf_err.kind(), io::ErrorKind::InvalidInput);

        for trailing in [
            format!("{}/", junc.display()),
            format!("{}\\", junc.display()),
        ] {
            let err =
                ensure_no_symlink_components(Path::new(&trailing)).unwrap_err();
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidInput,
                "trailing separator must not bypass junction check: {trailing}"
            );
        }

        let ancestor_err = ensure_no_symlink_components(
            &junc.join("nested").join("secret.txt"),
        )
        .unwrap_err();
        assert_eq!(ancestor_err.kind(), io::ErrorKind::InvalidInput);

        let write_err = atomic_write_durable(
            &junc.join("nested").join("secret.txt"),
            b"pwn",
        )
        .unwrap_err();
        assert_eq!(write_err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(&real_file).unwrap(), "original");

        let _ = fs::remove_dir(&junc);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_no_symlink_components_rejects_unix_dir_symlink_with_trailing_slash()
     {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-core-unix-trailing-{}-{stamp}",
            std::process::id()
        ));
        let real_dir = root.join("real-target");
        fs::create_dir_all(&real_dir).unwrap();
        let link = root.join("link-dir");
        std::os::unix::fs::symlink(&real_dir, &link).unwrap();

        let trailing = PathBuf::from(format!("{}/", link.display()));
        let err = ensure_no_symlink_components(&trailing).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let _ = fs::remove_dir_all(&root);
    }
}
