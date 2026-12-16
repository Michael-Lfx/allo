//! Index a manuscript that the host already read out of an artifact.
//!
//! The folder is not bound to a session. The original deliverable stays where
//! the host left it.

use std::path::{Path, PathBuf};

use flowy_creation::{
    AdoptResult, CatalogGuard, ImportFault, OpusKind, WrittenNovel,
    write_imported_novel,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedNovel {
    pub opus_id: String,
    pub folder: PathBuf,
    pub title: String,
    pub chapter_count: usize,
    pub kind: OpusKind,
}

#[derive(Debug, PartialEq, Eq)]
pub enum IndexFault {
    Import(ImportFault),
    Catalog,
}

impl From<ImportFault> for IndexFault {
    fn from(fault: ImportFault) -> Self {
        Self::Import(fault)
    }
}

impl std::fmt::Display for IndexFault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Import(fault) => write!(formatter, "{fault}"),
            Self::Catalog => write!(formatter, "the opus was not indexed"),
        }
    }
}

impl std::error::Error for IndexFault {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Import(fault) => Some(fault),
            Self::Catalog => None,
        }
    }
}

pub fn index_imported_novel(
    catalog_path: &Path,
    parent: &Path,
    title: &str,
    text: &str,
) -> Result<IndexedNovel, IndexFault> {
    let written = write_imported_novel(parent, title, text)?;
    let Ok(mut guard) = CatalogGuard::open(catalog_path) else {
        let _ = flowy_core::fs::remove_dir_all(&written.folder);
        return Err(IndexFault::Catalog);
    };
    let adopted = matches!(
        guard.catalog_mut().adopt_folder(&written.folder),
        Ok(AdoptResult::Upserted)
    );
    let indexed = if adopted {
        snapshot(&guard, &written)
    } else {
        None
    };
    let Some(indexed) = indexed else {
        return Err(discard(guard, &written.folder));
    };
    if indexed.opus_id.is_empty() || guard.commit().is_err() {
        return Err(discard(guard, &indexed.folder));
    }
    Ok(indexed)
}

fn snapshot(
    guard: &CatalogGuard,
    written: &WrittenNovel,
) -> Option<IndexedNovel> {
    let folder_text = written.folder.to_str()?;
    let work = guard
        .catalog()
        .works()
        .iter()
        .find(|work| work.folder() == folder_text)?;
    Some(IndexedNovel {
        opus_id: work.opus_id().to_owned(),
        folder: written.folder.clone(),
        title: written.title.clone(),
        chapter_count: written.chapter_count,
        kind: work.kind(),
    })
}

fn discard(guard: CatalogGuard, folder: &Path) -> IndexFault {
    drop(guard);
    let _ = flowy_core::fs::remove_dir_all(folder);
    IndexFault::Catalog
}
