//! Read-only project approval. No path crosses the desktop boundary.
//! A fresh grant is required after any change to the directory or a file.
use super::locations::approved;
use super::*;
use flowy_pa_harness::{NamedFile, ProjectTarget, ProjectView};
use flowy_platform::persistence::ensure_no_symlink_components;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
};

pub(super) type ChooseProject = Box<
    dyn Fn(&str, &str, Option<&Path>, &str, u64) -> Option<PathBuf>
        + Send
        + Sync,
>;

impl crate::ipc::PaIpc {
    #[must_use]
    pub fn on_task_project(
        &self,
        choose: impl Fn(&str, &str, Option<&Path>, &str, u64) -> Option<PathBuf>
        + Send
        + Sync
        + 'static,
    ) -> bool {
        self.gate
            .workspace
            .choose_project
            .set(Box::new(choose))
            .is_ok()
    }
}

impl Workspace {
    pub(crate) fn has_project_picker(&self) -> bool {
        self.choose_project.get().is_some()
    }
    pub(crate) fn wire_projects(
        &self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) -> Result<(), Failure> {
        let session = Arc::downgrade(gate);
        let active = Arc::downgrade(running);
        running
            .harness
            .register_project_opener(Arc::new(move |folder, task, revision| {
                let gate = session.upgrade()?;
                let epoch = gate.visible_epoch()?;
                let weak = session.clone();
                let running = active.clone();
                let stamp = epoch.clone();
                let valid = move || {
                    let (Some(gate), Some(active)) =
                        (weak.upgrade(), running.upgrade())
                    else {
                        return false;
                    };
                    gate.authorized(&stamp).is_ok()
                        && !active.gateway.is_revoked()
                        && active.gateway.has_route()
                        && gate
                            .running(&stamp)
                            .ok()
                            .flatten()
                            .is_some_and(|live| Arc::ptr_eq(&live, &active))
                };
                if !valid() {
                    return None;
                }
                if !folder.valid() {
                    return None;
                }
                let leaf = folder.name().rsplit('/').next()?;
                let expected = match folder {
                    ProjectTarget::Project(name) => {
                        let base = &gate.workspace.projects_root;
                        let path = base.join(name);
                        directory(&path)?;
                        let canonical = path.canonicalize().ok()?;
                        let root = base.canonicalize().ok()?;
                        if canonical == root || !canonical.starts_with(&root) {
                            return None;
                        }
                        Some(path)
                    }
                    ProjectTarget::LocalFolder(_) => None,
                };
                let path = gate.workspace.choose_project.get()?(
                    &epoch,
                    folder.name(),
                    expected.as_deref(),
                    task,
                    revision,
                )?;
                if expected.is_some_and(|expected| expected != path) {
                    return None;
                }
                let view = Directory::open(path, leaf, Box::new(valid))?;
                Some(Arc::new(view) as Arc<dyn ProjectView>)
            }))
            .map_err(|_| Failure::Unavailable)
    }
}

struct Directory {
    root: PathBuf,
    key: (u64, u64),
    _handle: File,
    names: BTreeMap<String, (String, [u8; 32])>,
    permit: Box<dyn Fn() -> bool + Send + Sync>,
}

fn directory(path: &Path) -> Option<(File, (u64, u64))> {
    #[cfg(windows)]
    if !matches!(path.components().next()?,std::path::Component::Prefix(p) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return None;
    }
    if !path.is_absolute()
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
    {
        return None;
    }
    ensure_no_symlink_components(path).ok()?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS allows opening a directory handle.
        options.custom_flags(0x02000000);
    }
    let f = options.open(path).ok()?;
    if !f.metadata().ok()?.is_dir() {
        return None;
    }
    #[cfg(windows)]
    let key = {
        let info = winapi_util::file::information(&f).ok()?;
        (info.volume_serial_number(), info.file_index())
    };
    #[cfg(unix)]
    let key = {
        use std::os::unix::fs::MetadataExt;
        let info = f.metadata().ok()?;
        (info.dev(), info.ino())
    };
    Some((f, key))
}

impl Directory {
    fn open(
        root: PathBuf,
        folder: &str,
        permit: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Option<Self> {
        if !permit() || root.file_name()?.to_str()? != folder {
            return None;
        }
        let (_handle, key) = directory(&root)?;
        let mut view = Self {
            root,
            key,
            _handle,
            names: BTreeMap::new(),
            permit,
        };
        // Only approved immediate text files. No traversal, hidden files,
        // directory aliases or hard links, including on a later read.
        for (index, entry) in std::fs::read_dir(&view.root).ok()?.enumerate() {
            if index >= 1024 || !(view.permit)() {
                return None;
            }
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned)
            else {
                continue;
            };
            if name.starts_with('.')
                || name.contains(['\\', '/', ':'])
                || name.chars().any(char::is_control)
            {
                continue;
            }
            let Some(data) = approved(&entry.path(), &view.named(&name)?, None)
            else {
                continue;
            };
            if view.names.len() >= 256 {
                return None;
            }
            view.names.insert(
                name,
                (data.identity, Sha256::digest(data.text.as_bytes()).into()),
            );
        }
        view.valid().then_some(view)
    }
    fn named(&self, name: &str) -> Option<NamedFile> {
        Some(NamedFile {
            folder: self.root.file_name()?.to_str()?.into(),
            name: name.into(),
            desktop: false,
        })
    }
}
impl ProjectView for Directory {
    fn valid(&self) -> bool {
        (self.permit)()
            && directory(&self.root).is_some_and(|(_, key)| key == self.key)
    }
    fn files(&self) -> Option<Vec<String>> {
        if !self.valid() {
            return None;
        }
        Some(self.names.keys().cloned().collect())
    }
    fn read(&self, name: &str) -> Option<String> {
        if !self.valid() {
            return None;
        }
        let (id, digest) = self.names.get(name)?;
        let data =
            approved(&self.root.join(name), &self.named(name)?, Some(id))?;
        (self.valid()
            && &<[u8; 32]>::from(Sha256::digest(data.text.as_bytes()))
                == digest)
            .then_some(data.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    #[test]
    fn project_grant_is_read_only_and_expires_on_replacement_or_revocation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Field");
        std::fs::create_dir_all(root.join("child")).unwrap();
        let selected = root.join("data.md");
        std::fs::write(&selected, "original").unwrap();
        std::fs::write(root.join(".hidden.md"), "hidden").unwrap();
        std::fs::write(root.join("child/unseen.md"), "private").unwrap();
        std::fs::write(temp.path().join("other.md"), "other").unwrap();
        let flag = Arc::new(AtomicBool::new(true));
        let open = || {
            let valid = flag.clone();
            Directory::open(
                root.clone(),
                "Field",
                Box::new(move || valid.load(Ordering::SeqCst)),
            )
            .unwrap()
        };
        assert!(
            Directory::open(root.clone(), "Other", Box::new(|| true)).is_none()
        );
        let grant = open();
        assert_eq!(grant.files().unwrap(), ["data.md"]);
        assert_eq!(grant.read("data.md").unwrap(), "original");
        for name in ["../other.md", "child/unseen.md", ".hidden.md", "data"] {
            assert!(grant.read(name).is_none());
        }
        std::fs::rename(&selected, root.join("old.md")).unwrap();
        std::fs::write(&selected, "replacement").unwrap();
        assert!(grant.read("data.md").is_none());
        let revised = open();
        std::fs::write(&selected, "another text").unwrap();
        assert!(
            revised.read("data.md").is_none(),
            "same file modified in place"
        );
        std::fs::write(&selected, "replacement").unwrap();
        let next = open();
        assert_eq!(next.read("data.md").unwrap(), "replacement");
        flag.store(false, Ordering::SeqCst);
        assert!(next.files().is_none() && next.read("data.md").is_none());
        assert_eq!(
            std::fs::read_to_string(root.join("old.md")).unwrap(),
            "original"
        );
    }
}
