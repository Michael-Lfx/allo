//! Rooted file opening for the publisher, delegating handle-pinning and
//! non-following traversal to [`flowy_agent_core::safe_file`].

pub use flowy_agent_core::safe_file::open_pinned_relative as open;
#[cfg(all(test, windows))]
use flowy_agent_core::safe_file::{
    validate_windows_name, validate_windows_root,
};

#[cfg(test)]
mod tests {
    use super::open;
    use std::fs;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("build-test")
                .join(format!(
                    "artifact-source-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
            fs::create_dir_all(root.join("outputs/nested")).unwrap();
            fs::write(root.join("outputs/nested/report.csv"), b"a,b\n1,2\n")
                .unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn opens_the_exact_nested_regular_file() {
        let scratch = Scratch::new();
        let mut pinned =
            open(&scratch.0.join("outputs"), Path::new("nested/report.csv"))
                .unwrap();
        let mut bytes = Vec::new();
        pinned.file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"a,b\n1,2\n");
        assert!(!pinned._ancestors.is_empty());
    }

    #[test]
    fn rejects_relative_roots_and_non_relative_or_traversing_sources() {
        let scratch = Scratch::new();
        assert!(open(Path::new("outputs"), Path::new("report.csv")).is_err());
        for path in [
            "",
            ".",
            "../outside.csv",
            "nested/../nested/report.csv",
            "/outside.csv",
        ] {
            assert!(
                open(&scratch.0.join("outputs"), Path::new(path)).is_err(),
                "accepted {path}"
            );
        }
        assert!(open(&scratch.0.join("outputs"), Path::new("nested")).is_err());
    }

    #[cfg(unix)]
    fn symlink_directory(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).unwrap();
        true
    }

    #[cfg(windows)]
    fn symlink_directory(target: &Path, link: &Path) -> bool {
        match std::os::windows::fs::symlink_dir(target, link) {
            Ok(()) => true,
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    || error.raw_os_error() == Some(1314) =>
            {
                eprintln!(
                    "symlink test unavailable without Windows Developer Mode or link privilege: {error}"
                );
                false
            }
            Err(error) => {
                panic!("could not create test directory link: {error}")
            }
        }
    }

    /// Junction creation needs no privilege, so this case is verifiable on a
    /// normal developer account - unlike `symlink_dir`, which needs Developer
    /// Mode and silently skips the link tests above.
    #[cfg(windows)]
    fn junction_directory(target: &Path, link: &Path) -> bool {
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output();
        match output {
            Ok(output) if output.status.success() => true,
            Ok(output) => {
                eprintln!(
                    "junction unavailable: {}",
                    String::from_utf8_lossy(&output.stdout)
                );
                false
            }
            Err(error) => {
                eprintln!("junction creation failed: {error}");
                false
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_allows_a_redirected_ancestor_but_rejects_a_link_at_or_below_the_root()
     {
        let scratch = Scratch::new();
        let redirected = scratch.0.join("redirected");
        if !junction_directory(&scratch.0.join("outputs"), &redirected) {
            return;
        }
        // A host may redirect a directory above the assigned root - OneDrive
        // or a domain policy moving the data tree, or a junctioned profile.
        // The ancestors are pinned either way, so a swap during the copy
        // still fails; only the shape of the path changes.
        assert!(
            open(&redirected.join("nested"), Path::new("report.csv")).is_ok(),
            "a redirected ancestor above the root must not block the import"
        );
        // The root itself, and anything below it, stays strict.
        assert!(open(&redirected, Path::new("nested/report.csv")).is_err());
        assert!(
            open(&scratch.0, Path::new("redirected/nested/report.csv"))
                .is_err()
        );
        // Remove the link explicitly instead of relying on `Scratch`'s
        // recursive delete to recognise the reparse point.
        let _ = fs::remove_dir(&redirected);
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn rejects_a_link_at_the_output_root_or_an_internal_directory() {
        let scratch = Scratch::new();
        let direct_link = scratch.0.join("output-link");
        if !symlink_directory(&scratch.0.join("outputs"), &direct_link) {
            return;
        }
        assert!(open(&direct_link, Path::new("nested/report.csv")).is_err());
        assert!(
            open(&scratch.0, Path::new("output-link/nested/report.csv"))
                .is_err()
        );
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn rejects_a_link_as_the_final_source() {
        let scratch = Scratch::new();
        let original = scratch.0.join("outputs/nested/report.csv");
        let link = scratch.0.join("outputs/nested/link.csv");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&original, &link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&original, &link)
        {
            if error.kind() == std::io::ErrorKind::PermissionDenied
                || error.raw_os_error() == Some(1314)
            {
                eprintln!(
                    "symlink test unavailable without Windows link privilege: {error}"
                );
                return;
            }
            panic!("could not create test file link: {error}");
        }
        assert!(
            open(&scratch.0.join("outputs"), Path::new("nested/link.csv"))
                .is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_guards_prevent_parent_or_file_replacement_and_writes() {
        let scratch = Scratch::new();
        let parent = scratch.0.join("outputs/nested");
        let source = parent.join("report.csv");
        let pinned =
            open(&scratch.0.join("outputs"), Path::new("nested/report.csv"))
                .unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&source).is_err());
        assert!(fs::rename(&source, parent.join("changed.csv")).is_err());
        assert!(fs::rename(&parent, scratch.0.join("moved")).is_err());
        drop(pinned);
        fs::OpenOptions::new().write(true).open(&source).unwrap();
        fs::rename(parent, scratch.0.join("moved")).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_refuses_a_source_that_another_writer_still_has_open() {
        let scratch = Scratch::new();
        let source = scratch.0.join("outputs/nested/report.csv");
        let writer = fs::OpenOptions::new().write(true).open(source).unwrap();
        assert!(
            open(&scratch.0.join("outputs"), Path::new("nested/report.csv"))
                .is_err()
        );
        drop(writer);
        assert!(
            open(&scratch.0.join("outputs"), Path::new("nested/report.csv"))
                .is_ok()
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_root_validation_accepts_drive_and_unc_but_rejects_namespaces() {
        use super::validate_windows_root;
        assert!(validate_windows_root(Path::new(r"C:\host\outputs")).is_ok());
        assert!(
            validate_windows_root(Path::new(r"\\server\share\host\outputs"))
                .is_ok()
        );
        for root in [
            r"C:relative",
            r"\rooted",
            r"\\?\C:\outputs",
            r"\\?\UNC\server\share\outputs",
            r"\\.\C:\outputs",
            r"C:\host\..\outputs",
            r"C:\host:stream\outputs",
            r"C:\host.\outputs",
        ] {
            assert!(
                validate_windows_root(Path::new(root)).is_err(),
                "accepted {root}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_source_components_reject_ads_and_dos_device_aliases() {
        use super::validate_windows_name;
        for name in [
            "report.csv:secret",
            "CON",
            "NUL.txt",
            "com1.csv",
            "LPT².txt",
            "CONIN$",
            "report.csv.",
            "report.csv ",
        ] {
            assert!(
                validate_windows_name(std::ffi::OsStr::new(name)).is_err(),
                "accepted {name}"
            );
        }
        assert!(
            validate_windows_name(std::ffi::OsStr::new("销售汇总.csv")).is_ok()
        );
    }
}
