//! Long-path-safe wrappers around [`std::fs`] file operations.
//!
//! Every path argument is normalized through
//! [`crate::persistence::windows_extended_path`] before delegating to
//! `std::fs`, preventing legacy 260-character `MAX_PATH` failures on Windows
//! while remaining a zero-cost passthrough on Unix.

use std::ffi::OsString;
use std::fs::{DirBuilder, File, FileType, Metadata, OpenOptions, Permissions};
use std::io;
use std::path::{Path, PathBuf};

use crate::persistence::windows_extended_path;

/// Win32 `FILE_ATTRIBUTE_REPARSE_POINT` flag (`0x0400`) identifying symlinks,
/// NTFS junctions, mount points, and cloud-provider reparse points.
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Returns `true` when `meta` carries the Win32 `FILE_ATTRIBUTE_REPARSE_POINT`
/// attribute (always `false` on non-Windows targets).
#[cfg(windows)]
#[must_use]
pub fn is_windows_reparse_point(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Returns `true` when `meta` carries the Win32 `FILE_ATTRIBUTE_REPARSE_POINT`
/// attribute (always `false` on non-Windows targets).
#[cfg(not(windows))]
#[must_use]
pub const fn is_windows_reparse_point(_meta: &Metadata) -> bool {
    false
}

/// Iterator over the entries in a directory returned by [`read_dir`].
///
/// Preserves the caller's original directory prefix on [`DirEntry::path`] so
/// internal Windows `\\?\` extended-length prefixes never leak into downstream
/// `Path::strip_prefix` calls or user-facing output.
#[derive(Debug)]
pub struct ReadDir {
    dir: PathBuf,
    inner: std::fs::ReadDir,
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        self.inner.next().map(|result| {
            result.map(|inner| DirEntry {
                dir: self.dir.clone(),
                inner,
            })
        })
    }
}

/// An entry inside a directory returned by [`ReadDir`].
#[derive(Debug)]
pub struct DirEntry {
    dir: PathBuf,
    inner: std::fs::DirEntry,
}

impl DirEntry {
    /// Returns the full path to this entry using the caller's original
    /// directory prefix (without leaking any internal Windows `\\?\` prefix).
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.dir.join(self.inner.file_name())
    }

    /// Returns the bare file name of this directory entry without any leading
    /// path component.
    #[must_use]
    pub fn file_name(&self) -> OsString {
        self.inner.file_name()
    }

    /// Returns the metadata for the file that this entry points at.
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.inner.metadata()
    }

    /// Returns the file type for the file that this entry points at without
    /// following symlinks.
    pub fn file_type(&self) -> io::Result<FileType> {
        self.inner.file_type()
    }
}

/// Reads the entire contents of a file into a bytes vector.
pub fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    std::fs::read(windows_extended_path(path.as_ref()))
}

/// Reads the entire contents of a file into a string.
pub fn read_to_string(path: impl AsRef<Path>) -> io::Result<String> {
    std::fs::read_to_string(windows_extended_path(path.as_ref()))
}

/// Writes a slice as the entire contents of a file.
///
/// Use only for non-state/scratch files (e.g. probes or isolated staging).
/// Persistent state files must use [`crate::persistence::atomic_write`] or
/// [`crate::persistence::atomic_write_durable`].
pub fn write(
    path: impl AsRef<Path>,
    contents: impl AsRef<[u8]>,
) -> io::Result<()> {
    std::fs::write(windows_extended_path(path.as_ref()), contents)
}

/// Queries metadata about the file at `path`, following symlinks.
pub fn metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    std::fs::metadata(windows_extended_path(path.as_ref()))
}

/// Queries metadata about `path` without following symlinks.
pub fn symlink_metadata(path: impl AsRef<Path>) -> io::Result<Metadata> {
    std::fs::symlink_metadata(windows_extended_path(path.as_ref()))
}

/// Returns an iterator over the entries within a directory.
pub fn read_dir(path: impl AsRef<Path>) -> io::Result<ReadDir> {
    let path = path.as_ref();
    let inner = std::fs::read_dir(windows_extended_path(path))?;
    Ok(ReadDir {
        dir: path.to_path_buf(),
        inner,
    })
}

/// Reads a symbolic link, returning the path that the link points to.
pub fn read_link(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::read_link(windows_extended_path(path.as_ref()))
}

/// Returns the canonical, absolute form of `path` with all intermediate
/// components normalized and symbolic links resolved.
pub fn canonicalize(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(windows_extended_path(path.as_ref()))
}

/// Returns `Ok(true)` if the path points at an existing entity.
pub fn exists(path: impl AsRef<Path>) -> io::Result<bool> {
    std::fs::exists(windows_extended_path(path.as_ref()))
}

/// Returns `true` if `path` exists and points at a regular file (following
/// symbolic links).
#[must_use]
pub fn is_file(path: impl AsRef<Path>) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Returns `true` if `path` exists and points at a directory (following
/// symbolic links).
#[must_use]
pub fn is_dir(path: impl AsRef<Path>) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Returns `true` if `path` exists and is a symbolic link (without following
/// it).
#[must_use]
pub fn is_symlink(path: impl AsRef<Path>) -> bool {
    symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Creates a new, empty directory at `path`.
pub fn create_dir(path: impl AsRef<Path>) -> io::Result<()> {
    std::fs::create_dir(windows_extended_path(path.as_ref()))
}

/// Recursively creates a directory and all of its missing parent components.
pub fn create_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    std::fs::create_dir_all(windows_extended_path(path.as_ref()))
}

/// Creates a directory at `path` using a caller-configured [`DirBuilder`],
/// routing `path` through [`crate::persistence::windows_extended_path`].
pub fn create_dir_with(
    path: impl AsRef<Path>,
    builder: &DirBuilder,
) -> io::Result<()> {
    #[expect(
        clippy::disallowed_methods,
        reason = "flowy_core::fs is the sole long-path-safe gateway for DirBuilder::create"
    )]
    builder.create(windows_extended_path(path.as_ref()))
}

/// Recursively creates a directory at `path` with owner-only permissions
/// (`0o700`) on Unix, routing `path` through
/// [`crate::persistence::windows_extended_path`] on Windows.
pub fn create_dir_all_private(path: impl AsRef<Path>) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    create_dir_with(path, &builder)
}

/// Removes a file from the filesystem.
pub fn remove_file(path: impl AsRef<Path>) -> io::Result<()> {
    std::fs::remove_file(windows_extended_path(path.as_ref()))
}

/// Removes an empty directory.
pub fn remove_dir(path: impl AsRef<Path>) -> io::Result<()> {
    std::fs::remove_dir(windows_extended_path(path.as_ref()))
}

/// Removes a directory at `path`, after removing all its contents.
pub fn remove_dir_all(path: impl AsRef<Path>) -> io::Result<()> {
    std::fs::remove_dir_all(windows_extended_path(path.as_ref()))
}

/// Renames a file or directory to a new name, replacing the destination if it
/// already exists.
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    std::fs::rename(
        windows_extended_path(from.as_ref()),
        windows_extended_path(to.as_ref()),
    )
}

/// Copies the contents and permissions of one file to another.
pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<u64> {
    std::fs::copy(
        windows_extended_path(from.as_ref()),
        windows_extended_path(to.as_ref()),
    )
}

/// Creates a new hard link on the filesystem.
pub fn hard_link(
    original: impl AsRef<Path>,
    link: impl AsRef<Path>,
) -> io::Result<()> {
    std::fs::hard_link(
        windows_extended_path(original.as_ref()),
        windows_extended_path(link.as_ref()),
    )
}

/// Changes the permissions found on a file or directory.
pub fn set_permissions(
    path: impl AsRef<Path>,
    perm: Permissions,
) -> io::Result<()> {
    std::fs::set_permissions(windows_extended_path(path.as_ref()), perm)
}

/// Opens a file in read-only mode.
pub fn open(path: impl AsRef<Path>) -> io::Result<File> {
    File::open(windows_extended_path(path.as_ref()))
}

/// Opens a file in write-only mode, creating or truncating it.
pub fn create(path: impl AsRef<Path>) -> io::Result<File> {
    File::create(windows_extended_path(path.as_ref()))
}

/// Creates a new file in read-write mode, failing if it already exists.
pub fn create_new(path: impl AsRef<Path>) -> io::Result<File> {
    File::create_new(windows_extended_path(path.as_ref()))
}

/// Opens a file at `path` using caller-supplied [`OpenOptions`], routing
/// `path` through [`crate::persistence::windows_extended_path`].
pub fn open_with(
    path: impl AsRef<Path>,
    options: &OpenOptions,
) -> io::Result<File> {
    options.open(windows_extended_path(path.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_scratch_dir(prefix: &str) -> PathBuf {
        let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        std::env::temp_dir().join(format!(
            "flowy-core-fs-{prefix}-{}-{stamp}-{seq}",
            std::process::id()
        ))
    }

    #[test]
    fn roundtrip_core_operations() {
        let root = unique_scratch_dir("roundtrip");
        create_dir_all(&root).unwrap();
        assert!(exists(&root).unwrap());

        let sub = root.join("sub");
        create_dir(&sub).unwrap();
        let file = sub.join("alpha.txt");
        write(&file, b"hello").unwrap();
        assert_eq!(read(&file).unwrap(), b"hello");
        assert_eq!(read_to_string(&file).unwrap(), "hello");
        assert_eq!(metadata(&file).unwrap().len(), 5);
        assert!(symlink_metadata(&file).unwrap().is_file());
        assert!(canonicalize(&file).unwrap().is_absolute());

        let mut appended =
            open_with(&file, OpenOptions::new().append(true)).unwrap();
        appended.write_all(b"-world").unwrap();
        drop(appended);
        assert_eq!(read_to_string(&file).unwrap(), "hello-world");

        let copied = sub.join("copied.txt");
        assert_eq!(copy(&file, &copied).unwrap(), 11);
        let linked = sub.join("linked.txt");
        hard_link(&copied, &linked).unwrap();
        assert_eq!(read_to_string(&linked).unwrap(), "hello-world");

        let renamed = sub.join("renamed.txt");
        rename(&copied, &renamed).unwrap();
        assert!(!exists(&copied).unwrap());
        assert!(exists(&renamed).unwrap());

        let created = sub.join("created.txt");
        let mut handle = create(&created).unwrap();
        handle.write_all(b"new").unwrap();
        drop(handle);
        let mut buf = String::new();
        open(&created).unwrap().read_to_string(&mut buf).unwrap();
        assert_eq!(buf, "new");

        let exclusive = sub.join("exclusive.txt");
        create_new(&exclusive).unwrap();
        assert_eq!(
            create_new(&exclusive).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );

        let perms = metadata(&exclusive).unwrap().permissions();
        set_permissions(&exclusive, perms).unwrap();

        let count = read_dir(&sub).unwrap().count();
        assert_eq!(count, 5);

        let empty = root.join("empty");
        create_dir(&empty).unwrap();
        remove_dir(&empty).unwrap();
        remove_file(&exclusive).unwrap();
        remove_dir_all(&root).unwrap();
        assert!(!exists(&root).unwrap());
    }

    #[test]
    fn hostile_missing_and_read_link_errors_propagate() {
        let root = unique_scratch_dir("errors");
        let missing = root.join("does-not-exist.txt");
        assert_eq!(read(&missing).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(open(&missing).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!exists(&missing).unwrap());

        create_dir_all(&root).unwrap();
        let plain = root.join("plain.txt");
        write(&plain, b"x").unwrap();
        assert!(read_link(&plain).is_err());
        remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_long_path_operations_succeed_past_265_chars() {
        let root = unique_scratch_dir("win-long");
        let mut deep_dir = root.clone();
        for idx in 0..6 {
            deep_dir.push(format!(
                "segment_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ));
        }
        let primary = deep_dir.join("primary_deliverable_artifact.txt");
        assert!(
            primary.to_string_lossy().len() > 265,
            "expected path > 265 chars, got {}",
            primary.to_string_lossy().len()
        );

        create_dir_all(&deep_dir).expect("create_dir_all >265 chars");
        assert!(exists(&deep_dir).expect("exists >265 chars"));

        write(&primary, b"payload-one").expect("write >265 chars");
        assert_eq!(read(&primary).expect("read >265 chars"), b"payload-one");
        assert_eq!(
            read_to_string(&primary).expect("read_to_string >265 chars"),
            "payload-one"
        );
        assert_eq!(metadata(&primary).expect("metadata >265 chars").len(), 11);
        assert!(
            symlink_metadata(&primary)
                .expect("symlink_metadata >265 chars")
                .is_file()
        );
        assert!(
            canonicalize(&primary)
                .expect("canonicalize >265 chars")
                .is_absolute()
        );

        let mut append_file =
            open_with(&primary, OpenOptions::new().append(true))
                .expect("open_with append >265 chars");
        append_file.write_all(b"-two").expect("append bytes");
        drop(append_file);
        assert_eq!(
            read_to_string(&primary).expect("read appended >265 chars"),
            "payload-one-two"
        );

        let copied = deep_dir.join("copied_deliverable_artifact.txt");
        assert_eq!(copy(&primary, &copied).expect("copy >265 chars"), 15);

        let linked = deep_dir.join("hard_linked_artifact.txt");
        hard_link(&copied, &linked).expect("hard_link >265 chars");
        assert_eq!(
            read_to_string(&linked).expect("read hard_link >265 chars"),
            "payload-one-two"
        );

        let renamed = deep_dir.join("renamed_deliverable_artifact.txt");
        rename(&copied, &renamed).expect("rename >265 chars");
        assert!(!exists(&copied).expect("exists after rename"));
        assert!(exists(&renamed).expect("exists renamed >265 chars"));

        let created_new = deep_dir.join("exclusive_deliverable_artifact.txt");
        let mut excl = create_new(&created_new).expect("create_new >265 chars");
        excl.write_all(b"exclusive").expect("write exclusive");
        drop(excl);
        assert_eq!(
            create_new(&created_new).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );

        let entries: Vec<_> = read_dir(&deep_dir)
            .expect("read_dir >265 chars")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect read_dir >265 chars");
        assert_eq!(entries.len(), 4);
        for entry in &entries {
            let entry_path = entry.path();
            assert!(
                !entry_path.to_string_lossy().starts_with(r"\\?\"),
                "DirEntry::path leaked Windows verbatim prefix: {}",
                entry_path.display()
            );
            assert!(
                entry_path.strip_prefix(&deep_dir).is_ok(),
                "DirEntry::path {} should preserve deep_dir prefix {}",
                entry_path.display(),
                deep_dir.display()
            );
            assert!(
                entry
                    .file_type()
                    .expect("DirEntry::file_type >265 chars")
                    .is_file()
            );
        }

        remove_file(&created_new).expect("remove_file >265 chars");
        remove_file(&linked).expect("remove hard_link >265 chars");
        remove_file(&renamed).expect("remove renamed >265 chars");
        remove_file(&primary).expect("remove primary >265 chars");
        remove_dir_all(&root).expect("remove_dir_all >265 chars");
        assert!(!exists(&root).expect("exists after cleanup"));
    }

    #[test]
    fn predicates_private_dir_and_reparse_flag_roundtrip() {
        assert_eq!(FILE_ATTRIBUTE_REPARSE_POINT, 0x0400);

        let root = unique_scratch_dir("predicates");
        let private_dir = root.join("nested").join("private");
        create_dir_all_private(&private_dir).unwrap();

        assert!(exists(&private_dir).unwrap());
        assert!(is_dir(&private_dir));
        assert!(!is_file(&private_dir));
        assert!(!is_symlink(&private_dir));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata(&private_dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }

        let file = private_dir.join("note.txt");
        write(&file, b"ok").unwrap();
        assert!(is_file(&file));
        assert!(!is_dir(&file));
        assert!(!is_symlink(&file));
        assert!(!is_windows_reparse_point(&symlink_metadata(&file).unwrap()));

        let missing = private_dir.join("missing.txt");
        assert!(!exists(&missing).unwrap());
        assert!(!is_file(&missing));
        assert!(!is_dir(&missing));
        assert!(!is_symlink(&missing));

        #[cfg(unix)]
        {
            let link = private_dir.join("note-link.txt");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(is_symlink(&link));
            assert!(is_file(&link));
            assert_eq!(read_link(&link).unwrap(), file);
            assert!(!is_windows_reparse_point(
                &symlink_metadata(&link).unwrap()
            ));
        }

        remove_dir_all(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_long_path_predicates_private_dir_and_junction_reparse() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let root = unique_scratch_dir("win-long-pred");
        let mut deep_dir = root.clone();
        for idx in 0..6 {
            deep_dir.push(format!(
                "segment_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ));
        }
        assert!(
            deep_dir.to_string_lossy().len() > 265,
            "expected deep_dir > 265 chars, got {}",
            deep_dir.to_string_lossy().len()
        );

        create_dir_all_private(&deep_dir)
            .expect("create_dir_all_private >265 chars");
        assert!(exists(&deep_dir).expect("exists >265 chars"));
        assert!(is_dir(&deep_dir));
        assert!(!is_file(&deep_dir));
        assert!(!is_symlink(&deep_dir));

        let primary = deep_dir.join("payload.txt");
        write(&primary, b"long-payload").expect("write >265 chars");
        assert!(exists(&primary).expect("exists file >265 chars"));
        assert!(is_file(&primary));
        assert!(!is_dir(&primary));
        assert!(!is_symlink(&primary));
        assert_eq!(metadata(&primary).expect("metadata >265 chars").len(), 12);
        assert!(!is_windows_reparse_point(
            &symlink_metadata(&primary).expect("symlink_metadata >265 chars")
        ));
        assert_eq!(
            read_dir(&deep_dir).expect("read_dir >265 chars").count(),
            1
        );

        let real_target = root.join("real-target");
        create_dir_all(&real_target).expect("create real target");
        let junc = root.join("junc-link");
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
        assert!(is_windows_reparse_point(
            &symlink_metadata(&junc).expect("junction symlink_metadata")
        ));
        assert!(!is_windows_reparse_point(
            &symlink_metadata(&real_target)
                .expect("regular dir symlink_metadata")
        ));

        let _ = remove_dir(&junc);
        remove_dir_all(&root).expect("remove_dir_all >265 chars");
    }
}
