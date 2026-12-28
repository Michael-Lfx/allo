//! Build an opus folder from a library document.
//!
//! The artifact payload is only read. The deliverable stays in the library,
//! and the new folder is not attached to the conversation that produced it.

use std::path::Path;
use std::sync::atomic::Ordering;

use flowy_agent_core::SessionRecord;
use flowy_creation_tools::{IndexFault, index_imported_novel};

use super::{AgentHandle, AgentRuntime};
use crate::artifact_store::ArtifactRecord;
use crate::office_read::MAX_OFFICE_READ_BYTES;

impl AgentHandle {
    /// A surviving Studio editor must have a real creation catalog binding.
    pub fn is_opus_session(&self, id: &str) -> bool {
        self.session_opus(id).is_some()
    }

    pub fn session_opus(&self, id: &str) -> Option<String> {
        flowy_creation_tools::session_opus(&self.creation_catalog_path(), id)
            .ok()
            .flatten()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn bind_opus_for_test(&self, id: &str) -> Result<(), String> {
        self.set_creation_enabled(true);
        let catalog = self.creation_catalog_path();
        let parent = self.inner.state.root.join("opuses");
        flowy_core::fs::create_dir_all(&parent)
            .map_err(|e| format!("{e:?}"))?;
        let opus =
            index_imported_novel(&catalog, &parent, "雨夜", "第一章\n正文")
                .map_err(|e| format!("{e:?}"))?;
        flowy_creation_tools::bind_session(&catalog, &opus.opus_id, id)
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }

    /// Copy a document artifact into `data_root/opuses` and index it.
    ///
    /// `.docx` is read as Markdown. `.md` and `.txt` are read as text.
    /// A manuscript with no chapter headings becomes one chapter.
    pub fn adopt_artifact_as_opus(
        &self,
        artifact_id: &str,
    ) -> Result<(), &'static str> {
        if !self.creation_enabled() {
            return Err("library.opus.adopt_failed");
        }
        let store = self
            .artifact_store()
            .map_err(|_| "notice.session_storage_failed")?;
        let record = store
            .get(artifact_id)
            .map_err(|_| "library.opus.adopt_unreadable")?
            .ok_or("library.error.missing")?;
        if !record.available || record.corrupt {
            return Err("library.opus.adopt_unreadable");
        }
        let kind =
            manuscript_kind(&record).ok_or("library.opus.adopt_unsupported")?;
        if record.manifest.receipt.size_bytes > MAX_OFFICE_READ_BYTES {
            return Err("library.opus.adopt_unreadable");
        }
        let bytes = store
            .read_payload(artifact_id)
            .map_err(|_| "library.opus.adopt_unreadable")?;
        let text = manuscript_from_bytes(kind, &bytes)?;
        let parent = self.inner.state.root.join("opuses");
        flowy_core::fs::create_dir_all(&parent)
            .map_err(|_| "library.opus.adopt_failed")?;
        let catalog = self.creation_catalog_path();
        index_imported_novel(
            &catalog,
            &parent,
            &artifact_title(&record),
            &text,
        )
        .map_err(notice_for)?;
        Ok(())
    }
}

impl AgentRuntime {
    /// True when the active request or session belongs to a Creation Desk opus
    /// workflow: either targeting an explicit `goal_capability` tool, or running
    /// under a root session bound to an opus while Creation Desk is enabled.
    ///
    /// Keeping general-Agent sessions (even when `creation_enabled` defaults to
    /// `true`) outside this gate preserves pre-existing deliverable contract and
    /// router-promise invariants without weakening `#744`'s opus pipeline.
    fn has_bound_opus(&self, root: &str) -> bool {
        let catalog = flowy_creation_tools::catalog_path(&self.state.root);
        flowy_creation_tools::session_opus(&catalog, root)
            .ok()
            .flatten()
            .is_some()
    }

    // During boot the Engine is not yet published and preferences may still
    // be loading. Only repair durable bindings; execution is checked later.
    pub(super) fn owns_correction(&self, rec: &SessionRecord) -> bool {
        !self.studio_host
            || rec.worker_provenance
                == flowy_agent_core::WorkerProvenance::Automation
            || self.has_bound_opus(rec.effective_root_session_id())
    }

    pub(super) fn can_execute_router(&self, root: &str) -> bool {
        !self.studio_host
            || (self.creation_enabled.load(Ordering::Acquire)
                && self.has_bound_opus(root))
    }

    pub(super) fn can_execute_target(&self, target: Option<&str>) -> bool {
        use flowy_agent_core::{SessionRole, WorkerProvenance};
        if !self.studio_host {
            return true;
        }
        let Some(id) = target else {
            return false;
        };
        let engine = super::lock(&self.engine).clone();
        let Some((role, scheduled, root)) = engine.and_then(|e| {
            e.with_session(id, |r| {
                (
                    r.role,
                    r.worker_provenance == WorkerProvenance::Automation,
                    r.effective_root_session_id().to_owned(),
                )
            })
        }) else {
            return false;
        };
        (role == SessionRole::Worker && scheduled)
            || (role != SessionRole::Standard && self.can_execute_router(&root))
    }

    pub(in crate::handle) fn is_creation_desk_context(
        &self,
        session: &SessionRecord,
        requested_goal_capability: Option<&str>,
    ) -> bool {
        let has_goal = requested_goal_capability
            .or_else(|| {
                session
                    .work_contract
                    .as_ref()
                    .and_then(|contract| contract.goal_capability.as_deref())
            })
            .is_some_and(|name| !name.trim().is_empty());
        if has_goal {
            return true;
        }
        if !self.creation_enabled.load(Ordering::Acquire) {
            return false;
        }
        let catalog = flowy_creation_tools::catalog_path(&self.state.root);
        flowy_creation_tools::session_opus(
            &catalog,
            session.effective_root_session_id(),
        )
        .ok()
        .flatten()
        .is_some()
    }
}

const fn notice_for(fault: IndexFault) -> &'static str {
    match fault {
        IndexFault::Import(flowy_creation_tools::ImportFault::Empty) => {
            "library.opus.adopt_empty"
        }
        IndexFault::Import(_) | IndexFault::Catalog => {
            "library.opus.adopt_failed"
        }
    }
}

fn manuscript_kind(record: &ArtifactRecord) -> Option<&'static str> {
    for name in [
        record.manifest.receipt.display_name.as_str(),
        record.manifest.original_basename.as_str(),
    ] {
        if let Some(kind) = kind_from_name(name) {
            return Some(kind);
        }
    }
    match record.manifest.receipt.media_type.as_deref() {
        Some(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ) => Some("docx"),
        Some("text/markdown") => Some("md"),
        Some("text/plain") => Some("txt"),
        _ => None,
    }
}

fn kind_from_name(name: &str) -> Option<&'static str> {
    let ext = Path::new(name.trim())
        .extension()
        .and_then(|ext| ext.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "docx" => Some("docx"),
        "md" => Some("md"),
        "markdown" => Some("markdown"),
        "txt" => Some("txt"),
        _ => None,
    }
}

fn artifact_title(record: &ArtifactRecord) -> String {
    for name in [
        record.manifest.receipt.display_name.as_str(),
        record.manifest.original_basename.as_str(),
    ] {
        let stem = Path::new(name.trim())
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("")
            .trim();
        if !stem.is_empty() && stem != "." {
            return stem.to_owned();
        }
    }
    String::from("未命名作品")
}

fn manuscript_from_bytes(
    kind: &str,
    bytes: &[u8],
) -> Result<String, &'static str> {
    if bytes.len() as u64 > MAX_OFFICE_READ_BYTES {
        return Err("library.opus.adopt_unreadable");
    }
    match kind {
        "docx" => {
            crate::verify::preflight_ooxml_archive(bytes)
                .map_err(|_| "library.opus.adopt_unreadable")?;
            crate::office_read::markdown_from_ooxml(bytes)
                .map_err(|_| "library.opus.adopt_unreadable")
        }
        "md" | "markdown" | "txt" => Ok(decode_plain(bytes)),
        _ => Err("library.opus.adopt_unsupported"),
    }
}

fn decode_plain(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return decode_utf8_or_gbk(rest);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    decode_utf8_or_gbk(bytes)
}

fn decode_utf8_or_gbk(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => encoding_rs::GBK.decode(bytes).0.into_owned(),
    }
}

fn utf16(bytes: &[u8], order: fn([u8; 2]) -> u16) -> String {
    let (chunks, _) = bytes.as_chunks::<2>();
    let units = chunks.iter().copied().map(order).collect::<Vec<_>>();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::{decode_plain, manuscript_from_bytes};

    #[test]
    fn adopt_plain_text_keeps_utf8_and_gbk() {
        assert_eq!(decode_plain("第一章\n正文".as_bytes()), "第一章\n正文");
        let encoded = encoding_rs::GBK.encode("第一章").0;
        assert_eq!(decode_plain(&encoded), "第一章");
        let bom = b"\xEF\xBB\xBF\xe6\xad\xa3\xe6\x96\x87";
        assert_eq!(decode_plain(bom), "正文");
    }

    #[test]
    fn adopt_only_manuscript_bytes_become_text() {
        assert_eq!(
            manuscript_from_bytes("txt", "正文".as_bytes()),
            Ok("正文".to_owned())
        );
        assert_eq!(
            manuscript_from_bytes("png", b"nope"),
            Err("library.opus.adopt_unsupported")
        );
        assert_eq!(
            manuscript_from_bytes("docx", b"not-a-package"),
            Err("library.opus.adopt_unreadable")
        );
    }

    #[test]
    fn creation_desk_context_scopes_to_goal_capability_or_bound_opus_session() {
        use flowy_agent_core::{SessionRecord, WorkContract};

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let root = std::env::temp_dir()
            .join(format!("flowy-creation-ctx-test-{stamp}"));
        let opuses_dir = root.join("opuses");
        std::fs::create_dir_all(&opuses_dir).unwrap();
        let catalog = flowy_creation_tools::catalog_path(&root);
        let indexed = flowy_creation_tools::index_imported_novel(
            &catalog,
            &opuses_dir,
            "雨夜",
            "第一章\n正文",
        )
        .unwrap();
        flowy_creation_tools::bind_session(
            &catalog,
            &indexed.opus_id,
            "s-bound",
        )
        .unwrap();

        let handle = super::AgentHandle::new(root.clone());
        let unbound = SessionRecord {
            id: "s-plain".to_owned(),
            ..SessionRecord::default()
        };
        let bound_root = SessionRecord {
            id: "s-bound".to_owned(),
            ..SessionRecord::default()
        };
        let bound_worker = SessionRecord {
            id: "w-bound-1".to_owned(),
            root_session_id: Some("s-bound".to_owned()),
            ..SessionRecord::default()
        };
        let goal_worker = SessionRecord {
            id: "w-goal-1".to_owned(),
            work_contract: Some(WorkContract {
                goal_capability: Some("opus_create".to_owned()),
                ..WorkContract::default()
            }),
            ..SessionRecord::default()
        };

        // Disabled flag: only explicit goal_capability opts in.
        assert!(!handle.inner.is_creation_desk_context(&unbound, None));
        assert!(!handle.inner.is_creation_desk_context(&bound_root, None));
        assert!(
            handle
                .inner
                .is_creation_desk_context(&unbound, Some("plan_open"))
        );
        assert!(handle.inner.is_creation_desk_context(&goal_worker, None));

        // Enabled flag (FlowyApp default): unbound sessions still stay general.
        handle.set_creation_enabled(true);
        assert!(!handle.inner.is_creation_desk_context(&unbound, None));
        assert!(!handle.inner.is_creation_desk_context(&unbound, Some("   ")));
        assert!(handle.inner.is_creation_desk_context(&bound_root, None));
        assert!(handle.inner.is_creation_desk_context(&bound_worker, None));

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }
}
