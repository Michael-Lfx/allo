//! Account-local work documents and immutable chat copies. The caller owns
//! the message association; an asset is not a receipt for a visible reply.

use std::fs::{File, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};

use flowy_platform::{
    fs,
    persistence::{
        CreateError, atomic_create_durable, ensure_no_symlink_components,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(super) const MAX_BYTES: u64 = 100 * 1024 * 1024;
pub(super) const EDIT_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Asset {
    pub id: String,
    pub task: String,
    pub revision: u64,
    pub name: String,
    pub sha256: String,
}

fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id)
        .is_ok_and(|v| v.get_version_num() == 7 && v.to_string() == id)
}

fn document_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some((stem, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    if !matches!(ext, "txt" | "md" | "html")
        || name.starts_with('.')
        || name != name.trim()
        || name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        || name.chars().any(char::is_control)
        || lower.contains("credential")
        || lower.contains("secret")
        || lower.starts_with("id_rsa")
        || lower.starts_with("id_ed25519")
        || lower.starts_with("id_ecdsa")
    {
        return false;
    }
    // Windows reserves device names even with extensions or superscript digits.
    let device = stem.split('.').next().unwrap_or_default().trim_end();
    !matches!(device, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        && !matches!(
            device
                .strip_prefix("com")
                .or_else(|| device.strip_prefix("lpt")),
            Some(
                "0" | "1"
                    | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "¹"
                    | "²"
                    | "³"
            )
        )
}

fn document_path(
    root: &Path,
    task: &str,
    rev: u64,
    name: &str,
    snapshot: Option<&str>,
) -> Result<PathBuf, String> {
    if !valid_id(task)
        || !document_name(name)
        || snapshot.is_some_and(|id| !valid_id(id))
    {
        return Err("invalid document identity or name".into());
    }
    let path = match snapshot {
        Some(id) => root
            .join("assets")
            .join(task)
            .join(rev.to_string())
            .join(id),
        None => root.join("work").join(task).join(rev.to_string()),
    }
    .join(name);
    ensure_no_symlink_components(&path).map_err(|_| "unsafe document path")?;
    Ok(path)
}

fn create(path: &Path, bytes: &[u8]) -> Result<(), String> {
    atomic_create_durable(path, bytes).map_err(|err| match err {
        CreateError::NotCreated(e) => {
            format!("document not created ({})", e.kind())
        }
        CreateError::Cleanup(_) | CreateError::DirectorySync(_) => {
            "document already created, persistence unconfirmed".into()
        }
    })
}

pub(super) fn valid_text(content: &str) -> bool {
    content.len() as u64 <= MAX_BYTES
        && !content.trim().is_empty()
        && !content.contains('\0')
}

/// Replace only the private working file last written by this invocation.
/// Compare through the checked reader immediately before the durable rename.
pub(super) fn replace_working(
    root: &Path,
    task: &str,
    rev: u64,
    name: &str,
    expected: &[u8; 32],
    content: &str,
) -> Result<(), String> {
    let path = document_path(root, task, rev, name, None)?;
    if !valid_text(content) {
        return Err("invalid working document".into());
    }
    flowy_platform::persistence::atomic_write_durable_guarded(
        &path,
        content.as_bytes(),
        || {
            let bytes = load(&path, false).map_err(std::io::Error::other)?;
            if <[u8; 32]>::from(Sha256::digest(bytes)) != *expected {
                return Err(std::io::Error::other("working file changed"));
            }
            Ok(())
        },
    )
    .map_err(|_| "working file replacement not confirmed".to_owned())
}

pub fn write(
    root: &Path,
    task: &str,
    rev: u64,
    name: &str,
    content: &str,
) -> Result<(), String> {
    if !valid_text(content) {
        return Err("expected a nonempty text document up to 100 MiB".into());
    }
    create(
        &document_path(root, task, rev, name, None)?,
        content.as_bytes(),
    )
}

fn single_file(file: &File) -> Result<Metadata, String> {
    let meta = file.metadata().map_err(|_| "cannot inspect document")?;
    #[cfg(windows)]
    let links = winapi_util::file::information(file)
        .map_err(|_| "cannot inspect document links")?
        .number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&meta);
    if !meta.is_file() || fs::is_windows_reparse_point(&meta) || links != 1 {
        return Err("not a standalone document".into());
    }
    Ok(meta)
}

fn load(path: &Path, snapshot: bool) -> Result<Vec<u8>, String> {
    let file =
        fs::open_regular_reader(path).map_err(|_| "document unavailable")?;
    let meta = single_file(&file)?;
    if meta.len() > MAX_BYTES || (snapshot && !meta.permissions().readonly()) {
        return Err("invalid document file".into());
    }
    // Do not accept alternate spellings or short-name aliases on Windows.
    let parent = path.parent().ok_or("missing document directory")?;
    if !fs::read_dir(parent)
        .map_err(|_| "cannot inspect document directory")?
        .any(|entry| {
            entry.is_ok_and(|e| {
                Some(e.file_name().as_os_str()) == path.file_name()
            })
        })
    {
        return Err("document name mismatch".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read document")?;
    if bytes.len() as u64 != meta.len() {
        return Err("document size changed while reading".into());
    }
    Ok(bytes)
}

pub fn exists(
    root: &Path,
    task: &str,
    rev: u64,
    name: &str,
) -> Result<bool, String> {
    fs::exists(document_path(root, task, rev, name, None)?)
        .map_err(|_| "cannot inspect working file".into())
}

pub fn read(
    root: &Path,
    task: &str,
    rev: u64,
    name: &str,
) -> Result<String, String> {
    let path = document_path(root, task, rev, name, None)?;
    String::from_utf8(load(&path, false)?)
        .ok()
        .filter(|text| valid_text(text))
        .ok_or_else(|| "invalid text document".into())
}

// Seal the checked file itself, never a path resolved a second time.
fn seal(path: &Path) -> Result<(), String> {
    ensure_no_symlink_components(path).map_err(|_| "unsafe snapshot path")?;
    #[cfg(windows)]
    let file = {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        fs::open_with(path, &options)
    };
    #[cfg(unix)]
    let file = fs::open_regular_reader(path);
    let file = file.map_err(|_| "cannot inspect new snapshot")?;
    let mut permissions = single_file(&file)?.permissions();
    permissions.set_readonly(true);
    file.set_permissions(permissions)
        .map_err(|_| "cannot seal snapshot".into())
}

#[cfg(test)]
pub fn show(
    root: &Path,
    task: &str,
    rev: u64,
    name: &str,
) -> Result<Asset, String> {
    let text = read(root, task, rev, name)?;
    snapshot(root, task, rev, name, &text)
}

pub(super) fn snapshot(
    root: &Path,
    task: &str,
    rev: u64,
    name: &str,
    text: &str,
) -> Result<Asset, String> {
    if !valid_text(text) {
        return Err("invalid text document".into());
    }
    let asset = Asset {
        id: Uuid::now_v7().to_string(),
        task: task.to_owned(),
        revision: rev,
        name: name.to_owned(),
        sha256: format!("{:x}", Sha256::digest(text.as_bytes())),
    };
    let path = document_path(root, task, rev, name, Some(&asset.id))?;
    create(&path, text.as_bytes())?;
    seal(&path)?;
    open(root, &asset)?;
    Ok(asset)
}

pub fn open(root: &Path, asset: &Asset) -> Result<Vec<u8>, String> {
    let path = document_path(
        root,
        &asset.task,
        asset.revision,
        &asset.name,
        Some(&asset.id),
    )?;
    let bytes = load(&path, true)?;
    if format!("{:x}", Sha256::digest(&bytes)) != asset.sha256 {
        return Err("snapshot content mismatch".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_workspace_can_publish_a_non_ascii_document() {
        let dir = tempfile::tempdir().unwrap();
        let name = "FTS5-图书馆入门与检索训练文档.md";
        let task = Uuid::now_v7().to_string();
        let root = dir
            .path()
            .join("trial")
            .join(Uuid::now_v7().to_string())
            .join("b".repeat(64));
        let body = "图书馆".repeat(1055);
        write(&root, &task, 1, name, &body).unwrap();
        assert_eq!(read(&root, &task, 1, name).unwrap(), body);
        let file = show(&root, &task, 1, name).unwrap();
        assert_eq!(open(&root, &file).unwrap(), body.as_bytes());
    }

    #[test]
    fn an_original_and_a_revision_have_independent_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let task = Uuid::now_v7().to_string();
        let name = "星岚 通知.md";
        let original = "# 2月16日\r\n";
        write(root, &task, 1, name, original).unwrap();
        assert!(write(root, &task, 1, name, "覆盖").is_err());
        assert_eq!(read(root, &task, 1, name).unwrap(), original);
        let first = show(root, &task, 1, name).unwrap();
        write(root, &task, 2, name, "# 3月1日").unwrap();
        let second = show(root, &task, 2, name).unwrap();
        assert_ne!(first.id, second.id);
        let snapshot = root
            .join("assets")
            .join(&task)
            .join("1")
            .join(&first.id)
            .join(name);
        assert!(fs::metadata(&snapshot).unwrap().permissions().readonly());
        let work = root.join("work").join(&task).join("1").join(name);
        fs::write(&work, "工作文件已变").unwrap();
        assert_eq!(open(root, &first).unwrap(), original.as_bytes());
        assert_eq!(open(root, &second).unwrap(), "# 3月1日".as_bytes());
        let mut other = first.clone();
        other.revision = 2;
        assert!(open(root, &other).is_err());
        other = first.clone();
        other.id = "..".into();
        assert!(open(root, &other).is_err());
        other = first.clone();
        other.task = Uuid::now_v7().to_string();
        assert!(open(root, &other).is_err());
        other = first.clone();
        other.name = "星岚 通知.MD".into();
        assert!(open(root, &other).is_err());
        let readonly = fs::metadata(&snapshot).unwrap().permissions();
        fs::set_permissions(
            &snapshot,
            fs::metadata(&work).unwrap().permissions(),
        )
        .unwrap();
        fs::write(&snapshot, "内容不符").unwrap();
        fs::set_permissions(&snapshot, readonly).unwrap();
        assert!(open(root, &first).is_err());
    }

    #[test]
    fn refuse_unsafe_names_missing_and_empty_documents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let task = Uuid::now_v7().to_string();
        for name in [
            "../x.txt",
            r"..\x.md",
            r"C:\x.md",
            "x:y.txt",
            "a.txt.",
            "a.txt ",
            "NUL.txt",
            "con .txt",
            "aux.more.md",
            "Lpt1.md",
            "COM¹.md",
            ".env.txt",
            "secret.md",
            "credential.txt",
            "x.bin",
            "x.md.exe",
            "x\n.md",
        ] {
            assert!(write(root, &task, 1, name, "text").is_err(), "{name}");
            assert!(read(root, &task, 1, name).is_err(), "{name}");
            assert!(show(root, &task, 1, name).is_err(), "{name}");
        }
        assert!(write(root, "..", 1, "x.md", "text").is_err());
        assert!(write(root, &task, 1, "x.md", "  ").is_err());
        assert!(show(root, &task, 1, "x.md").is_err());
        assert!(!fs::exists(root.join("assets")).unwrap());
    }

    #[test]
    fn hard_link_cannot_supply_a_work_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let task = Uuid::now_v7().to_string();
        write(root, &task, 1, "x.txt", "text").unwrap();
        let source = root.join("work").join(&task).join("1").join("x.txt");
        fs::hard_link(&source, root.join("other.txt")).unwrap();
        assert!(read(root, &task, 1, "x.txt").is_err());
        assert!(show(root, &task, 1, "x.txt").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_parent_cannot_receive_a_document() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let task = Uuid::now_v7().to_string();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("work"))
            .unwrap();
        assert!(write(dir.path(), &task, 1, "a.html", "<html>").is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
