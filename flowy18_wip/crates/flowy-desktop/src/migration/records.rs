use flowy_core::fs;
use std::borrow::Cow;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Component, Path};

use flowy_agent::delivery::{DeliveryStore, Report};
use flowy_agent_core::session::SessionLogEntry;
use flowy_agent_core::{AcceptanceQueue, SessionIndex};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::invalid;

pub(super) fn relocate_and_validate(
    stage: &Path,
    old_roots: &[&Path],
    new: &Path,
) -> io::Result<()> {
    let mut sorted_roots = old_roots.to_vec();
    sorted_roots.sort_by_key(|root| {
        std::cmp::Reverse(normalized_component_count(root))
    });
    let old_roots = sorted_roots.as_slice();
    preserve_legacy_turn_traces(stage)?;
    SessionIndex::load(stage)?;
    rewrite_json(&SessionIndex::path(stage), |index| {
        paths(index, old_roots, new);
    })?;
    rewrite_session_logs_in_dir(
        &SessionIndex::sessions_dir(stage),
        old_roots,
        new,
    )?;
    rewrite_session_logs_in_dir(
        &SessionIndex::archive_dir(stage),
        old_roots,
        new,
    )?;
    match flowy_agent::validate_session_index(stage) {
        Ok(()) => rewrite_json(&stage.join("sessions/index.json"), |index| {
            paths(index, old_roots, new);
        })?,
        // Boot already quarantines this derived index and rebuilds it from
        // the structured history, which has passed its own decoder above.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
        Err(error) => return Err(error),
    }
    rewrite_journal(
        &stage.join("delivery/reports.jsonl"),
        |bytes| serde_json::from_slice::<Report>(bytes).is_ok(),
        |entry| paths(entry, old_roots, new),
    )?;
    rewrite_journal(
        &stage.join("delivery/events.jsonl"),
        DeliveryStore::is_valid_audit_event,
        |entry| paths(entry, old_roots, new),
    )?;

    for file in [
        "preferences.json",
        "profile.json",
        "auth/session.json",
        "invite.json",
    ] {
        match fs::open(stage.join(file)) {
            Ok(file) => {
                let value: Value =
                    serde_json::from_reader(BufReader::new(file))
                        .map_err(invalid)?;
                if !value.is_object() {
                    return Err(invalid("invalid local configuration record"));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }

    validate_and_relocate_runtime_sqlite(stage, old_roots, new)?;
    validate_sqlite(
        &stage.join("skills/market.sqlite3"),
        "skills/market.sqlite3",
    )?;
    let automation = stage.join("automation");
    if fs::exists(&automation)? {
        validate_automation_store(&automation)?;
        for entry in fs::read_dir(&automation)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                validate_automation_store(&entry.path())?;
            }
        }
    }

    verify_artifacts(&stage.join("artifacts"))
}

// Older builds wrote turn traces at paths now reserved for session snapshots.
// Only move a complete trace in the staging copy when history can seed its log.
fn preserve_legacy_turn_traces(stage: &Path) -> io::Result<()> {
    let history = match fs::open(SessionIndex::legacy_history_path(stage)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let index: SessionIndex =
        serde_json::from_reader(BufReader::new(history)).map_err(invalid)?;
    for session in index.sessions {
        let path = if session.archived {
            SessionIndex::archived_session_log_path(stage, &session.id)
        } else {
            SessionIndex::session_log_path(stage, &session.id)
        };
        if !fs::exists(&path)? || !is_turn_trace(&path)? {
            continue;
        }
        let backup = path.with_extension("jsonl.legacy-trace.bak");
        if fs::exists(&backup)? {
            return Err(invalid("legacy turn trace backup already exists"));
        }
        fs::rename(path, backup)?;
    }
    Ok(())
}

fn is_turn_trace(path: &Path) -> io::Result<bool> {
    let mut ended = false;
    for (seq, line) in BufReader::new(fs::open(path)?).split(b'\n').enumerate()
    {
        let Ok(event) = serde_json::from_slice::<Value>(&line?) else {
            return Ok(false);
        };
        let Some(kind) = event["type"].as_str() else {
            return Ok(false);
        };
        if event.get("op").is_some()
            || event["seq"].as_u64() != Some(seq as u64)
            || !event["time"].is_u64()
            || (seq == 0 && kind != "turn-start")
        {
            return Ok(false);
        }
        ended = kind == "turn-end";
    }
    Ok(ended)
}

fn validate_and_relocate_runtime_sqlite(
    stage: &Path,
    old_roots: &[&Path],
    new: &Path,
) -> io::Result<()> {
    let runtime_path = stage.join("runtime.sqlite");
    let should_relocate = match fs::symlink_metadata(&runtime_path) {
        Ok(meta)
            if fs::is_unsafe_link_metadata(&runtime_path, &meta)
                || !meta.is_file()
                || meta.len() == 0 =>
        {
            return Err(invalid(
                "database integrity check failed: runtime.sqlite",
            ));
        }
        Ok(_) => {
            let connection =
                open_validated_sqlite(&runtime_path, "runtime.sqlite")?;
            runtime_has_receipt_snapshots(&connection)?
        }
        // When `runtime.sqlite` is absent, still probe through
        // `AcceptanceQueue` (`OpenExistingOnly`, never creates a DB) so orphan
        // `-wal`/`-shm` sidecars fail closed instead of being ignored.
        Err(error) if error.kind() == io::ErrorKind::NotFound => true,
        Err(error) => return Err(error),
    };
    if should_relocate {
        AcceptanceQueue::new(stage).relocate_receipts(|entry| {
            for key in ["draft_target", "submission", "expected_write_paths"] {
                if let Some(value) = entry.get_mut(key) {
                    paths(value, old_roots, new);
                }
            }
        })?;
    }
    Ok(())
}

fn runtime_has_receipt_snapshots(
    connection: &rusqlite::Connection,
) -> io::Result<bool> {
    let has_table: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'receipt_snapshots')",
            [],
            |row| row.get(0),
        )
        .map_err(invalid)?;
    if !has_table {
        return Ok(false);
    }
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM receipt_snapshots)",
            [],
            |row| row.get(0),
        )
        .map_err(invalid)
}

fn validate_automation_store(dir: &Path) -> io::Result<()> {
    let path = dir.join("automations.sqlite3");
    if !fs::exists(&path)? {
        for suffix in ["-wal", "-shm", "-journal"] {
            if fs::exists(dir.join(format!("automations.sqlite3{suffix}")))? {
                return Err(invalid("orphan automation database sidecar"));
            }
        }
        return Ok(());
    }
    let db = open_validated_sqlite(&path, "automations.sqlite3")?;
    flowy_automation::store::validate_automation_database(&db).map_err(invalid)
}

fn validate_sqlite(path: &Path, label: &str) -> io::Result<()> {
    if !fs::exists(path)? {
        return Ok(());
    }
    drop(open_validated_sqlite(path, label)?);
    Ok(())
}

fn open_validated_sqlite(
    path: &Path,
    label: &str,
) -> io::Result<rusqlite::Connection> {
    // `stage` is an exclusively owned staging copy, so open read-write
    // (without CREATE) to recover uncheckpointed `-wal` sidecars cleanly.
    let open_path = flowy_core::persistence::windows_extended_path(path);
    #[expect(
        clippy::disallowed_methods,
        reason = "open_validated_sqlite normalizes path via flowy_core::persistence::windows_extended_path"
    )]
    let connection = rusqlite::Connection::open_with_flags(
        open_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .map_err(invalid)?;
    let check: String = connection
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(invalid)?;
    if check != "ok" {
        return Err(invalid(format!(
            "database integrity check failed: {label}"
        )));
    }
    // Fold any uncheckpointed WAL frames into the staged DB (no-op on non-WAL DBs).
    let _ =
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    Ok(connection)
}

fn rewrite_session_logs_in_dir(
    dir: &Path,
    old_roots: &[&Path],
    new: &Path,
) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut log_paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
            && entry.file_type().is_ok_and(|ft| ft.is_file())
        {
            log_paths.push(path);
        }
    }
    log_paths.sort();
    for path in log_paths {
        rewrite_journal(
            &path,
            |bytes| serde_json::from_slice::<SessionLogEntry>(bytes).is_ok(),
            |entry| {
                if let Some(record) = entry.get_mut("record") {
                    paths(record, old_roots, new);
                }
            },
        )?;
    }
    Ok(())
}

fn paths(value: &mut Value, old_roots: &[&Path], new: &Path) {
    match value {
        Value::Array(items) => {
            for item in items {
                paths(item, old_roots, new);
            }
        }
        Value::Object(fields) => {
            if relocate(fields.get_mut("artifact_path"), old_roots, new) {
                // The delivery store lazily derives the key from the new path.
                fields.remove("artifact_key");
            }
            relocate(fields.get_mut("workspace_root"), old_roots, new);
            if fields.get("kind").and_then(Value::as_str) == Some("file_change")
            {
                relocate(fields.get_mut("path"), old_roots, new);
            }
            if fields.get("kind").and_then(Value::as_str)
                == Some("file_changes")
                && let Some(files) =
                    fields.get_mut("files").and_then(Value::as_array_mut)
            {
                for file in files {
                    relocate(file.get_mut("path"), old_roots, new);
                }
            }
            for (name, child) in fields {
                match name.as_str() {
                    "workspace" | "session_workspace" => {
                        relocate(child.get_mut("root"), old_roots, new);
                    }
                    "last_stop_handoff" => {
                        if let Some(files) = child
                            .get_mut("modified_files")
                            .and_then(Value::as_array_mut)
                        {
                            for file in files {
                                relocate(Some(file), old_roots, new);
                            }
                        }
                    }
                    // Historical model messages may contain arbitrary tool JSON.
                    "messages" => {}
                    _ => paths(child, old_roots, new),
                }
            }
        }
        _ => {}
    }
}

fn relocate(
    value: Option<&mut Value>,
    old_roots: &[&Path],
    new: &Path,
) -> bool {
    let Some(Value::String(value)) = value else {
        return false;
    };
    let raw = normalize_windows_prefix(value);
    let path = Path::new(raw.as_ref());
    if !path.is_absolute() {
        return false;
    }
    for old in old_roots {
        if let Some(rebased) = rebase_under_root(path, old, new) {
            *value = rebased;
            return true;
        }
    }
    false
}

fn normalized_component_count(path: &Path) -> usize {
    let raw = path.to_string_lossy();
    let normalized = normalize_windows_prefix(&raw);
    Path::new(normalized.as_ref()).components().count()
}

fn rebase_under_root(path: &Path, old: &Path, new: &Path) -> Option<String> {
    let old_raw = old.to_string_lossy();
    let old_norm = normalize_windows_prefix(&old_raw);
    let old_path = Path::new(old_norm.as_ref());
    if !old_path.is_absolute() {
        return None;
    }
    let mut path_components = path.components();
    for component in old_path.components() {
        let candidate = path_components.next()?;
        if candidate.as_os_str().to_string_lossy().to_lowercase()
            != component.as_os_str().to_string_lossy().to_lowercase()
        {
            return None;
        }
    }
    if path_components
        .clone()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    Some(
        new.join(path_components.as_path())
            .to_string_lossy()
            .into_owned(),
    )
}

pub(super) fn normalize_windows_prefix(value: &str) -> Cow<'_, str> {
    if let Some(rest) = value.strip_prefix(r"\\?\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            return Cow::Borrowed(rest);
        }
        if rest
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("UNC\\"))
            && let Some(share_path) = rest.get(4..)
        {
            return Cow::Owned(format!(r"\\{share_path}"));
        }
    }
    Cow::Borrowed(value)
}

fn rewrite_json(path: &Path, apply: impl FnOnce(&mut Value)) -> io::Result<()> {
    let mut value = match fs::open(path) {
        Ok(file) => {
            serde_json::from_reader(BufReader::new(file)).map_err(invalid)?
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    apply(&mut value);
    let mut writer = BufWriter::new(fs::create(path)?);
    serde_json::to_writer(&mut writer, &value).map_err(invalid)?;
    writer.flush()?;
    writer.get_ref().sync_all()
}

fn rewrite_journal(
    path: &Path,
    is_record: impl Fn(&[u8]) -> bool,
    apply: impl Fn(&mut Value),
) -> io::Result<()> {
    let mut input = match fs::open(path) {
        Ok(file) => BufReader::new(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let temp = path.with_extension("migration");
    let mut output = BufWriter::new(fs::create_new(&temp)?);
    let mut line = Vec::new();
    while input.read_until(b'\n', &mut line)? != 0 {
        if is_record(&line)
            && let Ok(original) = serde_json::from_slice::<Value>(&line)
        {
            let mut entry = original.clone();
            apply(&mut entry);
            if entry != original {
                serde_json::to_writer(&mut output, &entry).map_err(invalid)?;
                if line.ends_with(b"\n") {
                    output.write_all(b"\n")?;
                }
                line.clear();
                continue;
            }
        }
        // Keep unrecognized records and interrupted appends byte-for-byte.
        // The existing replay code decides whether to repair or quarantine.
        output.write_all(&line)?;
        line.clear();
    }
    drop(input);
    output.flush()?;
    output.get_ref().sync_all()?;
    drop(output);
    fs::rename(temp, path)
}

fn verify_artifacts(root: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(root.join("items")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let manifest_path = entry.path().join("manifest.json");
        let reader = match fs::open(manifest_path) {
            Ok(file) => BufReader::new(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let manifest: Value =
            serde_json::from_reader(reader).map_err(invalid)?;
        if manifest["publication_state"] != "committed" {
            continue;
        }
        let payload = Path::new(
            manifest["payload_relative_path"]
                .as_str()
                .ok_or_else(|| invalid("missing artifact payload path"))?,
        );
        let expected_path =
            Path::new("items").join(entry.file_name()).join("payload");
        if payload != expected_path {
            return Err(invalid("invalid artifact payload path"));
        }
        let expected_hash = manifest["receipt"]["sha256"]
            .as_str()
            .ok_or_else(|| invalid("missing artifact payload hash"))?;
        let mut hasher = Sha256::new();
        io::copy(&mut fs::open(root.join(payload))?, &mut hasher)?;
        if format!("{:x}", hasher.finalize()) != expected_hash {
            return Err(invalid("artifact payload hash mismatch"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;

    use super::relocate;

    #[test]
    fn relocates_unc_alias_without_crossing_share_or_parent_boundaries() {
        let old = Path::new(r"\\server\profiles\Flowy\Flowy\data");
        let new = Path::new(r"\\server\profiles\FlowyStudio\data");
        let mut value = Value::from(
            r"\\?\UNC\SERVER\profiles\Flowy\Flowy\data\sessions\report.md",
        );
        assert!(relocate(Some(&mut value), &[old], new));
        assert_eq!(
            value,
            r"\\server\profiles\FlowyStudio\data\sessions\report.md"
        );

        for path in [
            r"\\?\UNC\server\other\Flowy\Flowy\data\sessions\report.md",
            r"\\?\UNC\server\profiles\Flowy\Flowy\data\..\report.md",
        ] {
            let mut value = Value::from(path);
            assert!(!relocate(Some(&mut value), &[old], new));
            assert_eq!(value, path);
        }
    }

    #[test]
    fn relocates_both_logical_and_junction_canonical_roots_only() {
        let logical =
            Path::new(r"C:\Users\alice\AppData\Roaming\Flowy\Flowy\data");
        let canonical = Path::new(r"\\?\D:\storage\flowy-appdata\Flowy\data");
        let new = Path::new(r"C:\Users\alice\AppData\Roaming\FlowyStudio\data");
        let roots = [logical, canonical];

        let mut logical_val = Value::from(
            r"C:\Users\alice\AppData\Roaming\Flowy\Flowy\data\sessions\workspaces\s-1",
        );
        assert!(relocate(Some(&mut logical_val), &roots, new));
        assert_eq!(
            logical_val,
            r"C:\Users\alice\AppData\Roaming\FlowyStudio\data\sessions\workspaces\s-1"
        );

        let mut canonical_val = Value::from(
            r"D:\storage\flowy-appdata\Flowy\data\sessions\workspaces\s-2",
        );
        assert!(relocate(Some(&mut canonical_val), &roots, new));
        assert_eq!(
            canonical_val,
            r"C:\Users\alice\AppData\Roaming\FlowyStudio\data\sessions\workspaces\s-2"
        );

        let mut verbatim_canonical = Value::from(
            r"\\?\d:\STORAGE\flowy-appdata\Flowy\data\artifacts\report.md",
        );
        assert!(relocate(Some(&mut verbatim_canonical), &roots, new));
        assert_eq!(
            verbatim_canonical,
            r"C:\Users\alice\AppData\Roaming\FlowyStudio\data\artifacts\report.md"
        );

        for external in [
            r"D:\storage\flowy-appdata\Flowy\data-other\report.md",
            r"D:\storage\other-project\src\main.rs",
            r"C:\Users\alice\AppData\Roaming\Flowy\Flowy\data\..\escape.md",
        ] {
            let mut value = Value::from(external);
            assert!(!relocate(Some(&mut value), &roots, new));
            assert_eq!(value, external);
        }
    }

    #[test]
    fn validate_sqlite_supports_windows_long_paths_past_265_chars() {
        use std::io::ErrorKind;
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir().join(format!(
            "flowy-migration-long-sqlite-{}-{stamp}",
            std::process::id()
        ));
        let mut deep_dir = root.clone();
        for idx in 0..6 {
            deep_dir.push(format!(
                "segment_{idx}_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            ));
        }
        let db_path = deep_dir.join("runtime.sqlite");
        assert!(
            db_path.to_string_lossy().len() > 265,
            "expected sqlite path > 265 chars, got {}",
            db_path.to_string_lossy().len()
        );
        flowy_core::fs::create_dir_all(&deep_dir)
            .expect("create >265-char dir");

        let open_path =
            flowy_core::persistence::windows_extended_path(&db_path);
        #[expect(
            clippy::disallowed_methods,
            reason = "long-path regression test seeds SQLite via windows_extended_path"
        )]
        let conn = rusqlite::Connection::open(open_path)
            .expect("seed long-path sqlite");
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE check_long(id INTEGER PRIMARY KEY);
             INSERT INTO check_long VALUES (1);",
        )
        .expect("populate long-path sqlite");
        drop(conn);

        super::validate_sqlite(&db_path, "runtime.sqlite")
            .expect("validate_sqlite must succeed past 265 chars");

        // Hostile: corrupt DB past 265 chars still fails closed.
        flowy_core::fs::write(&db_path, b"not a valid sqlite database")
            .expect("write corrupt long-path sqlite");
        let err = super::validate_sqlite(&db_path, "runtime.sqlite")
            .expect_err("corrupt long-path sqlite must fail closed");
        assert_eq!(err.kind(), ErrorKind::InvalidData);

        flowy_core::fs::remove_dir_all(&root).expect("cleanup long-path dir");
    }
}
