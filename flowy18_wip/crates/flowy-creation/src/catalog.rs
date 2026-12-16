//! App-data catalog of opus folders and the session that may write each one.
//!
//! Deleting a conversation calls [`OpusCatalog::unbind_session`] and leaves the
//! folder alone. A missing folder is reported; it is never replaced with a new
//! opus. The catalog file itself must not live under a `.flowy` directory.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::id::is_stable_id;
use crate::novel::parse_opus;
use crate::opus_path::is_forbidden_opus_sidecar;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpusKind {
    Unspecified,
    Novel,
    Screenplay,
    Mixed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpusWork {
    opus_id: String,
    folder: String,
    title: String,
    kind: OpusKind,
    updated_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
}

impl OpusWork {
    #[must_use]
    pub fn opus_id(&self) -> &str {
        &self.opus_id
    }

    #[must_use]
    pub fn folder(&self) -> &str {
        &self.folder
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    #[must_use]
    pub const fn kind(&self) -> OpusKind {
        self.kind
    }

    #[must_use]
    pub const fn updated_unix_ms(&self) -> u64 {
        self.updated_unix_ms
    }

    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpusCatalog {
    schema_version: u32,
    works: Vec<OpusWork>,
}

impl OpusCatalog {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            schema_version: 1,
            works: Vec::new(),
        }
    }

    #[must_use]
    pub fn works(&self) -> &[OpusWork] {
        &self.works
    }

    #[must_use]
    pub fn bound_to(&self, session_id: &str) -> Option<&OpusWork> {
        self.works
            .iter()
            .find(|work| work.session_id.as_deref() == Some(session_id))
    }

    pub fn adopt_folder(
        &mut self,
        folder: &Path,
    ) -> Result<AdoptResult, CatalogFault> {
        if is_forbidden_opus_sidecar(folder) {
            return Err(CatalogFault::ForbiddenSidecar);
        }
        if flowy_core::fs::metadata(folder).is_err() {
            return Err(CatalogFault::io(
                std::io::ErrorKind::NotFound,
                "opus folder is missing",
            ));
        }
        let opus_path = folder.join("opus.md");
        let text = match flowy_core::fs::read_to_string(&opus_path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AdoptResult::MissingOpusFile);
            }
            Err(error) => return Err(CatalogFault::Io(error)),
        };
        let card = parse_opus(&text);
        if card.front_error.is_some() {
            return Ok(AdoptResult::Unreadable);
        }
        let Some(opus_id) = card.id.as_deref().filter(|id| is_stable_id(id))
        else {
            return Ok(AdoptResult::MissingId);
        };
        let folder_text = utf8_path(folder)?;
        let title = if card.title.is_empty() {
            folder.file_name().map_or_else(
                || opus_id.to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        } else {
            card.title
        };
        let kind = detect_kind(folder);
        let updated_unix_ms = modified_ms(&opus_path);
        self.works.retain(|work| {
            work.opus_id == opus_id || work.folder != folder_text
        });
        if let Some(existing) =
            self.works.iter_mut().find(|work| work.opus_id == opus_id)
        {
            existing.folder = folder_text;
            existing.title = title;
            existing.kind = kind;
            existing.updated_unix_ms = updated_unix_ms;
            return Ok(AdoptResult::Upserted);
        }
        self.works.push(OpusWork {
            opus_id: opus_id.to_string(),
            folder: folder_text,
            title,
            kind,
            updated_unix_ms,
            session_id: None,
        });
        Ok(AdoptResult::Upserted)
    }

    pub fn bind_session(
        &mut self,
        opus_id: &str,
        session_id: &str,
    ) -> Result<(), BindFault> {
        if opus_id.is_empty() || session_id.is_empty() {
            return Err(BindFault::Empty);
        }
        if self.works.iter().any(|work| {
            work.session_id.as_deref() == Some(session_id)
                && work.opus_id != opus_id
        }) {
            return Err(BindFault::SessionOccupied);
        }
        let Some(work) =
            self.works.iter_mut().find(|work| work.opus_id == opus_id)
        else {
            return Err(BindFault::UnknownOpus);
        };
        if work
            .session_id
            .as_deref()
            .is_some_and(|bound| bound != session_id)
        {
            return Err(BindFault::OpusOccupied);
        }
        work.session_id = Some(session_id.to_string());
        Ok(())
    }

    pub fn unbind_session(&mut self, session_id: &str) -> bool {
        let mut cleared = false;
        for work in &mut self.works {
            if work.session_id.as_deref() == Some(session_id) {
                work.session_id = None;
                cleared = true;
            }
        }
        cleared
    }

    pub fn remove_index(&mut self, opus_id: &str) -> bool {
        let before = self.works.len();
        self.works.retain(|work| work.opus_id != opus_id);
        self.works.len() != before
    }

    #[must_use]
    pub fn folder_state(&self, opus_id: &str) -> Option<FolderState> {
        let work = self.works.iter().find(|work| work.opus_id == opus_id)?;
        if flowy_core::fs::metadata(&work.folder).is_ok() {
            Some(FolderState::Present)
        } else {
            Some(FolderState::Missing)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdoptResult {
    Upserted,
    MissingOpusFile,
    MissingId,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    Present,
    Missing,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum BindFault {
    #[error("opus id and session id must both be set")]
    Empty,
    #[error("session is already bound to another opus")]
    SessionOccupied,
    #[error("opus is already bound to another session")]
    OpusOccupied,
    #[error("opus is not in the catalog")]
    UnknownOpus,
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogFault {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("creation catalog must not live under .flowy")]
    ForbiddenSidecar,
    #[error("creation catalog is already open for writing")]
    Busy,
}

impl CatalogFault {
    pub(crate) fn io(kind: std::io::ErrorKind, message: &str) -> Self {
        Self::Io(std::io::Error::new(kind, message))
    }
}

#[derive(Debug)]
pub struct CatalogGuard {
    lock_path: PathBuf,
    catalog_path: PathBuf,
    catalog: OpusCatalog,
}

impl CatalogGuard {
    pub fn open(path: &Path) -> Result<Self, CatalogFault> {
        if is_forbidden_opus_sidecar(path) {
            return Err(CatalogFault::ForbiddenSidecar);
        }
        let Some(parent) = path.parent() else {
            return Err(CatalogFault::io(
                std::io::ErrorKind::InvalidInput,
                "catalog path has no directory",
            ));
        };
        if parent.as_os_str().is_empty() {
            return Err(CatalogFault::io(
                std::io::ErrorKind::InvalidInput,
                "catalog path has no directory",
            ));
        }
        flowy_core::fs::create_dir_all(parent)?;
        let lock_path = parent.join("creation-catalog.lock");
        match flowy_core::fs::create_new(&lock_path) {
            Ok(file) => drop(file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(CatalogFault::Busy);
            }
            Err(error) => return Err(CatalogFault::Io(error)),
        }
        let mut guard = match load_catalog(path) {
            Ok(catalog) => Self {
                lock_path,
                catalog_path: path.to_path_buf(),
                catalog,
            },
            Err(error) => {
                let _ = flowy_core::fs::remove_file(&lock_path);
                return Err(error);
            }
        };
        crate::opus_delete::resume(&mut guard)?;
        Ok(guard)
    }

    #[must_use]
    pub fn catalog_path(&self) -> &Path {
        &self.catalog_path
    }

    #[must_use]
    pub const fn catalog(&self) -> &OpusCatalog {
        &self.catalog
    }

    pub const fn catalog_mut(&mut self) -> &mut OpusCatalog {
        &mut self.catalog
    }

    pub fn commit(&self) -> Result<(), CatalogFault> {
        let mut bytes =
            serde_json::to_vec_pretty(&self.catalog).map_err(|error| {
                CatalogFault::io(
                    std::io::ErrorKind::InvalidData,
                    &error.to_string(),
                )
            })?;
        bytes.push(b'\n');
        flowy_core::persistence::atomic_write_durable(
            &self.catalog_path,
            &bytes,
        )?;
        Ok(())
    }
}

impl Drop for CatalogGuard {
    fn drop(&mut self) {
        let _ = flowy_core::fs::remove_file(&self.lock_path);
    }
}

pub fn load_catalog(path: &Path) -> Result<OpusCatalog, CatalogFault> {
    if is_forbidden_opus_sidecar(path) {
        return Err(CatalogFault::ForbiddenSidecar);
    }
    let bytes = match flowy_core::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(OpusCatalog::empty());
        }
        Err(error) => return Err(CatalogFault::Io(error)),
    };
    let catalog: OpusCatalog =
        serde_json::from_slice(&bytes).map_err(|error| {
            CatalogFault::io(
                std::io::ErrorKind::InvalidData,
                &error.to_string(),
            )
        })?;
    if catalog.schema_version != 1 {
        return Err(CatalogFault::io(
            std::io::ErrorKind::InvalidData,
            "unsupported creation catalog schema",
        ));
    }
    Ok(catalog)
}

fn utf8_path(path: &Path) -> Result<String, CatalogFault> {
    path.to_str().map(str::to_string).ok_or_else(|| {
        CatalogFault::io(std::io::ErrorKind::InvalidInput, "path is not utf-8")
    })
}

fn detect_kind(folder: &Path) -> OpusKind {
    let novel = flowy_core::fs::metadata(folder.join("小说")).is_ok();
    let screenplay = flowy_core::fs::metadata(folder.join("剧本")).is_ok();
    match (novel, screenplay) {
        (true, true) => OpusKind::Mixed,
        (true, false) => OpusKind::Novel,
        (false, true) => OpusKind::Screenplay,
        (false, false) => OpusKind::Unspecified,
    }
}

fn modified_ms(path: &Path) -> u64 {
    let Ok(meta) = flowy_core::fs::metadata(path) else {
        return 0;
    };
    let Ok(modified) = meta.modified() else {
        return 0;
    };
    let Ok(since) = modified.duration_since(UNIX_EPOCH) else {
        return 0;
    };
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}
