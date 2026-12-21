//! App data root and runtime temp directory. Cloud session persistence lives
//! in `flowy_auth`.

use flowy_core::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_SESSION_BACKUPS: usize = 5;
const BACKUPS_DIR: &str = "backups";
const BACKUP_PREFIX: &str = "sessions-";
const FINGERPRINT_FILE: &str = ".fingerprint";
const FIXED_SESSION_FILES: [&str; 3] =
    ["manifest.json", "index.json", "history.json"];

pub use flowy_auth::{AuthError, Session, SessionStore, valid_email};

pub(crate) fn resolve_data_root(
    env_override: Option<&str>,
    project_dir: Option<PathBuf>,
    cwd: Option<PathBuf>,
) -> PathBuf {
    // Require an absolute FLOWY_DATA_DIR so relative values cannot scatter
    // runtime state across arbitrary working directories.
    if let Some(candidate) = absolute_override(env_override) {
        return candidate;
    }
    project_dir.or(cwd).unwrap_or_else(|| PathBuf::from("."))
}

fn absolute_override(env_override: Option<&str>) -> Option<PathBuf> {
    env_override
        .map(str::trim)
        .map(Path::new)
        .filter(|candidate| candidate.is_absolute())
        .map(Path::to_path_buf)
}

#[cfg(any(windows, test))]
fn package_roots(
    bundle: &str,
    roaming: &Path,
    local: &Path,
) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let parent = match bundle {
        "com.Flowy.Studio.Preview" => local.join("FlowyStudio.1.8.Preview"),
        "com.Flowy.Studio" => roaming.join("FlowyStudio"),
        _ => return Err(io::Error::other("unknown Windows package identity")),
    };
    Ok((parent.join("data"), None))
}

/// Select the active root and, for the default Windows brand, its known
/// pre-FlowyStudio location. An explicit root never participates in migration.
pub fn startup_roots() -> io::Result<(PathBuf, Option<PathBuf>)> {
    #[cfg(windows)]
    if crate::brand::is_windows_package() {
        let dirs = directories::BaseDirs::new().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Windows AppData is unavailable",
            )
        })?;
        return package_roots(
            crate::brand::bundle_id(),
            dirs.data_dir(),
            dirs.data_local_dir(),
        );
    }
    let env_override = std::env::var("FLOWY_DATA_DIR").ok();
    if let Some(root) = absolute_override(env_override.as_deref()) {
        return Ok((root, None));
    }
    #[cfg(windows)]
    if let Some((current, legacy)) = windows_product_roots()? {
        return Ok((current, Some(legacy)));
    }
    let project_dir = directories::ProjectDirs::from(
        crate::brand::qualifier_tld(),
        crate::brand::qualifier_org(),
        crate::brand::qualifier_app(),
    )
    .map(|dirs| dirs.data_dir().to_path_buf());
    Ok((
        resolve_data_root(
            env_override.as_deref(),
            project_dir,
            std::env::current_dir().ok(),
        ),
        None,
    ))
}

/// The two Windows product locations, independent of a process override.
#[cfg(windows)]
pub fn windows_product_roots() -> io::Result<Option<(PathBuf, PathBuf)>> {
    if crate::brand::bundle_id() != "com.Flowy.Flowy" {
        return Ok(None);
    }
    let dirs = directories::BaseDirs::new().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "Windows AppData is unavailable",
        )
    })?;
    let appdata = dirs.data_dir();
    Ok(Some((
        appdata.join("FlowyStudio").join("data"),
        appdata.join("Flowy").join("Flowy").join("data"),
    )))
}

/// Directory storing rolling pre-boot snapshots of non-empty local sessions.
#[must_use]
pub fn backups_dir(root: &Path) -> PathBuf {
    root.join(BACKUPS_DIR)
}

fn json_has_non_empty_sessions(name: &str, bytes: &[u8]) -> bool {
    let trimmed = bytes.trim_ascii();
    if trimmed.is_empty() {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(trimmed) else {
        // Keep unreadable/corrupt non-empty session stores before Engine
        // quarantines or rewrites them on startup.
        return true;
    };
    if let Some(arr) =
        value.get("sessions").and_then(serde_json::Value::as_array)
    {
        return !arr.is_empty();
    }
    if name == "index.json"
        && let Some(arr) = value.as_array()
    {
        return !arr.is_empty();
    }
    false
}

fn fnv1a_fingerprint(files: &[(String, Vec<u8>)]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (name, bytes) in files {
        for byte in name
            .as_bytes()
            .iter()
            .chain(std::iter::once(&0xff_u8))
            .chain(bytes.iter())
            .chain(std::iter::once(&0xfe_u8))
        {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

fn collect_jsonl_snapshots(
    dir: &Path,
    rel_prefix: &str,
    captured: &mut Vec<(String, Vec<u8>)>,
    has_meaningful_data: &mut bool,
) -> io::Result<()> {
    flowy_core::persistence::ensure_no_symlink_components(dir)?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        flowy_core::persistence::ensure_no_symlink_components(&path)?;
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to snapshot symlink '{}'", path.display()),
            ));
        }
        if !meta.is_file() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            let rel = if rel_prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_prefix}/{name}")
            };
            files.push((rel, path));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    for (rel, path) in files {
        match fs::read(&path) {
            Ok(bytes) => {
                if !bytes.trim_ascii().is_empty() {
                    *has_meaningful_data = true;
                }
                captured.push((rel, bytes));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn existing_session_backups(backups: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(backups) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_type().is_ok_and(|ft| ft.is_dir())
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with(BACKUP_PREFIX))
        })
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    Ok(dirs)
}

/// Take a rolling backup of non-empty local sessions before opening the engine.
///
/// Empty or unchanged stores never evict older backups, and at most
/// [`MAX_SESSION_BACKUPS`] snapshots are retained.
pub fn snapshot_sessions_before_boot(root: &Path) -> io::Result<bool> {
    let sessions_dir = root.join("sessions");
    flowy_core::persistence::ensure_no_symlink_components(&sessions_dir)?;
    let mut captured: Vec<(String, Vec<u8>)> = Vec::new();
    let mut has_meaningful_data = false;
    for name in FIXED_SESSION_FILES {
        let path = sessions_dir.join(name);
        flowy_core::persistence::ensure_no_symlink_components(&path)?;
        match fs::read(&path) {
            Ok(bytes) => {
                if json_has_non_empty_sessions(name, &bytes) {
                    has_meaningful_data = true;
                }
                captured.push((name.to_owned(), bytes));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    collect_jsonl_snapshots(
        &sessions_dir,
        "",
        &mut captured,
        &mut has_meaningful_data,
    )?;
    collect_jsonl_snapshots(
        &sessions_dir.join("archive"),
        "archive",
        &mut captured,
        &mut has_meaningful_data,
    )?;
    if !has_meaningful_data {
        return Ok(false);
    }
    let fingerprint = fnv1a_fingerprint(&captured);
    let backups = backups_dir(root);
    flowy_core::persistence::ensure_no_symlink_components(&backups)?;
    let existing = existing_session_backups(&backups)?;
    if let Some(latest) = existing.last()
        && let Ok(saved_fp) = fs::read_to_string(latest.join(FINGERPRINT_FILE))
        && saved_fp.trim() == fingerprint
    {
        return Ok(false);
    }

    fs::create_dir_all(&backups)?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let staging = backups.join(format!(".tmp-{}-{millis}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let write_res = (|| -> io::Result<()> {
        for (name, bytes) in &captured {
            let dst = staging.join(name);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(dst, bytes)?;
        }
        fs::write(staging.join(FINGERPRINT_FILE), fingerprint.as_bytes())
    })();
    if let Err(error) = write_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let mut seq = 0u32;
    let mut final_dir = backups.join(format!("{BACKUP_PREFIX}{millis:016}"));
    while fs::symlink_metadata(&final_dir).is_ok() {
        seq += 1;
        final_dir = backups.join(format!("{BACKUP_PREFIX}{millis:016}-{seq}"));
    }
    if let Err(error) = fs::rename(&staging, &final_dir) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    let updated = existing_session_backups(&backups)?;
    if let Some(excess) = updated.len().checked_sub(MAX_SESSION_BACKUPS) {
        for old in updated.into_iter().take(excess) {
            let _ = fs::remove_dir_all(old);
        }
    }
    Ok(true)
}

/// Per-user runtime temp directory, next to sessions and logs.
#[must_use]
pub fn runtime_temp_dir(root: &Path) -> PathBuf {
    root.join("runtime-tmp")
}

/// Create the runtime temp directory and prove it is writable.
///
/// Tools stage scripts and capture output here, so an unwritable temp root must
/// fail before the first tool call instead of surfacing as a permission error
/// mid-turn.
pub fn ensure_runtime_temp(root: &Path) -> std::io::Result<PathBuf> {
    let dir = runtime_temp_dir(root);
    fs::create_dir_all(&dir)?;
    let probe = dir.join(format!(".probe-{}", std::process::id()));
    fs::write(&probe, b"ok")?;
    fs::remove_file(&probe)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_SESSION_BACKUPS, backups_dir, ensure_runtime_temp,
        existing_session_backups, runtime_temp_dir,
        snapshot_sessions_before_boot,
    };
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_dir(tag: &str) -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir().join(format!(
            "flowy-session-{tag}-{}-{stamp}-{id}",
            std::process::id()
        ))
    }

    #[test]
    fn packaged_windows_never_inherits_another_channels_root() {
        let roaming = std::path::Path::new("roaming");
        let local = std::path::Path::new("local");
        assert_eq!(
            super::package_roots("com.Flowy.Studio.Preview", roaming, local)
                .unwrap(),
            (local.join("FlowyStudio.1.8.Preview/data"), None)
        );
        assert_eq!(
            super::package_roots("com.Flowy.Studio", roaming, local).unwrap(),
            (roaming.join("FlowyStudio/data"), None)
        );
        assert!(
            super::package_roots("com.Flowy.Flowy", roaming, local).is_err()
        );
        #[cfg(windows)]
        {
            let Some(channel) = option_env!("FLOWY_WINDOWS_CHANNEL") else {
                return;
            };
            let dirs = directories::BaseDirs::new().unwrap();
            let expected = match channel {
                "preview" => {
                    dirs.data_local_dir().join("FlowyStudio.1.8.Preview")
                }
                "stable" => dirs.data_dir().join("FlowyStudio"),
                _ => panic!("invalid Windows channel"),
            };
            let (root, legacy) = super::startup_roots().unwrap();
            assert_eq!(root, expected.join("data"));
            assert!(legacy.is_none());
            assert!(super::windows_product_roots().unwrap().is_none());
            assert!(crate::brand::is_windows_package());
            assert_ne!(crate::brand::url_scheme(), "flowy");
        }
    }

    #[test]
    fn resolve_data_root_prefers_valid_absolute_env_override() {
        let override_dir = std::env::temp_dir().join("flowy-e2e-override");
        let project_dir = std::env::temp_dir().join("flowy-project-default");
        let cwd = std::env::temp_dir().join("flowy-cwd-default");
        let raw = format!("  {}  ", override_dir.display());
        assert_eq!(
            super::resolve_data_root(
                Some(&raw),
                Some(project_dir.clone()),
                Some(cwd.clone()),
            ),
            override_dir
        );
        assert_eq!(
            super::resolve_data_root(
                Some("relative/data"),
                Some(project_dir.clone()),
                Some(cwd.clone())
            ),
            project_dir
        );
        assert_eq!(
            super::resolve_data_root(Some("   "), None, Some(cwd.clone())),
            cwd
        );
        assert_eq!(
            super::resolve_data_root(None, None, None),
            std::path::PathBuf::from(".")
        );
    }

    #[test]
    fn runtime_temp_dir_is_created_and_writable() {
        let root = test_dir("tmp");
        let dir = ensure_runtime_temp(&root).unwrap();
        assert_eq!(dir, runtime_temp_dir(&root));
        assert!(flowy_core::fs::is_dir(&dir));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn snapshot_ignores_empty_stores_and_preserves_prior_backups() {
        let root = test_dir("empty");
        let _ = fs::remove_dir_all(&root);
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).unwrap();

        assert!(!snapshot_sessions_before_boot(&root).unwrap());
        fs::write(
            sessions.join("history.json"),
            br#"{"active":null,"sessions":[{"id":"s1","messages":[]}]}"#,
        )
        .unwrap();
        assert!(snapshot_sessions_before_boot(&root).unwrap());
        assert_eq!(
            existing_session_backups(&backups_dir(&root)).unwrap().len(),
            1
        );

        // Wiping live stores to empty must never replace or prune valid backups.
        fs::write(
            sessions.join("history.json"),
            br#"{"active":null,"sessions":[]}"#,
        )
        .unwrap();
        fs::write(sessions.join("index.json"), b"[]").unwrap();
        assert!(!snapshot_sessions_before_boot(&root).unwrap());
        let preserved = existing_session_backups(&backups_dir(&root)).unwrap();
        assert_eq!(preserved.len(), 1);
        let saved =
            fs::read_to_string(preserved[0].join("history.json")).unwrap();
        assert!(saved.contains("\"s1\""));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn snapshot_dedups_identical_data_and_keeps_latest_five() {
        let root = test_dir("rotate");
        let _ = fs::remove_dir_all(&root);
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).unwrap();

        for round in 1..=7 {
            fs::write(
                sessions.join("history.json"),
                format!(
                    r#"{{"active":"s{round}","sessions":[{{"id":"s{round}","messages":[]}}]}}"#
                ),
            )
            .unwrap();
            assert!(snapshot_sessions_before_boot(&root).unwrap());
            // Re-running with unchanged contents skips duplicate snapshot creation.
            assert!(!snapshot_sessions_before_boot(&root).unwrap());
        }

        let kept = existing_session_backups(&backups_dir(&root)).unwrap();
        assert_eq!(kept.len(), MAX_SESSION_BACKUPS);
        let newest =
            fs::read_to_string(kept.last().unwrap().join("history.json"))
                .unwrap();
        assert!(newest.contains("\"s7\""));
        let oldest_kept =
            fs::read_to_string(kept[0].join("history.json")).unwrap();
        assert!(oldest_kept.contains("\"s3\""));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn snapshot_captures_post_w1b_manifest_jsonl_and_archive_layout_with_dedup()
    {
        let root = test_dir("post-w1b-jsonl");
        let _ = fs::remove_dir_all(&root);
        let sessions = root.join("sessions");
        let archive = sessions.join("archive");
        fs::create_dir_all(&archive).unwrap();

        // Empty manifest alone with zero `.jsonl` logs is not meaningful data.
        fs::write(
            sessions.join("manifest.json"),
            br#"{"schema_version":1,"min_reader_version":1,"active":null}"#,
        )
        .unwrap();
        assert!(!snapshot_sessions_before_boot(&root).unwrap());
        assert_eq!(
            existing_session_backups(&backups_dir(&root)).unwrap().len(),
            0
        );

        // Post-W1B layout: ONLY manifest.json + s1.jsonl + archive/s2.jsonl (NO history.json, NO index.json).
        fs::write(
            sessions.join("manifest.json"),
            br#"{"schema_version":1,"min_reader_version":1,"active":"s1"}"#,
        )
        .unwrap();
        let s1_line = "{\"op\":\"snapshot\",\"record\":{\"id\":\"s1\"}}\n";
        let s2_line = "{\"op\":\"snapshot\",\"record\":{\"id\":\"s2\",\"archived\":true}}\n";
        fs::write(sessions.join("s1.jsonl"), s1_line).unwrap();
        fs::write(archive.join("s2.jsonl"), s2_line).unwrap();

        assert!(snapshot_sessions_before_boot(&root).unwrap());
        // Unchanged rerun deduplicates via `.fingerprint`.
        assert!(!snapshot_sessions_before_boot(&root).unwrap());

        let kept = existing_session_backups(&backups_dir(&root)).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(
            fs::read_to_string(kept[0].join("s1.jsonl")).unwrap(),
            s1_line
        );
        assert_eq!(
            fs::read_to_string(kept[0].join("archive").join("s2.jsonl"))
                .unwrap(),
            s2_line
        );
        assert!(flowy_core::fs::is_file(kept[0].join("manifest.json")));

        // Mutating archive/s2.jsonl changes the fingerprint and produces a second snapshot.
        fs::write(
            archive.join("s2.jsonl"),
            "{\"op\":\"snapshot\",\"record\":{\"id\":\"s2\",\"archived\":true,\"title\":\"v2\"}}\n",
        )
        .unwrap();
        assert!(snapshot_sessions_before_boot(&root).unwrap());
        assert_eq!(
            existing_session_backups(&backups_dir(&root)).unwrap().len(),
            2
        );

        // Hostile: symlink/junction inside sessions/archive fails closed.
        let outside = test_dir("post-w1b-outside");
        fs::create_dir_all(&outside).unwrap();
        let link_archive = sessions.join("archive");
        fs::remove_dir_all(&link_archive).unwrap();
        #[cfg(windows)]
        let linked = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_archive)
                .arg(&outside)
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .is_ok_and(|s| s.success())
        };
        #[cfg(unix)]
        let linked =
            std::os::unix::fs::symlink(&outside, &link_archive).is_ok();
        if linked {
            let err = snapshot_sessions_before_boot(&root).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
            let _ = fs::remove_dir(&link_archive);
        }

        // Hostile: planted symlink/junction at `root/backups` fails closed without writing outside.
        let root_b = test_dir("post-w1b-backups-link");
        let _ = fs::remove_dir_all(&root_b);
        let sessions_b = root_b.join("sessions");
        fs::create_dir_all(&sessions_b).unwrap();
        fs::write(sessions_b.join("s1.jsonl"), s1_line).unwrap();
        let outside_backups = test_dir("post-w1b-backups-outside");
        fs::create_dir_all(&outside_backups).unwrap();
        let link_backups = backups_dir(&root_b);
        #[cfg(windows)]
        let backups_linked = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_backups)
                .arg(&outside_backups)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        #[cfg(unix)]
        let backups_linked =
            std::os::unix::fs::symlink(&outside_backups, &link_backups).is_ok();
        if backups_linked {
            let err = snapshot_sessions_before_boot(&root_b).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
            assert_eq!(fs::read_dir(&outside_backups).unwrap().count(), 0);
            let _ = fs::remove_dir(&link_backups);
        }
        let _ = fs::remove_dir_all(&outside_backups);
        let _ = fs::remove_dir_all(&root_b);

        let _ = fs::remove_dir_all(&outside);
        fs::remove_dir_all(&root).unwrap();
    }
}
