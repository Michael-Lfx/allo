//! Local filesystem path validation, top-down Windows reparse-point safety,
//! and UI path display helpers.
//!
//! Security invariants:
//! - Rejects UNC, verbatim-UNC, device (`\\.\`), non-disk verbatim namespaces,
//!   URLs, relative paths (including drive-relative `C:foo`), and Windows
//!   reserved device names BEFORE any filesystem syscall.
//! - Walks ancestor directories **top-down** (root to leaf) with bounded
//!   reparse hop resolution (`MAX_REPARSE_HOPS = 16`), so an ancestor junction
//!   or chained junction pointing at `\\attacker\share` is caught via local
//!   `read_link` before the OS can ever trigger an outbound SMB/NTLM probe.
//! - Distinguishes link reparse points (symlinks & NTFS junctions readable by
//!   `read_link`) from non-link cloud placeholders (Windows `OneDrive`), keeping
//!   leaf symlinks/junctions blocked while allowing `OneDrive` files/folders.

use std::path::{Path, PathBuf};

pub use flowy_agent::{
    is_link_or_unsafe_reparse, resolve_safe_local_dir, resolve_safe_local_file,
    resolve_safe_parent_dir,
};

/// Strips Windows extended-length path prefixes (`\\?\` / `\\?\UNC\`) for clean
/// UI rendering across breadcrumbs, composer chips, approval cards, and drawers.
#[must_use]
pub fn display_path(path: &Path) -> String {
    display_path_str(&path.to_string_lossy())
}

fn strip_windows_unc_prefix(raw: &str) -> Option<&str> {
    let prefix = raw.get(..8)?;
    prefix.eq_ignore_ascii_case(r"\\?\unc\").then(|| &raw[8..])
}

/// String variant of [`display_path`] for persisted artifact or tool paths.
#[must_use]
pub fn display_path_str(raw: &str) -> String {
    if let Some(unc_tail) = strip_windows_unc_prefix(raw) {
        format!(r"\\{unc_tail}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_owned()
    } else {
        raw.to_owned()
    }
}

/// Pure, zero-I/O canonical comparison key for workspace deliverable and
/// verification paths (never modifies display strings or calls `fs::canonicalize`).
#[must_use]
pub fn canonical_path_key(raw: &str) -> String {
    let cleaned = display_path_str(raw.trim());
    if cleaned.is_empty() {
        return String::new();
    }
    let slashed = cleaned.replace('\\', "/");
    let is_unc = slashed.starts_with("//");
    let is_drive = slashed
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && slashed.as_bytes().get(1) == Some(&b':')
        && matches!(slashed.as_bytes().get(2), None | Some(b'/'));
    let (prefix, rest) = if let Some(unc_rest) = slashed.strip_prefix("//") {
        ("//", unc_rest)
    } else if is_drive {
        (&slashed[..2], slashed[2..].trim_start_matches('/'))
    } else if let Some(root_rest) = slashed.strip_prefix('/') {
        ("/", root_rest)
    } else {
        ("", slashed.as_str())
    };
    let segments: Vec<&str> = rest
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    let mut normalized = String::with_capacity(slashed.len());
    normalized.push_str(prefix);
    if is_drive {
        normalized.push('/');
    }
    if !segments.is_empty() {
        normalized.push_str(&segments.join("/"));
    }
    if cfg!(windows) || is_drive || is_unc {
        normalized.make_ascii_lowercase();
    }
    normalized
}

/// Validates, canonicalizes, and safely opens a regular local file.
///
/// Re-runs path validation, opens without following swapped leaf reparse points
/// (or verifies non-link identity on cloud placeholders / Unix handles), and
/// verifies `symlink_metadata` post-open to close TOCTOU swaps.
pub fn open_safe_local_regular_file(
    path: &Path,
) -> std::io::Result<(PathBuf, std::fs::File, std::fs::Metadata)> {
    let not_found = || {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "unsafe or missing local file",
        )
    };
    let safe_path = resolve_safe_local_file(&path.to_string_lossy())
        .ok_or_else(not_found)?;
    let pre_meta = std::fs::symlink_metadata(&safe_path)?;
    let kind = flowy_agent::classify_local_reparse(&safe_path, &pre_meta);
    if !pre_meta.is_file()
        || matches!(
            kind,
            flowy_agent::LocalReparseKind::Link(_)
                | flowy_agent::LocalReparseKind::Unsafe
        )
    {
        return Err(not_found());
    }

    #[cfg(windows)]
    let (file, handle_meta) = {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const FILE_SHARE_ALL: u32 = 1 | 2 | 4;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).share_mode(FILE_SHARE_ALL);
        if matches!(kind, flowy_agent::LocalReparseKind::Regular) {
            opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = opts.open(&safe_path)?;
        let handle_meta = file.metadata()?;
        if !handle_meta.is_file()
            || (matches!(kind, flowy_agent::LocalReparseKind::Regular)
                && flowy_agent::is_windows_reparse_point(&handle_meta))
        {
            return Err(not_found());
        }
        (file, handle_meta)
    };

    #[cfg(unix)]
    let (file, handle_meta) = {
        use std::os::unix::fs::MetadataExt;

        let file = std::fs::File::open(&safe_path)?;
        let handle_meta = file.metadata()?;
        if !handle_meta.is_file()
            || (pre_meta.dev(), pre_meta.ino())
                != (handle_meta.dev(), handle_meta.ino())
        {
            return Err(not_found());
        }
        (file, handle_meta)
    };

    #[cfg(not(any(windows, unix)))]
    let (file, handle_meta) = {
        let file = std::fs::File::open(&safe_path)?;
        let handle_meta = file.metadata()?;
        if !handle_meta.is_file() {
            return Err(not_found());
        }
        (file, handle_meta)
    };

    let post_meta = std::fs::symlink_metadata(&safe_path)?;
    if !post_meta.is_file() || is_link_or_unsafe_reparse(&safe_path, &post_meta)
    {
        return Err(not_found());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        if (handle_meta.dev(), handle_meta.ino())
            != (post_meta.dev(), post_meta.ino())
        {
            return Err(not_found());
        }
    }

    Ok((safe_path, file, handle_meta))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent::is_unsafe_local_path;

    #[test]
    fn display_path_strips_windows_extended_prefixes() {
        assert_eq!(
            display_path_str(r"\\?\C:\Users\RiKa\Docs\Q3.xlsx"),
            r"C:\Users\RiKa\Docs\Q3.xlsx"
        );
        assert_eq!(
            display_path_str(r"\\?\UNC\fileserver\share\report.pptx"),
            r"\\fileserver\share\report.pptx"
        );
        assert_eq!(
            display_path_str(r"\\?\unc\fileserver\share\report.pptx"),
            r"\\fileserver\share\report.pptx"
        );
        assert_eq!(display_path_str("/tmp/demo.docx"), "/tmp/demo.docx");
    }

    #[test]
    fn rejects_unsafe_raw_paths_and_canonical_unc_targets() {
        for raw in [
            "",
            "relative/report.txt",
            r"C:relative.txt",
            r"\\fileserver\share\report.txt",
            r"\\?\UNC\fileserver\share\report.txt",
            r"\\?\unc\fileserver\share\report.txt",
            r"\\?\PIPE\flowy",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\a.txt",
            r"\\.\PIPE\flowy",
            "//fileserver/share/report.txt",
            "file:///C:/Users/alice/report.txt",
            "https://example.com/report.txt",
            r"C:\tmp\CON",
            r"C:\tmp\NUL.txt",
        ] {
            assert!(
                is_unsafe_local_path(Path::new(raw)),
                "expected unsafe path rejection for {raw:?}"
            );
            assert!(resolve_safe_local_file(raw).is_none());
            assert!(resolve_safe_local_dir(Path::new(raw)).is_none());
            assert!(resolve_safe_parent_dir(raw).is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_top_down_junction_allows_direct_parent_and_chained_local_and_blocks_leaf()
     {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = format!(
            "flowy-reparse-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let base = std::env::temp_dir().join(unique);
        let real_root = base.join("real_root");
        let nested = real_root.join("nested");
        let direct_file = real_root.join("direct.txt");
        let nested_file = nested.join("report.txt");
        let junction = base.join("redirected");
        let chained = base.join("chained");

        std::fs::create_dir_all(&nested).expect("create test dirs");
        std::fs::write(&direct_file, b"direct").expect("write direct file");
        std::fs::write(&nested_file, b"nested").expect("write nested file");

        for (link, target) in [(&junction, &real_root), (&chained, &junction)] {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .expect("invoke mklink /J");
            assert!(
                status.status.success(),
                "mklink /J failed: {}",
                String::from_utf8_lossy(&status.stderr)
            );
        }

        let via_junction_dir = junction.join("nested");
        let via_junction_file = via_junction_dir.join("report.txt");
        let direct_via_junction = junction.join("direct.txt");
        let chained_file = chained.join("nested").join("report.txt");

        assert!(resolve_safe_local_dir(&via_junction_dir).is_some());
        assert!(
            resolve_safe_local_file(&via_junction_file.to_string_lossy())
                .is_some()
        );
        assert!(
            resolve_safe_parent_dir(&via_junction_file.to_string_lossy())
                .is_some()
        );
        // Direct child of a redirected local junction must also resolve its
        // canonical parent directory for OS folder reveal.
        assert!(
            resolve_safe_parent_dir(&direct_via_junction.to_string_lossy())
                .is_some(),
            "parent dir of file directly inside a local junction must resolve"
        );
        // Chained local junctions resolve top-down cleanly.
        assert!(
            resolve_safe_local_file(&chained_file.to_string_lossy()).is_some(),
            "chained local junction file must resolve"
        );

        // Leaf junction stays strictly blocked, including with trailing slashes.
        assert!(resolve_safe_local_dir(&junction).is_none());
        assert!(
            resolve_safe_local_dir(&PathBuf::from(format!(
                "{}\\",
                junction.display()
            )))
            .is_none()
        );
        assert!(
            resolve_safe_local_dir(&PathBuf::from(format!(
                "{}/",
                junction.display()
            )))
            .is_none()
        );

        let _ = std::fs::remove_dir(&chained);
        let _ = std::fs::remove_dir(&junction);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn multibyte_utf8_paths_do_not_panic_on_unc_prefix_checks() {
        assert_eq!(display_path_str(r"C:\项目\报告.md"), r"C:\项目\报告.md");
        assert_eq!(
            display_path_str(r"\\?\C:\项目\报告.md"),
            r"C:\项目\报告.md"
        );
        assert_eq!(
            display_path_str(r"\\?\UNC\server\共享\报告.md"),
            r"\\server\共享\报告.md"
        );
        assert_eq!(
            display_path_str(r"\\?\unc\server\共享\报告.md"),
            r"\\server\共享\报告.md"
        );
        assert_eq!(display_path_str("报告"), "报告");
        assert_eq!(
            display_path(Path::new(r"C:\项目\报告.md")),
            r"C:\项目\报告.md"
        );
        assert!(is_unsafe_local_path(Path::new(
            r"\\?\UNC\server\共享\报告.md"
        )));
        assert!(is_unsafe_local_path(Path::new(
            r"\\?\unc\server\共享\报告.md"
        )));
        assert!(is_unsafe_local_path(Path::new("报告")));
    }

    #[test]
    fn canonical_path_key_normalizes_separators_prefixes_dots_and_windows_case()
    {
        let a = canonical_path_key(r"\\?\C:\Work\.\Report.PPTX");
        let b = canonical_path_key("c:/work/Report.pptx");
        let c = canonical_path_key(r"C:\Work\\Report.pptx");
        assert_eq!(a, "c:/work/report.pptx");
        assert_eq!(a, b);
        assert_eq!(a, c);

        assert_eq!(canonical_path_key(r"C:\"), "c:/");
        assert_eq!(canonical_path_key(r"C:\Work\dir\"), "c:/work/dir");
        assert_eq!(
            canonical_path_key(r"C:\项目\报告.md"),
            canonical_path_key(r"\\?\c:/项目/./报告.md")
        );
        assert_ne!(
            canonical_path_key(r"C:\Work\a.md"),
            canonical_path_key(r"C:\Work\b.md")
        );
        assert_eq!(
            canonical_path_key(r"\\?\UNC\Server\Share\.\Doc.md"),
            "//server/share/doc.md"
        );
        assert_eq!(
            canonical_path_key("/tmp/a/./b.md"),
            canonical_path_key("/tmp//a/b.md")
        );
        assert_eq!(canonical_path_key("   "), "");
    }

    #[test]
    fn open_safe_local_regular_file_validates_reparse_and_non_files() {
        use std::io::Read;
        use std::sync::atomic::{AtomicU64, Ordering};

        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = format!(
            "flowy-safe-open-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let base = std::env::temp_dir().join(unique);
        let real_dir = base.join("real");
        let file_path = real_dir.join("note.md");
        std::fs::create_dir_all(&real_dir).expect("create test dir");
        std::fs::write(&file_path, b"hello").expect("write test file");

        let (safe, mut file, meta) =
            open_safe_local_regular_file(&file_path).expect("open regular");
        assert!(meta.is_file());
        assert_eq!(safe.file_name().and_then(|n| n.to_str()), Some("note.md"));
        let mut buf = String::new();
        file.read_to_string(&mut buf).expect("read content");
        assert_eq!(buf, "hello");

        // Rejects directory, relative path, and UNC path with NotFound.
        assert_eq!(
            open_safe_local_regular_file(&real_dir)
                .expect_err("dir")
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(
            open_safe_local_regular_file(Path::new("relative/note.md"))
                .expect_err("relative")
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(
            open_safe_local_regular_file(Path::new(r"\\server\share\a.txt"))
                .expect_err("unc")
                .kind(),
            std::io::ErrorKind::NotFound
        );

        #[cfg(windows)]
        {
            // Ancestor NTFS junction still resolves cleanly; leaf junction is
            // rejected.
            let ancestor_junction = base.join("ancestor_j");
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&ancestor_junction)
                .arg(&real_dir)
                .output()
                .expect("invoke mklink /J");
            assert!(status.status.success());
            assert!(
                open_safe_local_regular_file(
                    &ancestor_junction.join("note.md")
                )
                .is_ok()
            );
            assert_eq!(
                open_safe_local_regular_file(&ancestor_junction)
                    .expect_err("leaf junction")
                    .kind(),
                std::io::ErrorKind::NotFound
            );

            // File symlink rejection when OS permits unprivileged symlink
            // creation.
            let file_link = base.join("link.md");
            if std::os::windows::fs::symlink_file(&file_path, &file_link)
                .is_ok()
            {
                assert_eq!(
                    open_safe_local_regular_file(&file_link)
                        .expect_err("leaf file symlink")
                        .kind(),
                    std::io::ErrorKind::NotFound
                );
                let _ = std::fs::remove_file(&file_link);
            }
            let _ = std::fs::remove_dir(&ancestor_junction);
        }

        #[cfg(unix)]
        {
            let file_link = base.join("link.md");
            std::os::unix::fs::symlink(&file_path, &file_link)
                .expect("create unix symlink");
            assert_eq!(
                open_safe_local_regular_file(&file_link)
                    .expect_err("leaf unix symlink")
                    .kind(),
                std::io::ErrorKind::NotFound
            );
            let _ = std::fs::remove_file(&file_link);
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
