//! Persistent recent local workspaces (MRU) for session-first folder binding.
//!
//! Replaces heavy named project containers with a lightweight MRU list stored in
//! `recent_workspaces.json`. When absent on first boot, entries from a legacy
//! `projects.json` are migrated and persisted best-effort to
//! `recent_workspaces.json` (leaving `projects.json` untouched) so existing
//! users keep their frequent folders automatically.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FORMAT: &str = "flowy.recent_workspaces";
const VERSION: u32 = 1;
const FILE_NAME: &str = "recent_workspaces.json";
const MAX_RECENT_UNPINNED: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentWorkspace {
    pub root: PathBuf,
    #[serde(default)]
    pub last_used_at: u64,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug)]
pub enum WorkspaceError {
    FolderUnavailable,
    Storage,
}

impl WorkspaceError {
    #[must_use]
    pub const fn notice_key(&self) -> &'static str {
        match self {
            Self::FolderUnavailable => "project.invalid_folder",
            Self::Storage => "project.storage_error",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct RecentWorkspaceFile {
    format: String,
    version: u32,
    workspaces: Vec<RecentWorkspace>,
}

#[must_use]
pub fn path(root: &Path) -> PathBuf {
    root.join(FILE_NAME)
}

#[must_use]
pub fn root_available(root: &Path) -> bool {
    crate::ports::resolve_safe_local_dir(root)
        .is_some_and(|safe| fs::read_dir(&safe).is_ok())
}

/// Strip Windows verbatim extended prefixes (`\\?\` / `\\?\UNC\`) returned by
/// `std::fs::canonicalize` so stored paths stay clean and compatible with
/// Win32 APIs and `artifact_source::open`.
#[must_use]
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.as_os_str().to_string_lossy();
        for prefix in [r"\\?\UNC\", r"//?/UNC/"] {
            if let Some(rest) = raw.strip_prefix(prefix) {
                return PathBuf::from(format!(r"\\{rest}"));
            }
        }
        for prefix in [r"\\?\", r"//?/"] {
            if let Some(rest) = raw.strip_prefix(prefix) {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

/// Validate and normalize a user-selected directory for session binding,
/// rejecting unsafe paths, UNC shares, device namespaces, and leaf symlinks /
/// NTFS junctions via `ports::resolve_safe_local_dir`.
#[must_use]
pub fn normalize_bound_folder(folder: &Path) -> Option<PathBuf> {
    let safe = crate::ports::resolve_safe_local_dir(folder)?;
    let clean = strip_verbatim_prefix(&safe);
    fs::read_dir(&clean).ok()?;
    Some(clean)
}

/// Pure in-memory lexical key for path comparison inside UI render paths
/// without touching the filesystem.
#[must_use]
pub fn lexical_path_key(path: &Path) -> String {
    let clean = strip_verbatim_prefix(path);
    #[cfg(windows)]
    {
        clean
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    }
    #[cfg(not(windows))]
    {
        clean.to_string_lossy().trim_end_matches('/').to_owned()
    }
}

/// Pure in-memory path equality for UI render loops (zero filesystem I/O).
#[must_use]
pub fn paths_equal_lexical(left: &Path, right: &Path) -> bool {
    lexical_path_key(left) == lexical_path_key(right)
}

#[must_use]
pub fn paths_equal(left: &Path, right: &Path) -> bool {
    let normalize = |p: &Path| {
        let resolved = crate::ports::resolve_safe_local_dir(p)
            .unwrap_or_else(|| p.to_path_buf());
        lexical_path_key(&resolved)
    };
    normalize(left) == normalize(right)
}

fn now_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

pub fn load(root: &Path) -> io::Result<Vec<RecentWorkspace>> {
    let bytes = match fs::read(path(root)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let file: RecentWorkspaceFile = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if file.format != FORMAT || file.version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported recent workspaces format",
        ));
    }
    Ok(file.workspaces)
}

const LEGACY_PROJECTS_FORMAT: &str = "flowy.projects";
const LEGACY_PROJECTS_VERSION: u32 = 1;
const LEGACY_PROJECTS_FILE_NAME: &str = "projects.json";

#[derive(Deserialize)]
struct LegacyProjectRecord {
    root: PathBuf,
    #[serde(default)]
    pinned: bool,
}

#[derive(Deserialize)]
struct LegacyProjectFile {
    format: String,
    version: u32,
    projects: Vec<LegacyProjectRecord>,
}

fn load_legacy_projects(root: &Path) -> io::Result<Vec<LegacyProjectRecord>> {
    let bytes = match fs::read(root.join(LEGACY_PROJECTS_FILE_NAME)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let file: LegacyProjectFile = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if file.format != LEGACY_PROJECTS_FORMAT
        || file.version != LEGACY_PROJECTS_VERSION
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported legacy project registry format",
        ));
    }
    Ok(file.projects)
}

/// Load `recent_workspaces.json`, migrating entries from legacy `projects.json`
/// when `recent_workspaces.json` does not exist yet.
///
/// When `projects.json` yields non-empty entries, the migrated list is
/// persisted to `recent_workspaces.json` on a best-effort basis while leaving
/// `projects.json` intact; a persistence error does not fail the load.
pub fn load_or_migrate(root: &Path) -> io::Result<Vec<RecentWorkspace>> {
    load_or_migrate_with_save(root, save)
}

fn load_or_migrate_with_save(
    root: &Path,
    persist: impl FnOnce(&Path, &[RecentWorkspace]) -> io::Result<()>,
) -> io::Result<Vec<RecentWorkspace>> {
    if path(root).exists() {
        return load(root);
    }
    let Ok(legacy) = load_legacy_projects(root) else {
        return Ok(Vec::new());
    };
    if legacy.is_empty() {
        return Ok(Vec::new());
    }
    let stamp = now_ms();
    let mut migrated = Vec::with_capacity(legacy.len());
    for (idx, project) in legacy.into_iter().enumerate() {
        let clean_root = strip_verbatim_prefix(&project.root);
        if migrated
            .iter()
            .any(|item: &RecentWorkspace| paths_equal(&item.root, &clean_root))
        {
            continue;
        }
        migrated.push(RecentWorkspace {
            root: clean_root,
            last_used_at: stamp.saturating_sub(idx as u64),
            pinned: project.pinned,
        });
    }
    sort_and_trim(&mut migrated);
    if !migrated.is_empty() {
        let _ = persist(root, &migrated);
    }
    Ok(migrated)
}

pub fn save(root: &Path, workspaces: &[RecentWorkspace]) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(&RecentWorkspaceFile {
        format: FORMAT.into(),
        version: VERSION,
        workspaces: workspaces.to_vec(),
    })
    .map_err(io::Error::other)?;
    flowy_core::persistence::atomic_write(&path(root), &bytes)
}

fn sort_and_trim(items: &mut Vec<RecentWorkspace>) {
    items.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.last_used_at.cmp(&a.last_used_at))
    });
    let mut unpinned_seen = 0_usize;
    items.retain(|item| {
        if item.pinned {
            return true;
        }
        unpinned_seen += 1;
        unpinned_seen <= MAX_RECENT_UNPINNED
    });
}

/// Validate `folder`, record it at the top of the recent workspace MRU list,
/// and persist atomically without touching any files inside `folder`.
pub fn record_recent(
    app_root: &Path,
    workspaces: &mut Vec<RecentWorkspace>,
    folder: &Path,
) -> Result<RecentWorkspace, WorkspaceError> {
    let clean_root = normalize_bound_folder(folder)
        .ok_or(WorkspaceError::FolderUnavailable)?;
    let mut next = workspaces.clone();
    let existing_pinned = next
        .iter()
        .find(|item| paths_equal(&item.root, &clean_root))
        .is_some_and(|item| item.pinned);
    next.retain(|item| !paths_equal(&item.root, &clean_root));
    let entry = RecentWorkspace {
        root: clean_root,
        last_used_at: now_ms(),
        pinned: existing_pinned,
    };
    next.insert(0, entry.clone());
    sort_and_trim(&mut next);
    save(app_root, &next).map_err(|_| WorkspaceError::Storage)?;
    *workspaces = next;
    Ok(entry)
}

/// Remove `folder` from the MRU list without deleting anything on disk.
pub fn remove_recent(
    app_root: &Path,
    workspaces: &mut Vec<RecentWorkspace>,
    folder: &Path,
) -> Result<(), WorkspaceError> {
    let mut next = workspaces.clone();
    next.retain(|item| !paths_equal(&item.root, folder));
    save(app_root, &next).map_err(|_| WorkspaceError::Storage)?;
    *workspaces = next;
    Ok(())
}

/// Toggle the pinned state of `folder` inside the MRU list and persist
/// atomically without touching any files inside `folder`.
pub fn toggle_pinned(
    app_root: &Path,
    workspaces: &mut Vec<RecentWorkspace>,
    folder: &Path,
) -> Result<bool, WorkspaceError> {
    let mut next = workspaces.clone();
    let Some(item) =
        next.iter_mut().find(|item| paths_equal(&item.root, folder))
    else {
        return Ok(false);
    };
    item.pinned = !item.pinned;
    let pinned = item.pinned;
    sort_and_trim(&mut next);
    save(app_root, &next).map_err(|_| WorkspaceError::Storage)?;
    *workspaces = next;
    Ok(pinned)
}

/// Short leaf directory name for composer pills and badges.
#[must_use]
pub fn folder_basename(root: &Path) -> String {
    let clean = strip_verbatim_prefix(root);
    clean
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| crate::ports::display_path(&clean), str::to_owned)
}

/// Compact path label for the chat header pill (e.g. `.../parent/leaf` or
/// `~/repo`), preserving the most informative trailing segments while keeping
/// the chat title legible.
#[must_use]
pub fn compact_workspace_path(root: &Path) -> String {
    let clean = strip_verbatim_prefix(root);
    let display = crate::ports::display_path(&clean);
    let normalized = display.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return display;
    }
    let segments: Vec<&str> =
        trimmed.split('/').filter(|part| !part.is_empty()).collect();
    if segments.len() <= 2 {
        return trimmed.to_owned();
    }
    let parent = segments[segments.len() - 2];
    let leaf = segments[segments.len() - 1];
    let has_drive =
        matches!(clean.components().next(), Some(Component::Prefix(_)));
    if has_drive && segments.len() == 3 {
        return trimmed.to_owned();
    }
    format!("\u{2026}/{parent}/{leaf}")
}

#[cfg(test)]
mod tests {
    use super::{
        LEGACY_PROJECTS_FILE_NAME, LEGACY_PROJECTS_FORMAT,
        LEGACY_PROJECTS_VERSION, RecentWorkspace, compact_workspace_path,
        folder_basename, load, load_or_migrate, load_or_migrate_with_save,
        normalize_bound_folder, path, paths_equal, paths_equal_lexical,
        record_recent, remove_recent, root_available, save, toggle_pinned,
    };
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "flowy-recent-ws-{tag}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recent_workspaces_record_dedup_trim_and_remove_without_deleting_folder()
    {
        let scratch = Scratch::new("mru");
        let mut items = Vec::<RecentWorkspace>::new();
        let mut dirs = Vec::new();
        for idx in 0..10 {
            let dir = scratch.0.join(format!("repo-{idx}"));
            fs::create_dir_all(&dir).unwrap();
            record_recent(&scratch.0, &mut items, &dir).unwrap();
            dirs.push(dir);
        }
        assert_eq!(items.len(), 8, "unpinned MRU should cap at 8 entries");
        assert_eq!(load(&scratch.0).unwrap().len(), 8);

        let target = &dirs[9];
        let normalized = normalize_bound_folder(target).unwrap();
        assert_eq!(items[0].root, normalized);
        #[cfg(windows)]
        assert!(
            !items[0].root.to_string_lossy().starts_with(r"\\?\"),
            "stored path must strip Windows verbatim prefix"
        );

        remove_recent(&scratch.0, &mut items, target).unwrap();
        assert_eq!(items.len(), 7);
        assert!(
            target.is_dir(),
            "removing a recent workspace must keep its local directory intact"
        );
        assert_eq!(
            path(&scratch.0).file_name().unwrap(),
            "recent_workspaces.json"
        );
    }

    #[test]
    fn migrates_legacy_projects_json_writes_recent_file_and_prefers_it_on_restart()
     {
        let scratch = Scratch::new("migrate");
        let folder = scratch.0.join("legacy-repo");
        fs::create_dir_all(&folder).unwrap();
        let legacy_path = scratch.0.join(LEGACY_PROJECTS_FILE_NAME);
        let payload = serde_json::json!({
            "format": LEGACY_PROJECTS_FORMAT,
            "version": LEGACY_PROJECTS_VERSION,
            "projects": [{
                "id": "proj-1",
                "name": "Legacy",
                "root": folder,
                "pinned": true
            }]
        });
        fs::write(&legacy_path, serde_json::to_vec_pretty(&payload).unwrap())
            .unwrap();

        let migrated = load_or_migrate(&scratch.0).unwrap();
        assert_eq!(migrated.len(), 1);
        assert!(migrated[0].pinned);
        assert_eq!(folder_basename(&migrated[0].root), "legacy-repo");
        assert!(
            path(&scratch.0).is_file(),
            "first import must persist recent_workspaces.json"
        );
        assert!(
            legacy_path.is_file(),
            "first import must leave legacy projects.json intact"
        );

        let persisted = load(&scratch.0).unwrap();
        assert_eq!(persisted, migrated);

        // Even if legacy projects.json changes or disappears later, restart
        // reads recent_workspaces.json preferentially.
        fs::remove_file(&legacy_path).unwrap();
        let reloaded = load_or_migrate(&scratch.0).unwrap();
        assert_eq!(reloaded, migrated);
    }

    #[test]
    fn load_or_migrate_prefers_existing_recent_file_without_overwriting() {
        let scratch = Scratch::new("existing-recent");
        let current_folder = scratch.0.join("current-repo");
        let legacy_folder = scratch.0.join("legacy-repo");
        fs::create_dir_all(&current_folder).unwrap();
        fs::create_dir_all(&legacy_folder).unwrap();

        let existing = vec![RecentWorkspace {
            root: current_folder,
            last_used_at: 42,
            pinned: false,
        }];
        save(&scratch.0, &existing).unwrap();
        let before_bytes = fs::read(path(&scratch.0)).unwrap();

        let legacy_path = scratch.0.join(LEGACY_PROJECTS_FILE_NAME);
        let payload = serde_json::json!({
            "format": LEGACY_PROJECTS_FORMAT,
            "version": LEGACY_PROJECTS_VERSION,
            "projects": [{
                "id": "proj-legacy",
                "name": "Legacy",
                "root": legacy_folder,
                "pinned": true
            }]
        });
        fs::write(&legacy_path, serde_json::to_vec_pretty(&payload).unwrap())
            .unwrap();

        let loaded = load_or_migrate(&scratch.0).unwrap();
        assert_eq!(loaded, existing);
        assert_eq!(fs::read(path(&scratch.0)).unwrap(), before_bytes);
        assert!(legacy_path.is_file());
    }

    #[test]
    fn first_import_returns_migrated_list_when_persist_fails() {
        let scratch = Scratch::new("migrate-write-fail");
        let folder = scratch.0.join("legacy-repo");
        fs::create_dir_all(&folder).unwrap();
        let legacy_path = scratch.0.join(LEGACY_PROJECTS_FILE_NAME);
        let payload = serde_json::json!({
            "format": LEGACY_PROJECTS_FORMAT,
            "version": LEGACY_PROJECTS_VERSION,
            "projects": [{
                "id": "proj-1",
                "name": "Legacy",
                "root": folder,
                "pinned": true
            }]
        });
        fs::write(&legacy_path, serde_json::to_vec_pretty(&payload).unwrap())
            .unwrap();

        let migrated = load_or_migrate_with_save(&scratch.0, |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated read-only store",
            ))
        })
        .expect("persist failure must not fail load_or_migrate");

        assert_eq!(migrated.len(), 1);
        assert!(migrated[0].pinned);
        assert_eq!(folder_basename(&migrated[0].root), "legacy-repo");
        assert!(
            !path(&scratch.0).exists(),
            "failed persist must not create recent_workspaces.json"
        );
        assert!(
            legacy_path.is_file(),
            "persist failure must leave legacy projects.json intact"
        );
    }

    #[test]
    fn compact_workspace_path_keeps_trailing_parent_and_leaf() {
        let deep = Path::new("/Users/alice/workspace/git_clone_test/allo");
        assert_eq!(
            compact_workspace_path(deep),
            "\u{2026}/git_clone_test/allo"
        );
        let short = Path::new("/tmp/demo");
        assert_eq!(compact_workspace_path(short), "/tmp/demo");
        assert_eq!(folder_basename(deep), "allo");
    }

    #[test]
    fn paths_equal_lexical_and_toggle_pinned_persist_above_mru_cap() {
        assert!(paths_equal_lexical(
            Path::new("/tmp/alpha/"),
            Path::new("/tmp/alpha")
        ));
        #[cfg(windows)]
        assert!(paths_equal_lexical(
            Path::new(r"C:\Work\Alpha\"),
            Path::new("c:/work/alpha")
        ));

        let scratch = Scratch::new("pin");
        let mut items = Vec::<RecentWorkspace>::new();
        let mut dirs = Vec::new();
        for idx in 0..10 {
            let dir = scratch.0.join(format!("repo-{idx}"));
            fs::create_dir_all(&dir).unwrap();
            dirs.push(dir);
        }

        let first_normalized = normalize_bound_folder(&dirs[0]).unwrap();
        let first_alias = dirs[0].join(".").join("..").join("repo-0");
        assert!(
            !paths_equal_lexical(&first_normalized, &first_alias),
            "alias path must differ lexically to exercise canonical matching"
        );
        record_recent(&scratch.0, &mut items, &dirs[0]).unwrap();
        let pinned =
            toggle_pinned(&scratch.0, &mut items, &first_alias).unwrap();
        assert!(pinned);
        assert!(items[0].pinned);

        for dir in &dirs[1..] {
            record_recent(&scratch.0, &mut items, dir).unwrap();
        }
        assert_eq!(items.len(), 9, "pinned entry must survive 8-item MRU cap");
        assert!(items[0].pinned);
        assert!(paths_equal(&items[0].root, &dirs[0]));
        assert!(paths_equal_lexical(&items[0].root, &first_normalized));
        let persisted = load(&scratch.0).unwrap();
        assert_eq!(persisted.len(), 9);
        assert!(persisted[0].pinned);
        assert!(paths_equal(&persisted[0].root, &dirs[0]));
        assert!(paths_equal_lexical(&persisted[0].root, &first_normalized));

        let still_pinned =
            toggle_pinned(&scratch.0, &mut items, &dirs[0]).unwrap();
        assert!(!still_pinned);
        assert_eq!(items.len(), 8);
        assert!(
            dirs[0].is_dir(),
            "toggling pin state must never touch the local directory"
        );

        // Removing an already-deleted workspace entry still matches via the
        // stored normalized path (lexical fallback in `paths_equal`).
        let doomed = items[0].root.clone();
        fs::remove_dir_all(&doomed).unwrap();
        assert!(!root_available(&doomed));
        remove_recent(&scratch.0, &mut items, &doomed).unwrap();
        assert_eq!(items.len(), 7);
    }

    #[test]
    fn normalize_and_availability_reject_leaf_symlink_or_junction() {
        let scratch = Scratch::new("reparse");
        let real_dir = scratch.0.join("real-target");
        let link_dir = scratch.0.join("linked-target");
        fs::create_dir_all(&real_dir).unwrap();

        assert!(normalize_bound_folder(&real_dir).is_some());
        assert!(root_available(&real_dir));

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real_dir, &link_dir)
                .expect("create unix dir symlink");
        }
        #[cfg(windows)]
        {
            let output = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_dir)
                .arg(&real_dir)
                .output()
                .expect("invoke mklink /J");
            assert!(
                output.status.success(),
                "mklink /J failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }

        assert!(
            normalize_bound_folder(&link_dir).is_none(),
            "leaf symlink or NTFS junction must be rejected on bind"
        );
        assert!(
            !root_available(&link_dir),
            "leaf symlink or NTFS junction must report unavailable"
        );

        #[cfg(windows)]
        let _ = fs::remove_dir(&link_dir);
    }
}
