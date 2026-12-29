//! Atomic file persistence via temporary file + rename.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

/// Converts long absolute local Windows paths (`>= 240` bytes, non-UNC,
/// non-verbatim, without `..`) into extended-length `\\?\` paths so Win32
/// file APIs succeed past the legacy 260-character `MAX_PATH` limit.
///
/// Returns `path.to_path_buf()` unchanged on non-Windows platforms or when the
/// path is short, relative, already verbatim/UNC, or contains `..`.
#[must_use]
pub fn windows_extended_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};

        if let Some(raw) = path.to_str()
            && path.is_absolute()
            && !raw.starts_with(r"\\")
            && !raw.starts_with("//")
            && raw.len() >= 240
            && matches!(
                path.components().next(),
                Some(Component::Prefix(prefix))
                    if matches!(prefix.kind(), Prefix::Disk(_))
            )
            && !path.components().any(|c| matches!(c, Component::ParentDir))
        {
            let mut normalized = PathBuf::new();
            for component in path.components() {
                if !matches!(component, Component::CurDir) {
                    normalized.push(component.as_os_str());
                }
            }
            let cleaned = normalized.to_string_lossy().replace('/', r"\");
            return PathBuf::from(format!(r"\\?\{cleaned}"));
        }
    }
    path.to_path_buf()
}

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
    write_via_temp(path, bytes, Publish::Replace, || Ok(()))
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
    let os_path = windows_extended_path(path);
    match fs::symlink_metadata(&os_path) {
        Ok(meta) => {
            #[cfg(windows)]
            let is_link = is_symlink_or_link_reparse(&os_path, &meta)?;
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
    if meta.file_type().is_symlink() {
        return Ok(true);
    }
    if !crate::fs::is_windows_reparse_point(meta) {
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
    atomic_write_durable_guarded(path, bytes, || Ok(())).map_err(|e| match e {
        ReplaceError::NotReplaced(err) | ReplaceError::DirectorySync(err) => {
            err
        }
    })
}

/// A failure after rename must not be recorded as an aborted mutation.
#[derive(Debug)]
pub enum ReplaceError {
    NotReplaced(io::Error),
    DirectorySync(io::Error),
}

/// As [`atomic_write_durable`], acquiring a permit after closing the flushed
/// temporary file and holding it across the rename only.
///
/// # Errors
/// Denial leaves the target untouched and follows normal temporary cleanup.
/// A directory sync failure is reported separately once the target is visible.
pub fn atomic_write_durable_guarded<G>(
    path: &Path,
    bytes: &[u8],
    acquire: impl FnOnce() -> io::Result<G>,
) -> Result<(), ReplaceError> {
    ensure_no_symlink_components(path).map_err(ReplaceError::NotReplaced)?;
    let mut replaced = false;
    write_via_temp(path, bytes, Publish::DurableReplace(&mut replaced), acquire)
        .map_err(|err| {
            if replaced {
                ReplaceError::DirectorySync(err)
            } else {
                ReplaceError::NotReplaced(err)
            }
        })
}

/// A visible target must not be treated as an aborted write by WAL callers.
#[derive(Debug)]
pub enum CreateError {
    NotCreated(io::Error),
    Cleanup(io::Error),
    DirectorySync(io::Error),
}

/// Publish a fully written file only if its name is still free.
///
/// # Errors
/// Distinguishes failure before publication from cleanup and durability failures.
pub fn atomic_create_durable(
    path: &Path,
    bytes: &[u8],
) -> Result<(), CreateError> {
    create_with_cleanup(path, bytes, |temp| fs::remove_file(temp))
}

fn create_with_cleanup(
    path: &Path,
    bytes: &[u8],
    cleanup: fn(&Path) -> io::Result<()>,
) -> Result<(), CreateError> {
    ensure_no_symlink_components(path).map_err(CreateError::NotCreated)?;
    let mut stage = CreateStage::BeforeLink;
    write_via_temp(path, bytes, Publish::Create(&mut stage, cleanup), || Ok(()))
        .map_err(|err| match stage {
            CreateStage::BeforeLink => CreateError::NotCreated(err),
            CreateStage::Linked => CreateError::Cleanup(err),
            CreateStage::Unlinked => CreateError::DirectorySync(err),
        })
}

enum CreateStage {
    BeforeLink,
    Linked,
    Unlinked,
}
enum Publish<'a> {
    Replace,
    DurableReplace(&'a mut bool),
    Create(&'a mut CreateStage, fn(&Path) -> io::Result<()>),
}

fn write_via_temp<G>(
    path: &Path,
    bytes: &[u8],
    publish: Publish<'_>,
    acquire: impl FnOnce() -> io::Result<G>,
) -> io::Result<()> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let parent_os = windows_extended_path(parent);
    fs::create_dir_all(&parent_os)?;
    let target_os = windows_extended_path(path);

    let (temporary_os, mut file) = {
        let mut attempt = 0_u8;
        loop {
            let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
            let temporary = path.with_file_name(format!(
                ".flw.{:x}.{seq:x}.tmp",
                std::process::id()
            ));
            let temp_os = windows_extended_path(&temporary);
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                options.mode(0o600);
            }
            match options.open(&temp_os) {
                Ok(opened) => break (temp_os, opened),
                Err(err)
                    if err.kind() == io::ErrorKind::AlreadyExists
                        && attempt < 8 =>
                {
                    attempt += 1;
                }
                Err(err) => return Err(err),
            }
        }
    };

    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);

        #[cfg(unix)]
        let durable = !matches!(publish, Publish::Replace);
        if let Publish::Create(stage, cleanup) = publish {
            // A metadata check followed by rename could clobber a concurrent save.
            fs::hard_link(&temporary_os, &target_os)?;
            *stage = CreateStage::Linked;
            cleanup(&temporary_os)?;
            *stage = CreateStage::Unlinked;
        } else {
            let _permit = acquire()?;
            fs::rename(&temporary_os, &target_os)?;
            if let Publish::DurableReplace(replaced) = publish {
                *replaced = true;
            }
        }
        #[cfg(unix)]
        if durable {
            sync_directory(parent)?;
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary_os);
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
    fn atomic_create_has_one_winner_and_never_replaces_it() {
        let path = scratch_path("competing-create");
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let path = &path;
            let start = &start;
            let writers =
                [b"first".as_slice(), b"second".as_slice()].map(|bytes| {
                    scope.spawn(move || {
                        start.wait();
                        (bytes, atomic_create_durable(path, bytes))
                    })
                });
            let results = writers.map(|writer| writer.join().unwrap());
            assert_eq!(results.iter().filter(|(_, r)| r.is_ok()).count(), 1);
            for (bytes, result) in results {
                match result {
                    Ok(()) => assert_eq!(fs::read(path).unwrap(), bytes),
                    Err(CreateError::NotCreated(e)) => {
                        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
                    }
                    other => panic!("unexpected create outcome: {other:?}"),
                }
            }
        });
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn atomic_create_reports_visible_target_on_cleanup_failure() {
        let path = scratch_path("cleanup");
        let result = create_with_cleanup(&path, b"visible", |_| {
            Err(io::Error::other("cleanup"))
        });
        assert!(matches!(result, Err(CreateError::Cleanup(_))));
        assert_eq!(fs::read(&path).unwrap(), b"visible");
        fs::remove_file(path).unwrap();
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
    fn replacement_permit_lives_across_rename_and_denial_cleans_temp() {
        struct Permit<'a>(&'a Path);
        impl Drop for Permit<'_> {
            fn drop(&mut self) {
                assert_eq!(fs::read(self.0).unwrap(), b"published");
            }
        }
        let dir = scratch_path("guarded");
        let path = dir.join("target");
        atomic_write_durable(&path, b"original").unwrap();
        let denied = atomic_write_durable_guarded(&path, b"denied", || {
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
            Err::<(), _>(io::Error::other("revoked"))
        });
        assert!(matches!(denied, Err(ReplaceError::NotReplaced(_))));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        atomic_write_durable_guarded(&path, b"published", || {
            assert_eq!(fs::read(&path).unwrap(), b"original");
            Ok(Permit(&path))
        })
        .unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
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
                assert!(
                    !crate::fs::exists(target_dir.join("child.txt")).unwrap()
                );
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
            "flowy-platform-ntfs-junction-{}-{stamp}",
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

    #[cfg(windows)]
    #[test]
    fn atomic_write_durable_supports_long_windows_paths_and_rejects_long_junctions()
     {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-platform-long-{}-{stamp}",
            std::process::id()
        ));
        let mut deep_dir = root.clone();
        for idx in 0..6 {
            deep_dir.push(format!(
                "segment_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ));
        }
        let long_file = deep_dir.join("quarterly_report_deliverable.pptx");
        assert!(
            long_file.to_string_lossy().len() > 265,
            "test path must exceed 265 chars, got {}",
            long_file.to_string_lossy().len()
        );

        let extended = windows_extended_path(&long_file);
        assert!(
            extended.to_string_lossy().starts_with(r"\\?\"),
            "long local path must get extended prefix: {}",
            extended.display()
        );
        // Short, relative, and `..` paths remain untouched.
        assert_eq!(
            windows_extended_path(Path::new(r"C:\short\file.txt")),
            PathBuf::from(r"C:\short\file.txt")
        );
        let traversing = long_file.join("..").join("escape.pptx");
        assert_eq!(windows_extended_path(&traversing), traversing);

        // Positive: atomic_write_durable creates parent dirs, writes, and replaces >265-char files.
        atomic_write_durable(&long_file, b"first-long-payload")
            .expect("initial long-path atomic_write_durable");
        atomic_write_durable(&long_file, b"second-long-payload")
            .expect("replacement long-path atomic_write_durable");
        assert_eq!(
            fs::read(windows_extended_path(&long_file))
                .expect("read back long file"),
            b"second-long-payload"
        );

        // Hostile: NTFS junction along a >265-char path must still fail closed.
        let real_target = root.join("real-target");
        fs::create_dir_all(&real_target).expect("create real target");
        let junc = root.join("junc-long");
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junc)
            .arg(&real_target)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("invoke cmd mklink /J");
        assert!(
            output.status.success(),
            "mklink /J must succeed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut long_via_junc = junc.clone();
        for idx in 0..6 {
            long_via_junc.push(format!(
                "nested_{idx}_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            ));
        }
        let junc_leaf = long_via_junc.join("hijack.pptx");
        assert!(junc_leaf.to_string_lossy().len() > 265);
        let err = atomic_write_durable(&junc_leaf, b"pwn").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let _ = fs::remove_dir(&junc);
        let _ = fs::remove_dir_all(windows_extended_path(&root));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_no_symlink_components_rejects_unix_dir_symlink_with_trailing_slash()
     {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-platform-unix-trailing-{}-{stamp}",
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
