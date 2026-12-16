//! Durable removal of an opus index row, optionally via the system recycle bin.
//!
//! A journal sits beside the catalog. Opening the catalog finishes a journal
//! that a crash left behind. Removing the index never deletes the folder.
//! Recycling moves that folder to the system recycle bin and then drops the row.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::catalog::{CatalogFault, CatalogGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalMode {
    IndexOnly,
    RecycleFolder,
}

#[derive(Debug, Serialize, Deserialize)]
struct RemovalJournal {
    schema_version: u32,
    opus_id: String,
    mode: RemovalMode,
    folder: String,
}

pub fn resume(guard: &mut CatalogGuard) -> Result<(), CatalogFault> {
    let path = journal_path(guard.catalog_path())?;
    let bytes = match flowy_core::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(());
        }
        Err(error) => return Err(CatalogFault::Io(error)),
    };
    let journal: RemovalJournal =
        serde_json::from_slice(&bytes).map_err(|error| {
            CatalogFault::io(
                std::io::ErrorKind::InvalidData,
                &error.to_string(),
            )
        })?;
    if journal.schema_version != 1 {
        return Err(CatalogFault::io(
            std::io::ErrorKind::InvalidData,
            "creation delete journal schema is not supported",
        ));
    }
    finish(guard, &journal)
}

pub fn remove_opus(
    catalog_path: &Path,
    opus_id: &str,
    mode: RemovalMode,
) -> Result<(), CatalogFault> {
    let mut guard = CatalogGuard::open(catalog_path)?;
    let Some(folder) = guard
        .catalog()
        .works()
        .iter()
        .find(|work| work.opus_id() == opus_id)
        .map(|work| work.folder().to_string())
    else {
        return Err(CatalogFault::io(
            std::io::ErrorKind::NotFound,
            "opus is not in the catalog",
        ));
    };
    let journal = RemovalJournal {
        schema_version: 1,
        opus_id: opus_id.to_string(),
        mode,
        folder,
    };
    write_journal(guard.catalog_path(), &journal)?;
    finish(&mut guard, &journal)
}

fn finish(
    guard: &mut CatalogGuard,
    journal: &RemovalJournal,
) -> Result<(), CatalogFault> {
    if journal.mode == RemovalMode::RecycleFolder {
        recycle_folder(Path::new(&journal.folder))?;
    }
    guard.catalog_mut().remove_index(&journal.opus_id);
    guard.commit()?;
    let path = journal_path(guard.catalog_path())?;
    match flowy_core::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CatalogFault::Io(error)),
    }
}

fn recycle_folder(folder: &Path) -> Result<(), CatalogFault> {
    match flowy_core::fs::metadata(folder) {
        Ok(_) => trash::delete(folder).map_err(|error| {
            CatalogFault::io(std::io::ErrorKind::Other, &error.to_string())
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CatalogFault::Io(error)),
    }
}

fn write_journal(
    catalog_path: &Path,
    journal: &RemovalJournal,
) -> Result<(), CatalogFault> {
    let mut bytes = serde_json::to_vec_pretty(journal).map_err(|error| {
        CatalogFault::io(std::io::ErrorKind::InvalidData, &error.to_string())
    })?;
    bytes.push(b'\n');
    flowy_core::persistence::atomic_write_durable(
        &journal_path(catalog_path)?,
        &bytes,
    )?;
    Ok(())
}

fn journal_path(catalog_path: &Path) -> Result<PathBuf, CatalogFault> {
    let Some(parent) = catalog_path.parent() else {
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
    Ok(parent.join("creation-delete.json"))
}
