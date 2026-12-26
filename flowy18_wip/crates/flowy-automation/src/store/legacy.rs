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

/// Validate the required tables and columns without opening a writable service.
pub fn validate_automation_database(db: &Connection) -> Result<(), StoreError> {
    let version = super::user_version(db)?;
    let tables:i64=db.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('automations','runs')",[],|r|r.get(0))?;
    if tables != 2 || !(2..=super::SCHEMA_VERSION).contains(&version) {
        return Err(invalid().into());
    }
    db.prepare("SELECT id,automation_id,conversation_id,title,action,trigger,access,enabled,next_run_at_ms,created_at_ms,updated_at_ms FROM automations")?;
    db.prepare("SELECT id,run_id,automation_id,status,work_id,created_at_ms,started_at_ms,finished_at_ms,error FROM runs")?;
    // Check conflict targets used by both upserts without executing a write.
    db.prepare("EXPLAIN INSERT INTO automations(automation_id) VALUES (NULL) ON CONFLICT(automation_id) DO NOTHING")?;
    db.prepare("EXPLAIN INSERT INTO runs(run_id) VALUES (NULL) ON CONFLICT(run_id) DO NOTHING")?;
    if version >= 3 {
        db.prepare("SELECT paused_reason,grant_json FROM automations")?;
        db.prepare("SELECT output,delivered_at_ms FROM runs")?;
    }
    if version >= 4 {
        db.prepare("SELECT context_scope_json FROM automations")?;
    }
    Ok(())
}

fn archives(root: &Path) -> Result<Vec<std::path::PathBuf>, StoreError> {
    let mut paths = Vec::new();
    if present(root, true)? {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if (name == "unassigned"
                || name.strip_prefix("unassigned-").is_some_and(|suffix| {
                    uuid::Uuid::parse_str(suffix).is_ok()
                }))
                && present(&entry.path(), true)?
                && database_present(&entry.path())?
            {
                paths.push(entry.path().join(DATABASE));
            }
        }
    }
    paths.sort_by_key(|p| p.parent().map(Path::to_path_buf));
    Ok(paths)
}

// Compare logical rows, including WAL updates, with bounded memory. File mtimes
// and row counts alone can miss in-place edits to a downgraded installation.
fn identical(a: &Connection, b: &Connection) -> Result<bool, StoreError> {
    if super::user_version(a)? != super::user_version(b)? {
        return Ok(false);
    }
    for sql in [
        "SELECT * FROM automations ORDER BY id",
        "SELECT * FROM runs ORDER BY id",
    ] {
        let mut left = a.prepare(sql)?;
        let mut right = b.prepare(sql)?;
        let count = left.column_count();
        if left.column_names() != right.column_names() {
            return Ok(false);
        }
        let mut left_rows = left.query([])?;
        let mut right_rows = right.query([])?;
        loop {
            match (left_rows.next()?, right_rows.next()?) {
                (None, None) => break,
                (Some(original), Some(copy)) => {
                    for i in 0..count {
                        if original.get_ref(i)? != copy.get_ref(i)? {
                            return Ok(false);
                        }
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}

/// Preserve changed shared databases outside every account namespace.
///
/// Never open a legacy database as a service or synthesize grants.
pub fn migrate_legacy_store(automation_dir: &Path) -> Result<bool, StoreError> {
    let prior = archives(automation_dir)?;
    let mut archived = false;
    if !present(automation_dir, true)? || !database_present(automation_dir)? {
        for path in prior {
            if has_history(&read_only(&path)?)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    let source = read_only(&automation_dir.join(DATABASE))?;
    validate_automation_database(&source)?;
    let populated = has_history(&source)?;
    for path in prior.iter().rev() {
        let previous = read_only(path)?;
        archived |= has_history(&previous)?;
        if populated && identical(&source, &previous)? {
            return Ok(true);
        }
    }
    if !populated {
        return Ok(archived);
    }
    let dir = if prior.is_empty() {
        automation_dir.join("unassigned")
    } else {
        automation_dir.join(format!("unassigned-{}", uuid::Uuid::now_v7()))
    };
    let archive = dir.join(DATABASE);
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

/// List opaque IDs only. No task content is printed during inventory.
pub fn legacy_task_ids(
    dir: &Path,
) -> Result<Vec<super::AutomationId>, StoreError> {
    let mut ids = std::collections::BTreeSet::new();
    for path in archives(dir)? {
        let db = read_only(&path)?;
        validate_automation_database(&db)?;
        let mut query = db.prepare("SELECT automation_id FROM automations")?;
        for value in query.query_map([], |row| row.get::<_, String>(0))? {
            ids.insert(
                super::AutomationId::parse(&value?).map_err(|_| invalid())?,
            );
        }
    }
    Ok(ids.into_iter().collect())
}

fn selected_history(
    dir: &Path,
    task: super::AutomationId,
) -> Result<serde_json::Value, StoreError> {
    use rusqlite::OptionalExtension;
    let mut metadata = None;
    let mut runs = std::collections::BTreeMap::new();
    for path in archives(dir)? {
        let db = read_only(&path)?;
        validate_automation_database(&db)?;
        let details=db.query_row("SELECT title,created_at_ms,updated_at_ms FROM automations WHERE automation_id=?1",[task.to_string()],|row|{
            Ok(serde_json::json!({"automation_id":task,"title":row.get::<_,String>(0)?,"created_at_ms":row.get::<_,i64>(1)?,"updated_at_ms":row.get::<_,i64>(2)?}))
        }).optional()?;
        if details.is_none() {
            continue;
        }
        metadata = details;
        let output = if super::user_version(&db)? >= 3 {
            "output"
        } else {
            "NULL"
        };
        let mut query=db.prepare(&format!("SELECT run_id,status,created_at_ms,started_at_ms,finished_at_ms,error,{output} FROM runs WHERE automation_id=?1"))?;
        let mut rows = query.query([task.to_string()])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            runs.insert(
                id.clone(),
                serde_json::json!({
                    "run_id":id,"status":row.get::<_,String>(1)?,
                    "created_at_ms":row.get::<_,i64>(2)?,
                    "started_at_ms":row.get::<_,Option<i64>>(3)?,
                    "finished_at_ms":row.get::<_,Option<i64>>(4)?,
                    "error":row.get::<_,Option<String>>(5)?,
                    "output":row.get::<_,Option<String>>(6)?
                }),
            );
        }
    }
    let task = metadata.ok_or_else(invalid)?;
    let history = runs.into_values().collect::<Vec<_>>();
    Ok(serde_json::json!({"task":task,"runs":history}))
}

/// Write one non-executable history report without replacing any existing file.
pub fn export_legacy_history(
    dir: &Path,
    task: super::AutomationId,
    output: &Path,
) -> Result<(), StoreError> {
    use std::io::Write;
    if output.extension().is_none_or(|ext| ext != "json") {
        return Err(invalid().into());
    }
    let history = selected_history(dir, task)?;
    let temp = output.with_file_name(format!("{}.tmp", uuid::Uuid::now_v7()));
    let mut file = fs::create_private_tmp_file(&temp)?;
    let destination = &temp;
    let result = (move || -> Result<(), StoreError> {
        serde_json::to_writer_pretty(&mut file, &history)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(destination, output)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temp);
    result
}
