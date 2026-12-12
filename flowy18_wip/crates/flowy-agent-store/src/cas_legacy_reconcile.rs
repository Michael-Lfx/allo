//! Fail-closed reconciliation of pre-v3 unattributed `cas_objects` rows into
//! `cas_object_roots` using the host's exhaustive list of local workspace roots.
//!
//! Pre-v3 `SQLite` databases tracked only a global `(ref_count, pinned_for_rollback)`
//! without per-workspace roots, so `RuntimeStore::open` cannot safely guess
//! workspace ownership for live legacy rows on its own. Once the host supplies
//! the exhaustive set of local workspace CAS roots sharing a `RuntimeStore`,
//! [`reconcile_unique_legacy_roots`] streams SHA-256 checks outside `SQLite`
//! write locks under `cas_io_lock` and attributes only single-reference
//! (`ref_count = 1`) legacy rows whose unique owner is provable with zero
//! conflicts across all supplied roots and DB-recorded witness workspaces.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, params};

use crate::cas_blob_io::{
    canonical_cas_root_key, os_canonical_dir_is_under, same_physical_dir,
    validate_cas_root_path,
};
use crate::ids::ContentDigest;
use crate::local_file_io::{
    current_epoch_ms, from_db_u64, is_unsafe_link_metadata,
    probe_symlink_metadata, sql_exec, stream_hash_regular_file,
};
use crate::sqlite_runtime::RuntimeStore;
use crate::store_error::{StoreError, StoreResult};

const SQL_LIST_UNATTRIBUTED_LEGACY: &str = "SELECT o.sha256, o.byte_len, o.ref_count, o.pinned_for_rollback, (SELECT COUNT(*) FROM cas_object_roots r WHERE r.sha256 = o.sha256) FROM cas_objects o WHERE o.ref_count > (SELECT COALESCE(SUM(r.ref_count), 0) FROM cas_object_roots r WHERE r.sha256 = o.sha256) ORDER BY o.sha256 ASC";
const SQL_LIST_DISTINCT_CAS_ROOTS: &str =
    "SELECT DISTINCT cas_root FROM cas_object_roots ORDER BY cas_root ASC";
const SQL_LIST_DISTINCT_FS_SCOPES: &str = "SELECT DISTINCT root_locator FROM task_scopes WHERE resource_kind = 'fs' ORDER BY root_locator ASC";
const SQL_LIST_DISTINCT_WAL_PATHS: &str =
    "SELECT DISTINCT target_path FROM mutation_wal ORDER BY target_path ASC";
const SQL_LIST_WAL_BEFORE_FOR_SHA: &str = "SELECT task_id, target_path FROM mutation_wal WHERE before_sha256 = ?1 ORDER BY task_id ASC, wal_seq ASC";
const SQL_LIST_FS_SCOPES_FOR_TASK: &str = "SELECT root_locator FROM task_scopes WHERE task_id = ?1 AND resource_kind = 'fs' ORDER BY scope_id ASC";
const SQL_INSERT_ATTRIBUTED_ROOT: &str = "INSERT INTO cas_object_roots (sha256, cas_root, ref_count, rollback_pin_count, created_at_ms, updated_at_ms) SELECT o.sha256, ?2, 1, ?3, o.created_at_ms, ?4 FROM cas_objects o WHERE o.sha256 = ?1 AND o.ref_count = 1 AND o.pinned_for_rollback = ?3 AND NOT EXISTS (SELECT 1 FROM cas_object_roots r WHERE r.sha256 = o.sha256)";

/// Summary returned by [`crate::CasStore::reconcile_unique_legacy_roots`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LegacyCasAttributionReport {
    /// Unattributed single-ref legacy objects proven to belong to a unique
    /// local root and persisted into `cas_object_roots`.
    pub attributed: usize,
    /// Unattributed legacy objects preserved fail-closed because ownership was
    /// ambiguous across roots, conflicted with WAL/scope records, had post-v3
    /// root rows already present, or had an unverifiable witness root.
    pub skipped_ambiguous: usize,
    /// Unattributed legacy objects with `ref_count > 1` preserved fail-closed
    /// because per-root reference counts cannot be reconstructed.
    pub skipped_multi_ref: usize,
    /// Unattributed single-ref legacy objects preserved fail-closed because no
    /// verified matching regular blob was found on disk.
    pub skipped_missing_or_corrupt: usize,
}

struct LegacyCandidate {
    sha256: String,
    byte_len: u64,
    ref_count: i64,
    pinned_for_rollback: bool,
    existing_root_rows: i64,
}

struct DbReconcileSnapshot {
    candidates: Vec<LegacyCandidate>,
    existing_root_keys: Vec<String>,
    fs_scope_roots: Vec<String>,
    all_wal_paths: Vec<String>,
    wal_before_by_sha: HashMap<String, Vec<(String, String)>>,
    task_fs_scopes: HashMap<String, Vec<String>>,
}

enum DirProbe {
    Found(PathBuf, String),
    NotFound,
    Unverifiable,
}

enum BlobPresence {
    Absent,
    Regular(u64),
    UnsafeOrError,
}

struct ValidatedKnownRoots {
    existing: Vec<(PathBuf, String)>,
    path_by_key: HashMap<String, PathBuf>,
}

pub fn reconcile_unique_legacy_roots(
    store: &Arc<RuntimeStore>,
    known_cas_roots: &[PathBuf],
) -> StoreResult<LegacyCasAttributionReport> {
    if known_cas_roots.is_empty() {
        return Ok(LegacyCasAttributionReport::default());
    }

    let _io_guard = store.lock_cas_io()?;
    let known = validate_known_cas_roots(known_cas_roots)?;

    let snapshot = load_db_snapshot(store)?;
    if snapshot.candidates.is_empty() {
        return Ok(LegacyCasAttributionReport::default());
    }

    let (witness_roots, unverifiable_witness) = collect_db_witness_roots(
        &snapshot.existing_root_keys,
        &snapshot.fs_scope_roots,
        &snapshot.all_wal_paths,
        &known.path_by_key,
    );

    let mut report = LegacyCasAttributionReport::default();
    let mut verified_attributions: Vec<(String, String, bool)> = Vec::new();

    for cand in &snapshot.candidates {
        if cand.existing_root_rows > 0 {
            report.skipped_ambiguous += 1;
            continue;
        }
        if cand.ref_count != 1 {
            report.skipped_multi_ref += 1;
            continue;
        }
        if unverifiable_witness {
            report.skipped_ambiguous += 1;
            continue;
        }
        let Ok(expected_digest) = ContentDigest::from_hex(&cand.sha256) else {
            report.skipped_missing_or_corrupt += 1;
            continue;
        };
        if expected_digest.to_hex() != cand.sha256 {
            report.skipped_missing_or_corrupt += 1;
            continue;
        }

        if any_witness_holds_entry(&witness_roots, &cand.sha256) {
            report.skipped_ambiguous += 1;
            continue;
        }

        let mut hit_count: usize = 0;
        let mut sole_hit: Option<(&Path, &str, BlobPresence)> = None;
        for (dir, key) in &known.existing {
            let presence = probe_blob_presence(dir, &cand.sha256);
            if !matches!(presence, BlobPresence::Absent) {
                hit_count += 1;
                if hit_count == 1 {
                    sole_hit = Some((dir.as_path(), key.as_str(), presence));
                } else {
                    break;
                }
            }
        }

        if hit_count == 0 {
            report.skipped_missing_or_corrupt += 1;
            continue;
        }
        if hit_count > 1 {
            report.skipped_ambiguous += 1;
            continue;
        }

        let Some((sole_dir, sole_key, BlobPresence::Regular(meta_len))) =
            sole_hit
        else {
            report.skipped_missing_or_corrupt += 1;
            continue;
        };
        if meta_len != cand.byte_len {
            report.skipped_missing_or_corrupt += 1;
            continue;
        }
        let blob_path = sole_dir.join(&cand.sha256);
        match stream_hash_regular_file(&blob_path) {
            Ok((obs_digest, obs_len))
                if obs_digest == expected_digest
                    && obs_len == cand.byte_len => {}
            _ => {
                report.skipped_missing_or_corrupt += 1;
                continue;
            }
        }

        if let Some(wal_rows) = snapshot.wal_before_by_sha.get(&cand.sha256)
            && !wal_rows.iter().all(|(task_id, target_path)| {
                let scopes = snapshot
                    .task_fs_scopes
                    .get(task_id)
                    .map_or(&[][..], Vec::as_slice);
                wal_row_matches_cas_root(target_path, scopes, sole_key)
            })
        {
            report.skipped_ambiguous += 1;
            continue;
        }

        verified_attributions.push((
            cand.sha256.clone(),
            sole_key.to_owned(),
            cand.pinned_for_rollback,
        ));
    }

    if !verified_attributions.is_empty() {
        let now_ms = current_epoch_ms();
        let (committed, raced) = store.with_short_write_tx(|tx| {
            let mut ok_count: usize = 0;
            let mut raced_count: usize = 0;
            for (sha256, root_key, pinned) in &verified_attributions {
                let affected = sql_exec(
                    &tx.tx,
                    SQL_INSERT_ATTRIBUTED_ROOT,
                    params![sha256, root_key, i64::from(*pinned), now_ms],
                )?;
                if affected == 1 {
                    ok_count += 1;
                } else {
                    raced_count += 1;
                }
            }
            Ok((ok_count, raced_count))
        })?;
        report.attributed += committed;
        report.skipped_ambiguous += raced;
    }

    Ok(report)
}

fn validate_known_cas_roots(
    known_cas_roots: &[PathBuf],
) -> StoreResult<ValidatedKnownRoots> {
    let mut existing = Vec::new();
    let mut path_by_key: HashMap<String, PathBuf> = HashMap::new();
    for root in known_cas_roots {
        let clean = validate_cas_root_path(root)?;
        if let Some(meta) = probe_symlink_metadata(&clean)? {
            if is_unsafe_link_metadata(&clean, &meta) || !meta.is_dir() {
                return Err(StoreError::InvalidCapabilityPath {
                    reason: format!(
                        "known CAS root is not a safe directory: '{}'",
                        clean.display()
                    ),
                });
            }
            let key = canonical_cas_root_key(&clean).ok_or_else(|| {
                StoreError::InvalidCapabilityPath {
                    reason: format!(
                        "unable to normalize local CAS root '{}'",
                        clean.display()
                    ),
                }
            })?;
            if let Some(prev) = path_by_key.get(&key) {
                if !same_physical_dir(prev, &clean) {
                    return Err(StoreError::InvalidCapabilityPath {
                        reason: format!(
                            "distinct physical CAS roots collided on key '{key}'"
                        ),
                    });
                }
                continue;
            }
            path_by_key.insert(key.clone(), clean.clone());
            existing.push((clean, key));
        }
    }
    Ok(ValidatedKnownRoots {
        existing,
        path_by_key,
    })
}

fn load_db_snapshot(store: &RuntimeStore) -> StoreResult<DbReconcileSnapshot> {
    let conn = store.lock_conn()?;
    let candidates = query_legacy_candidates(&conn)?;
    if candidates.is_empty() {
        drop(conn);
        return Ok(DbReconcileSnapshot {
            candidates,
            existing_root_keys: Vec::new(),
            fs_scope_roots: Vec::new(),
            all_wal_paths: Vec::new(),
            wal_before_by_sha: HashMap::new(),
            task_fs_scopes: HashMap::new(),
        });
    }

    let existing_root_keys =
        query_single_column_strings(&conn, SQL_LIST_DISTINCT_CAS_ROOTS)?;
    let fs_scope_roots =
        query_single_column_strings(&conn, SQL_LIST_DISTINCT_FS_SCOPES)?;
    let all_wal_paths =
        query_single_column_strings(&conn, SQL_LIST_DISTINCT_WAL_PATHS)?;

    let mut wal_before_by_sha: HashMap<String, Vec<(String, String)>> =
        HashMap::new();
    let mut task_fs_scopes: HashMap<String, Vec<String>> = HashMap::new();
    for cand in &candidates {
        if cand.existing_root_rows > 0 || cand.ref_count != 1 {
            continue;
        }
        let wal_rows = query_wal_before_rows(&conn, &cand.sha256)?;
        if wal_rows.is_empty() {
            continue;
        }
        for (task_id, _) in &wal_rows {
            if !task_fs_scopes.contains_key(task_id) {
                let scopes = query_task_fs_scopes(&conn, task_id)?;
                task_fs_scopes.insert(task_id.clone(), scopes);
            }
        }
        wal_before_by_sha.insert(cand.sha256.clone(), wal_rows);
    }

    drop(conn);
    Ok(DbReconcileSnapshot {
        candidates,
        existing_root_keys,
        fs_scope_roots,
        all_wal_paths,
        wal_before_by_sha,
        task_fs_scopes,
    })
}

fn query_legacy_candidates(
    conn: &Connection,
) -> StoreResult<Vec<LegacyCandidate>> {
    let mut stmt = conn
        .prepare(SQL_LIST_UNATTRIBUTED_LEGACY)
        .map_err(StoreError::from_sqlite)?;
    let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        let sha256: String = row.get(0).map_err(StoreError::from_sqlite)?;
        let byte_len_raw: i64 = row.get(1).map_err(StoreError::from_sqlite)?;
        let ref_count: i64 = row.get(2).map_err(StoreError::from_sqlite)?;
        let pinned_raw: i64 = row.get(3).map_err(StoreError::from_sqlite)?;
        let existing_root_rows: i64 =
            row.get(4).map_err(StoreError::from_sqlite)?;
        out.push(LegacyCandidate {
            sha256,
            byte_len: from_db_u64(byte_len_raw),
            ref_count,
            pinned_for_rollback: pinned_raw != 0,
            existing_root_rows,
        });
    }
    Ok(out)
}

fn query_single_column_strings(
    conn: &Connection,
    sql: &str,
) -> StoreResult<Vec<String>> {
    let mut stmt = conn.prepare(sql).map_err(StoreError::from_sqlite)?;
    let mut rows = stmt.query([]).map_err(StoreError::from_sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        out.push(row.get::<_, String>(0).map_err(StoreError::from_sqlite)?);
    }
    Ok(out)
}

fn query_wal_before_rows(
    conn: &Connection,
    sha256: &str,
) -> StoreResult<Vec<(String, String)>> {
    let mut stmt = conn
        .prepare(SQL_LIST_WAL_BEFORE_FOR_SHA)
        .map_err(StoreError::from_sqlite)?;
    let mut rows = stmt
        .query(params![sha256])
        .map_err(StoreError::from_sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        out.push((
            row.get::<_, String>(0).map_err(StoreError::from_sqlite)?,
            row.get::<_, String>(1).map_err(StoreError::from_sqlite)?,
        ));
    }
    Ok(out)
}

fn query_task_fs_scopes(
    conn: &Connection,
    task_id: &str,
) -> StoreResult<Vec<String>> {
    let mut stmt = conn
        .prepare(SQL_LIST_FS_SCOPES_FOR_TASK)
        .map_err(StoreError::from_sqlite)?;
    let mut rows = stmt
        .query(params![task_id])
        .map_err(StoreError::from_sqlite)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        out.push(row.get::<_, String>(0).map_err(StoreError::from_sqlite)?);
    }
    Ok(out)
}

fn collect_db_witness_roots(
    existing_root_keys: &[String],
    fs_scope_roots: &[String],
    all_wal_paths: &[String],
    known_by_key: &HashMap<String, PathBuf>,
) -> (Vec<PathBuf>, bool) {
    let mut witness_dirs = Vec::new();
    let mut witness_keys = HashSet::new();
    let mut unverifiable = false;

    let mut record_probe = |probe: DirProbe| match probe {
        DirProbe::Found(dir, key) => {
            if let Some(known_dir) = known_by_key.get(&key) {
                if !same_physical_dir(known_dir, &dir) {
                    unverifiable = true;
                }
                return;
            }
            if witness_keys.insert(key) {
                witness_dirs.push(dir);
            }
        }
        DirProbe::NotFound => {}
        DirProbe::Unverifiable => unverifiable = true,
    };

    for root_key in existing_root_keys {
        if known_by_key.contains_key(root_key) {
            continue;
        }
        record_probe(probe_existing_cas_dir(Path::new(root_key)));
    }

    for scope_root in fs_scope_roots {
        record_probe(probe_workspace_cas_dir(Path::new(scope_root)));
    }

    for target_path in all_wal_paths {
        record_probe(find_innermost_cas_dir(Path::new(target_path)));
    }

    (witness_dirs, unverifiable)
}

fn probe_existing_cas_dir(raw_dir: &Path) -> DirProbe {
    let Ok(clean) = validate_cas_root_path(raw_dir) else {
        return DirProbe::Unverifiable;
    };
    match probe_symlink_metadata(&clean) {
        Ok(None) => DirProbe::NotFound,
        Ok(Some(meta))
            if !is_unsafe_link_metadata(&clean, &meta) && meta.is_dir() =>
        {
            canonical_cas_root_key(&clean)
                .map_or(DirProbe::Unverifiable, |key| {
                    DirProbe::Found(clean, key)
                })
        }
        Ok(Some(_)) | Err(_) => DirProbe::Unverifiable,
    }
}

fn probe_workspace_cas_dir(workspace_root: &Path) -> DirProbe {
    let Ok(clean_ws) = validate_cas_root_path(workspace_root) else {
        return DirProbe::Unverifiable;
    };
    probe_existing_cas_dir(&clean_ws.join(".flowy").join("cas"))
}

fn find_innermost_cas_dir(target: &Path) -> DirProbe {
    let Ok(clean) = validate_cas_root_path(target) else {
        return DirProbe::Unverifiable;
    };
    let Some(parent) = clean.parent() else {
        return DirProbe::NotFound;
    };
    for ancestor in parent.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        let flowy_dir = ancestor.join(".flowy");
        match probe_symlink_metadata(&flowy_dir) {
            Ok(None) => continue,
            Ok(Some(meta))
                if !is_unsafe_link_metadata(&flowy_dir, &meta)
                    && meta.is_dir() => {}
            Ok(Some(_)) | Err(_) => return DirProbe::Unverifiable,
        }
        let cas_dir = flowy_dir.join("cas");
        match probe_symlink_metadata(&cas_dir) {
            Ok(None) => return DirProbe::NotFound,
            Ok(Some(meta))
                if !is_unsafe_link_metadata(&cas_dir, &meta)
                    && meta.is_dir() =>
            {
                return canonical_cas_root_key(&cas_dir)
                    .map_or(DirProbe::Unverifiable, |key| {
                        DirProbe::Found(cas_dir, key)
                    });
            }
            Ok(Some(_)) | Err(_) => return DirProbe::Unverifiable,
        }
    }
    DirProbe::NotFound
}

fn probe_blob_presence(cas_dir: &Path, sha256: &str) -> BlobPresence {
    let path = cas_dir.join(sha256);
    match probe_symlink_metadata(&path) {
        Ok(None) => BlobPresence::Absent,
        Ok(Some(meta))
            if !is_unsafe_link_metadata(&path, &meta) && meta.is_file() =>
        {
            BlobPresence::Regular(meta.len())
        }
        Ok(Some(_)) | Err(_) => BlobPresence::UnsafeOrError,
    }
}

fn any_witness_holds_entry(witness_roots: &[PathBuf], sha256: &str) -> bool {
    witness_roots.iter().any(|dir| {
        !matches!(probe_blob_presence(dir, sha256), BlobPresence::Absent)
    })
}

fn wal_row_matches_cas_root(
    target_path: &str,
    task_fs_scopes: &[String],
    sole_key: &str,
) -> bool {
    let target = Path::new(target_path);
    let DirProbe::Found(_, innermost_key) = find_innermost_cas_dir(target)
    else {
        return false;
    };
    if innermost_key != sole_key {
        return false;
    }

    if task_fs_scopes.is_empty() {
        return true;
    }

    let Some(target_dir_key) = deepest_existing_dir_key(target) else {
        return false;
    };

    let mut matched_scope_key: Option<String> = None;
    for scope in task_fs_scopes {
        let Ok(clean_scope) = validate_cas_root_path(Path::new(scope)) else {
            return false;
        };
        let Ok(Some(meta)) = probe_symlink_metadata(&clean_scope) else {
            continue;
        };
        if is_unsafe_link_metadata(&clean_scope, &meta) || !meta.is_dir() {
            return false;
        }
        let Some(scope_dir_key) = canonical_cas_root_key(&clean_scope) else {
            return false;
        };
        if os_canonical_dir_is_under(&target_dir_key, &scope_dir_key) {
            if matched_scope_key.is_some() {
                return false;
            }
            let DirProbe::Found(_, scope_cas_key) =
                probe_workspace_cas_dir(&clean_scope)
            else {
                return false;
            };
            matched_scope_key = Some(scope_cas_key);
        }
    }

    matched_scope_key.as_deref() == Some(sole_key)
}

fn deepest_existing_dir_key(target: &Path) -> Option<String> {
    let clean = validate_cas_root_path(target).ok()?;
    for ancestor in clean.parent()?.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match probe_symlink_metadata(ancestor) {
            Ok(None) => {}
            Ok(Some(meta))
                if !is_unsafe_link_metadata(ancestor, &meta)
                    && meta.is_dir() =>
            {
                return canonical_cas_root_key(ancestor);
            }
            Ok(Some(_)) | Err(_) => return None,
        }
    }
    None
}
