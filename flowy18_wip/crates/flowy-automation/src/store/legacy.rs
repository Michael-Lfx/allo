use super::{Connection, Path, StoreError, fs};
use flowy_core::persistence::windows_extended_path;
use std::io;

const DATABASE: &str = "automations.sqlite3";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid legacy automation archive",
    )
}

fn present(path: &Path, directory: bool) -> io::Result<bool> {
    let Some(meta) = fs::probe_symlink_metadata(path)? else {
        return Ok(false);
    };
    if meta.is_symlink()
        || fs::is_windows_reparse_point(&meta)
        || (directory && !meta.is_dir())
        || (!directory && !meta.is_file())
    {
        return Err(invalid());
    }
    Ok(true)
}

fn database_present(dir: &Path) -> io::Result<bool> {
    let found = present(&dir.join(DATABASE), false)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        if present(&dir.join(format!("{DATABASE}{suffix}")), false)? && !found {
            return Err(invalid());
        }
    }
    Ok(found)
}

fn read_only(path: &Path) -> Result<Connection, StoreError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the archive gateway normalizes SQLite paths with windows_extended_path"
    )]
    let db = Connection::open_with_flags(
        windows_extended_path(path),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")?;
    Ok(db)
}

fn has_history(db: &Connection) -> Result<bool, StoreError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM automations) OR EXISTS(SELECT 1 FROM runs)",
        [], |row| row.get(0),
    )?)
}

/// Preserve the shared database exactly once outside all account namespaces.
///
/// No ownership evidence exists in this schema. Never open it as a service
/// or apply the historical migration that synthesizes execution grants.
pub fn migrate_legacy_store(automation_dir: &Path) -> Result<bool, StoreError> {
    if !present(automation_dir, true)? {
        return Ok(false);
    }
    let dir = automation_dir.join("unassigned");
    let archive = dir.join(DATABASE);
    if present(&dir, true)? && database_present(&dir)? {
        return has_history(&read_only(&archive)?);
    }
    if !database_present(automation_dir)? {
        return Ok(false);
    }
    let source = read_only(&automation_dir.join(DATABASE))?;
    if !has_history(&source)? {
        return Ok(false);
    }
    fs::create_dir_all_private(&dir)?;
    let temp = dir.join(format!("{}.tmp", uuid::Uuid::now_v7()));
    drop(fs::create_private_tmp_file(&temp)?);
    let result = snapshot(&source, &temp, &archive);
    let _ = fs::remove_file(&temp);
    result
}

fn snapshot(
    source: &Connection,
    temp: &Path,
    archive: &Path,
) -> Result<bool, StoreError> {
    // A file copy would discard committed frames still in the WAL.
    let output = windows_extended_path(temp);
    source.execute("VACUUM INTO ?1", [output.to_str().ok_or_else(invalid)?])?;
    {
        let copy = read_only(temp)?;
        let check: String =
            copy.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if check != "ok" || !has_history(&copy)? {
            return Err(invalid().into());
        }
    }
    // Atomically publish only a complete snapshot, never replace an earlier one.
    fs::hard_link(temp, archive)?;
    Ok(true)
}

pub fn export_legacy_history(_dir: &Path, _task: super::AutomationId, _output: &Path) -> Result<(), StoreError> {
    Err(invalid().into())
}
