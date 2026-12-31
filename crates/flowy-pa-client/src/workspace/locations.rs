//! User-approved file reads for an individual Work revision.
use super::*;
use flowy_pa_harness::{FileEvidence, NamedFile};
use flowy_platform::{fs, persistence::ensure_no_symlink_components};
use std::{fs::File, io::Read};

pub(super) type ChooseFile =
    Box<dyn Fn(&str, &str, &str, bool) -> Option<PathBuf> + Send + Sync>;

impl crate::ipc::PaIpc {
    /// Bind a native, explicit single-file approval. The IPC request cannot supply a path.
    #[must_use]
    pub fn on_task_file(
        &self,
        choose: impl Fn(&str, &str, &str, bool) -> Option<PathBuf>
        + Send
        + Sync
        + 'static,
    ) -> bool {
        self.gate
            .workspace
            .choose_file
            .set(Box::new(choose))
            .is_ok()
    }
}

impl Workspace {
    pub(crate) fn wire_task_files(
        &self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) -> Result<(), Failure> {
        let session = Arc::downgrade(gate);
        let active = Arc::downgrade(running);
        running
            .harness
            .register_task_files(Arc::new(move |named, previous, current| {
                let gate = session.upgrade()?;
                let running = active.upgrade()?;
                let epoch = gate.visible_epoch()?;
                let valid =
                    || {
                        current()
                            && gate.authorized(&epoch).is_ok()
                            && !running.gateway.is_revoked()
                            && running.gateway.has_route()
                            && gate.running(&epoch).ok().flatten().is_some_and(
                                |live| Arc::ptr_eq(&live, &running),
                            )
                    };
                if !valid() {
                    return None;
                }
                let selected = gate.workspace.choose_file.get()?(
                    &epoch,
                    &named.folder,
                    &named.name,
                    named.desktop,
                )?;
                if !valid() {
                    return None;
                }
                let result = approved(&selected, named, previous)?;
                valid().then_some(result)
            }))
            .map_err(|_| Failure::Unavailable)
    }
}

fn file_key(file: &File) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        let info = winapi_util::file::information(file).ok()?;
        (info.number_of_links() == 1)
            .then(|| (info.volume_serial_number(), info.file_index()))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().ok()?;
        (meta.nlink() == 1).then(|| (meta.dev(), meta.ino()))
    }
}

pub(super) fn approved(
    path: &Path,
    named: &NamedFile,
    previous: Option<&str>,
) -> Option<FileEvidence> {
    const LIMIT: u64 = 64 * 1024;
    #[cfg(windows)]
    if !matches!(path.components().next()?,std::path::Component::Prefix(p) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return None;
    }
    let leaf = path.file_name()?.to_str()?;
    if !path.is_absolute()
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
        || path.parent()?.file_name()?.to_str()? != named.folder
        || (leaf != named.name
            && (named.name.contains('.')
                || path.file_stem()?.to_str()? != named.name))
        || !matches!(
            path.extension()?.to_str()?.to_ascii_lowercase().as_str(),
            "md" | "txt"
        )
    {
        return None;
    }
    ensure_no_symlink_components(path).ok()?;
    let mut file = fs::open_regular_reader(path).ok()?;
    let (volume, index) = file_key(&file)?;
    let identity = format!(
        "{:x}",
        Sha256::new()
            .chain_update(volume.to_le_bytes())
            .chain_update(index.to_le_bytes())
            .chain_update(path.to_str()?.as_bytes())
            .finalize()
    );
    if previous.is_some_and(|expected| expected != identity) {
        return None;
    }
    let meta = file.metadata().ok()?;
    if meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.by_ref().take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    ensure_no_symlink_components(path).ok()?;
    let check = fs::open_regular_reader(path).ok()?;
    if bytes.len() as u64 != meta.len()
        || file_key(&check)? != (volume, index)
        || check.metadata().ok()?.modified().ok()? != meta.modified().ok()?
    {
        return None;
    }
    Some(FileEvidence {
        text: crate::uploads::preview_text(leaf, &bytes).ok()?,
        identity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_single_regular_text_file_can_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("Field");
        std::fs::create_dir(&home).unwrap();
        let named = NamedFile {
            folder: "Field".into(),
            name: "plan.md".into(),
            desktop: false,
        };
        let path = home.join(&named.name);
        let wrong = home.join("second.md");
        std::fs::write(&path, "private datum").unwrap();
        std::fs::write(&wrong, "other datum").unwrap();
        let first = approved(&path, &named, None).unwrap();
        assert_eq!(first.text, "private datum");
        assert!(!first.identity.contains("Field"));
        assert!(!first.identity.contains("private"));
        assert!(approved(&wrong, &named, None).is_none());
        let disguised = home.join("plan.md.txt");
        std::fs::write(&disguised, "wrong file").unwrap();
        assert!(
            approved(&disguised, &named, None).is_none(),
            "accepted a second suffix"
        );
        let moved = dir.path().join("Other");
        std::fs::create_dir(&moved).unwrap();
        let same = moved.join(&named.name);
        std::fs::write(&same, "different").unwrap();
        assert!(approved(&same, &named, None).is_none());
        std::fs::hard_link(&path, home.join("linked.md")).unwrap();
        assert!(approved(&path, &named, None).is_none());
        let alt = NamedFile {
            folder: "Field".into(),
            name: "second.md".into(),
            desktop: false,
        };
        for content in [vec![255], vec![0], vec![b'a'; 65537]] {
            std::fs::write(&wrong, content).unwrap();
            assert!(approved(&wrong, &alt, None).is_none());
        }
        std::fs::write(&wrong, vec![b'a'; 65536]).unwrap();
        assert_eq!(approved(&wrong, &alt, None).unwrap().text.len(), 65536);
    }
}
