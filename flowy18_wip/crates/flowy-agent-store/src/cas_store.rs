//! Immutable SHA-256 content-addressed backup store and atomic quota ledger.
//!
//! Stores read-only snapshots under `.flowy/cas/<sha256>` without ever hard-linking
//! mutable source files. All streaming I/O, hashing, and GC unlinks run outside
//! `SQLite` short write transactions, keeping `rollback_reserve_bytes` isolated.

use std::collections::HashSet;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use flowy_core::fs;
use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::cas_blob_io::{
    PublishOutcome, StagedBlob, canonical_cas_root_key,
    dedupe_existing_safe_cas_roots, probe_existing_safe_workspace_cas_dir,
    publish_staged, stage_stream, vacate_cas_object, validate_cas_root_path,
};
pub use crate::cas_legacy_reconcile::LegacyCasAttributionReport;
use crate::ids::{ContentDigest, TaskId, VolumeFileId, WalSeq};
use crate::local_file_io::{
    current_epoch_ms, ensure_no_reparse_ancestors, from_db_u64,
    is_unsafe_link_metadata, open_regular_reader, probe_handle_volume_file_id,
    probe_symlink_metadata, remove_readonly_file, sql_exec, sql_i64,
    stream_hash_regular_file, to_db_u64,
};
use crate::sqlite_runtime::{QuotaReservationKind, RuntimeStore, ShortWriteTx};
use crate::store_error::{StoreError, StoreResult};

type Res<T> = StoreResult<T>;
type Quad = (i64, i64, i64, i64);
type RootRowTuple = (String, String, i64, i64, i64, i64);

const SQL_GET_CAS: &str = "SELECT sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms FROM cas_objects WHERE sha256 = ?1";
const SQL_GET_QUAD: &str = "SELECT byte_len, ref_count, pinned_for_rollback, created_at_ms FROM cas_objects WHERE sha256 = ?1";
const SQL_GET_QUOTA: &str = "SELECT total_limit_bytes, rollback_reserve_bytes, used_regular_bytes, used_rollback_bytes FROM quota_ledger WHERE ledger_id = 1";
const SQL_UNREF_GLOBAL: &str = "SELECT o.sha256, o.byte_len, o.pinned_for_rollback FROM cas_objects o WHERE o.ref_count = 0 AND NOT EXISTS (SELECT 1 FROM cas_object_roots r WHERE r.sha256 = o.sha256) ORDER BY o.created_at_ms ASC, o.sha256 ASC";
const SQL_SET_REF: &str =
    "UPDATE cas_objects SET ref_count = ?1 WHERE sha256 = ?2";
const SQL_DEL_CAS: &str = "DELETE FROM cas_objects WHERE sha256 = ?1";
const SQL_DEL_UNREF_GLOBAL: &str = "DELETE FROM cas_objects WHERE sha256 = ?1 AND ref_count = 0 AND NOT EXISTS (SELECT 1 FROM cas_object_roots r WHERE r.sha256 = cas_objects.sha256)";
const SQL_PROT_CNT: &str =
    "SELECT COUNT(*) FROM cas_objects WHERE ref_count > 0";
const SQL_REG_USED: &str =
    "SELECT used_regular_bytes FROM quota_ledger WHERE ledger_id = 1";
const SQL_UP_PIN: &str = "UPDATE cas_objects SET ref_count = ?1, pinned_for_rollback = ?2 WHERE sha256 = ?3";
const SQL_INS_CAS: &str = "INSERT INTO cas_objects (sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms) VALUES (?1, ?2, 1, ?3, ?4)";
const SQL_DEC_REG: &str = "UPDATE quota_ledger SET used_regular_bytes = MAX(0, used_regular_bytes - ?1), updated_at_ms = ?2 WHERE ledger_id = 1";
const SQL_DEC_RB: &str = "UPDATE quota_ledger SET used_rollback_bytes = MAX(0, used_rollback_bytes - ?1), updated_at_ms = ?2 WHERE ledger_id = 1";
const SQL_GET_RB_USED: &str =
    "SELECT used_rollback_bytes FROM quota_ledger WHERE ledger_id = 1";
const SQL_SET_RB: &str = "UPDATE quota_ledger SET used_rollback_bytes = ?1, updated_at_ms = ?2 WHERE ledger_id = 1";
const SQL_SET_QUOTA_SPLIT: &str = "UPDATE quota_ledger SET used_regular_bytes = ?1, used_rollback_bytes = ?2, updated_at_ms = ?3 WHERE ledger_id = 1";
const SQL_DEMOTE_CAS_PIN: &str =
    "UPDATE cas_objects SET pinned_for_rollback = 0 WHERE sha256 = ?1";
const SQL_SUM_ROOT_PINS: &str = "SELECT COALESCE(SUM(rollback_pin_count), 0) FROM cas_object_roots WHERE sha256 = ?1";
const SQL_GET_ROOT_REC: &str = "SELECT sha256, cas_root, ref_count, rollback_pin_count, created_at_ms, updated_at_ms FROM cas_object_roots WHERE sha256 = ?1 AND cas_root = ?2";
const SQL_LIST_ROOT_RECS: &str = "SELECT sha256, cas_root, ref_count, rollback_pin_count, created_at_ms, updated_at_ms FROM cas_object_roots WHERE sha256 = ?1 ORDER BY cas_root ASC";
const SQL_GET_ROOT_COUNTS: &str = "SELECT ref_count, rollback_pin_count FROM cas_object_roots WHERE sha256 = ?1 AND cas_root = ?2";
const SQL_SUM_ROOT_REFS: &str = "SELECT COALESCE(SUM(ref_count), 0) FROM cas_object_roots WHERE sha256 = ?1";
const SQL_COUNT_ROOTS: &str =
    "SELECT COUNT(*) FROM cas_object_roots WHERE sha256 = ?1";
const SQL_UPSERT_ROOT: &str = "INSERT INTO cas_object_roots (sha256, cas_root, ref_count, rollback_pin_count, created_at_ms, updated_at_ms) VALUES (?1, ?2, 1, ?3, ?4, ?4) ON CONFLICT(sha256, cas_root) DO UPDATE SET ref_count = ref_count + 1, rollback_pin_count = rollback_pin_count + excluded.rollback_pin_count, updated_at_ms = excluded.updated_at_ms";
const SQL_SET_ROOT_COUNTS: &str = "UPDATE cas_object_roots SET ref_count = ?1, rollback_pin_count = ?2, updated_at_ms = ?3 WHERE sha256 = ?4 AND cas_root = ?5";
const SQL_DEL_ROOT: &str =
    "DELETE FROM cas_object_roots WHERE sha256 = ?1 AND cas_root = ?2";
const SQL_DEL_UNREF_ROOT: &str = "DELETE FROM cas_object_roots WHERE sha256 = ?1 AND cas_root = ?2 AND ref_count = 0";
const SQL_UNREF_FOR_ROOT: &str = "SELECT r.sha256 FROM cas_object_roots r INNER JOIN cas_objects o ON o.sha256 = r.sha256 WHERE r.cas_root = ?1 AND r.ref_count = 0 AND o.ref_count <= (SELECT COALESCE(SUM(r2.ref_count), 0) FROM cas_object_roots r2 WHERE r2.sha256 = r.sha256) ORDER BY o.created_at_ms ASC, r.sha256 ASC";
const SQL_INS_WAL_PIN: &str = "INSERT INTO wal_rollback_pins (task_id, wal_seq, sha256, cas_root, created_at_ms, writer_protocol) VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
const SQL_GET_WAL_PIN_BY_PK: &str = "SELECT sha256, cas_root FROM wal_rollback_pins WHERE task_id = ?1 AND wal_seq = ?2";
const SQL_GET_WAL_PIN_WITH_PROTO_BY_PK: &str = "SELECT sha256, cas_root, writer_protocol FROM wal_rollback_pins WHERE task_id = ?1 AND wal_seq = ?2";
const SQL_DEL_WAL_PIN_EXACT: &str = "DELETE FROM wal_rollback_pins WHERE task_id = ?1 AND wal_seq = ?2 AND sha256 = ?3 AND cas_root = ?4";
const SQL_COUNT_WAL_PINS_FOR_ROOT: &str = "SELECT COUNT(*) FROM wal_rollback_pins WHERE sha256 = ?1 AND cas_root = ?2";

/// Metadata row stored in `cas_objects` for one immutable snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CasObjectRecord {
    pub digest: ContentDigest,
    pub byte_len: u64,
    pub ref_count: u64,
    pub pinned_for_rollback: bool,
    pub created_at_ms: i64,
}

/// Per-workspace CAS reference tracking row stored in `cas_object_roots`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CasObjectRootRecord {
    pub digest: ContentDigest,
    pub cas_root: String,
    pub ref_count: u64,
    pub rollback_pin_count: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Live snapshot of `quota_ledger` separating regular and rollback budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuotaSnapshot {
    pub total_limit_bytes: u64,
    pub rollback_reserve_bytes: u64,
    pub used_regular_bytes: u64,
    pub used_rollback_bytes: u64,
}

impl QuotaSnapshot {
    pub const fn regular_limit_bytes(self) -> u64 {
        self.total_limit_bytes
            .saturating_sub(self.rollback_reserve_bytes)
    }
    pub const fn available_regular_bytes(self) -> u64 {
        self.regular_limit_bytes()
            .saturating_sub(self.used_regular_bytes)
    }
    pub const fn available_rollback_bytes(self) -> u64 {
        self.rollback_reserve_bytes
            .saturating_sub(self.used_rollback_bytes)
    }
}

/// Summary returned by [`CasStore::collect_garbage`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CasGcReport {
    pub unreferenced_reclaimed: usize,
    pub reclaimed_bytes: u64,
    pub retained_protected_objects: usize,
    pub remaining_over_capacity_bytes: u64,
}

/// Immutable SHA-256 content-addressed store coordinated by [`RuntimeStore`].
#[derive(Clone, Debug)]
pub struct CasStore {
    cas_root: PathBuf,
    cas_root_key: String,
    store: Arc<RuntimeStore>,
}

impl CasStore {
    pub fn open(cas_root: PathBuf, store: Arc<RuntimeStore>) -> Res<Self> {
        let cas_root = validate_cas_root_path(&cas_root)?;
        fs::create_dir_all(&cas_root)?;
        ensure_no_symlink_components(&cas_root)?;
        ensure_no_reparse_ancestors(&cas_root)?;
        let meta = probe_symlink_metadata(&cas_root)?.ok_or_else(|| {
            StoreError::InvalidCapabilityPath {
                reason: format!(
                    "CAS root directory missing after creation: '{}'",
                    cas_root.display()
                ),
            }
        })?;
        if is_unsafe_link_metadata(&cas_root, &meta) || !meta.is_dir() {
            return Err(StoreError::InvalidCapabilityPath {
                reason: format!(
                    "CAS root is not a safe directory: '{}'",
                    cas_root.display()
                ),
            });
        }
        let cas_root_key =
            canonical_cas_root_key(&cas_root).ok_or_else(|| {
                StoreError::InvalidCapabilityPath {
                    reason: format!(
                        "unable to normalize local CAS root '{}'",
                        cas_root.display()
                    ),
                }
            })?;
        Ok(Self {
            cas_root,
            cas_root_key,
            store,
        })
    }

    pub fn for_workspace(root: &Path, store: Arc<RuntimeStore>) -> Res<Self> {
        let clean_root = validate_cas_root_path(root)?;
        Self::open(clean_root.join(".flowy").join("cas"), store)
    }

    /// Opens an already-existing safe CAS directory WITHOUT calling
    /// `create_dir_all`, preventing deleted directories from being resurrected
    /// during boot recovery or housekeeping.
    pub fn open_existing(
        cas_root: PathBuf,
        store: Arc<RuntimeStore>,
    ) -> Res<Self> {
        let cas_root = validate_cas_root_path(&cas_root)?;
        let meta = probe_symlink_metadata(&cas_root)?.ok_or_else(|| {
            StoreError::InvalidCapabilityPath {
                reason: format!(
                    "existing CAS root directory does not exist: '{}'",
                    cas_root.display()
                ),
            }
        })?;
        if is_unsafe_link_metadata(&cas_root, &meta) || !meta.is_dir() {
            return Err(StoreError::InvalidCapabilityPath {
                reason: format!(
                    "existing CAS root is not a safe directory: '{}'",
                    cas_root.display()
                ),
            });
        }
        let cas_root_key =
            canonical_cas_root_key(&cas_root).ok_or_else(|| {
                StoreError::InvalidCapabilityPath {
                    reason: format!(
                        "unable to normalize local CAS root '{}'",
                        cas_root.display()
                    ),
                }
            })?;
        Ok(Self {
            cas_root,
            cas_root_key,
            store,
        })
    }

    /// Opens an already-existing safe `<root>/.flowy/cas` directory without
    /// creating directories on disk.
    pub fn open_existing_for_workspace(
        root: &Path,
        store: Arc<RuntimeStore>,
    ) -> Res<Self> {
        let (cas_dir, _) = probe_existing_safe_workspace_cas_dir(root)
            .ok_or_else(|| StoreError::InvalidCapabilityPath {
                reason: format!(
                    "existing workspace CAS root missing or unsafe: '{}'",
                    root.display()
                ),
            })?;
        Self::open_existing(cas_dir, store)
    }

    pub const fn runtime_store(&self) -> &Arc<RuntimeStore> {
        &self.store
    }

    /// Returns the canonical normalized `cas_root` key tracked in `cas_object_roots`.
    pub fn cas_root_key(&self) -> &str {
        &self.cas_root_key
    }

    pub(crate) fn cas_root_path(&self) -> &Path {
        &self.cas_root
    }

    /// Returns the owning workspace root when `cas_root` follows the standard
    /// `<workspace>/.flowy/cas` layout.
    pub fn workspace_root(&self) -> Option<&Path> {
        let name_matches = |s: &str, expected: &str| {
            if cfg!(windows) {
                s.eq_ignore_ascii_case(expected)
            } else {
                s == expected
            }
        };
        let is_cas = self
            .cas_root
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| name_matches(s, "cas"));
        let flowy_dir = self.cas_root.parent()?;
        let is_flowy = flowy_dir
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| name_matches(s, ".flowy"));
        (is_cas && is_flowy).then(|| flowy_dir.parent()).flatten()
    }

    pub fn object_path(&self, digest: &ContentDigest) -> PathBuf {
        self.cas_root.join(digest.to_hex())
    }

    /// Snapshots a regular non-symlink file into read-only CAS outside locks.
    pub fn backup_file(
        &self,
        src: &Path,
        kind: QuotaReservationKind,
    ) -> Res<CasObjectRecord> {
        self.commit_file_backup_with_tx(src, kind, |_, _, _, _, _| Ok(()))
            .map(|(rec, ())| rec)
    }

    /// Stages `src` outside locks, publishes to CAS under `cas_io_lock`, and
    /// executes CAS ledger accounting plus `after_cas` in one atomic write tx.
    ///
    /// Captures [`VolumeFileId`] from the exact open regular-file handle before
    /// streaming its bytes so callers never suffer a probe-vs-backup TOCTOU
    /// mismatch. On transaction failure, SQLite rolls back atomically and a
    /// newly created disk blob (`PublishOutcome::Created`) is removed before
    /// releasing `cas_io_lock`; pre-existing (`ReusedHealthy` / `Repaired`)
    /// blobs remain.
    pub(crate) fn commit_file_backup_with_tx<T, F>(
        &self,
        src: &Path,
        kind: QuotaReservationKind,
        after_cas: F,
    ) -> Res<(CasObjectRecord, T)>
    where
        F: FnOnce(
            &mut ShortWriteTx<'_>,
            &CasObjectRecord,
            &str,
            i64,
            VolumeFileId,
        ) -> Res<T>,
    {
        ensure_no_symlink_components(src)?;
        ensure_no_reparse_ancestors(src)?;
        let file = open_regular_reader(src)?;
        let handle_meta = file.metadata()?;
        let handle_vid = probe_handle_volume_file_id(&file, &handle_meta)?;
        let staged = stage_stream(&self.cas_root, file)?;
        self.commit_staged_with_tx(staged, kind, |tx, rec, root_key, now| {
            after_cas(tx, rec, root_key, now, handle_vid)
        })
    }

    /// Inserts an atomic `(task_id, wal_seq)` rollback pin voucher inside an
    /// active write transaction that already holds the corresponding
    /// `mutation_wal` and `cas_object_roots` rows.
    pub(crate) fn insert_wal_rollback_pin_in_tx(
        tx: &ShortWriteTx<'_>,
        task_id: &TaskId,
        wal_seq: WalSeq,
        sha256_hex: &str,
        cas_root_key: &str,
        now_ms: i64,
        writer_protocol: u32,
    ) -> Res<()> {
        sql_exec(
            &tx.tx,
            SQL_INS_WAL_PIN,
            params![
                task_id.as_str(),
                to_db_u64(wal_seq.as_u64()),
                sha256_hex,
                cas_root_key,
                now_ms,
                i64::from(writer_protocol)
            ],
        )?;
        Ok(())
    }

    /// Looks up a persisted v4/v5 rollback pin voucher strictly by `(task_id, wal_seq)`
    /// primary key without filtering by `cas_root`, so wrong-root callers are detected
    /// explicitly rather than mistaken for unvouchered rows.
    pub(crate) fn lookup_wal_rollback_pin(
        conn: &Connection,
        task_id: &TaskId,
        wal_seq: WalSeq,
    ) -> Res<Option<(String, String)>> {
        conn.query_row(
            SQL_GET_WAL_PIN_BY_PK,
            params![task_id.as_str(), to_db_u64(wal_seq.as_u64())],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(StoreError::from_sqlite)
    }

    /// Looks up a persisted rollback pin voucher along with its `writer_protocol`.
    pub(crate) fn lookup_wal_rollback_pin_with_protocol(
        conn: &Connection,
        task_id: &TaskId,
        wal_seq: WalSeq,
    ) -> Res<Option<(String, String, i64)>> {
        conn.query_row(
            SQL_GET_WAL_PIN_WITH_PROTO_BY_PK,
            params![task_id.as_str(), to_db_u64(wal_seq.as_u64())],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()
        .map_err(StoreError::from_sqlite)
    }

    /// Atomically consumes one `(task_id, wal_seq)` v4 rollback pin voucher inside
    /// an active `ShortWriteTx` (caller MUST hold `store.lock_cas_io()`).
    ///
    /// Returns `Ok(Some(sha256_hex))` iff this root's `cas_object_roots` row was
    /// removed and the local disk blob should be vacated after commit under the
    /// still-held `cas_io_lock`. Returns `Err(...)` on any root/digest/accounting
    /// anomaly so the entire short write transaction rolls back fail-closed.
    pub(crate) fn consume_wal_rollback_pin_in_tx(
        &self,
        tx: &ShortWriteTx<'_>,
        task_id: &TaskId,
        wal_seq: WalSeq,
        expected_before: Option<ContentDigest>,
        now_ms: i64,
    ) -> Res<Option<String>> {
        let Some((voucher_hex, voucher_root)) =
            Self::lookup_wal_rollback_pin(&tx.tx, task_id, wal_seq)?
        else {
            return Ok(None);
        };
        if voucher_root != self.cas_root_key {
            return Err(StoreError::InvalidCapabilityPath {
                reason: format!(
                    "rollback voucher for ({}, seq {}) belongs to CAS root '{}', not '{}'",
                    task_id.as_str(),
                    wal_seq.as_u64(),
                    voucher_root,
                    self.cas_root_key
                ),
            });
        }
        let expected_hex = expected_before.map(|d| d.to_hex());
        if expected_hex.as_deref() != Some(voucher_hex.as_str()) {
            return Err(StoreError::CasIntegrityFailed {
                digest: voucher_hex,
                reason: format!(
                    "WAL ({}, seq {}) before_sha256 {:?} does not match voucher",
                    task_id.as_str(),
                    wal_seq.as_u64(),
                    expected_hex
                ),
            });
        }
        let active_vouchers = sql_i64(
            &tx.tx,
            SQL_COUNT_WAL_PINS_FOR_ROOT,
            params![&voucher_hex, &self.cas_root_key],
        )?;
        if active_vouchers < 1 {
            return Err(StoreError::CasIntegrityFailed {
                digest: voucher_hex,
                reason: "expected live WAL rollback voucher row disappeared"
                    .to_owned(),
            });
        }
        validate_root_pin_decrement_preconditions(
            &tx.tx,
            &voucher_hex,
            &self.cas_root_key,
            active_vouchers,
        )?;

        let deleted = sql_exec(
            &tx.tx,
            SQL_DEL_WAL_PIN_EXACT,
            params![
                task_id.as_str(),
                to_db_u64(wal_seq.as_u64()),
                &voucher_hex,
                &self.cas_root_key
            ],
        )?;
        if deleted != 1 {
            return Err(StoreError::CasIntegrityFailed {
                digest: voucher_hex,
                reason: format!(
                    "expected 1 WAL rollback voucher deletion for ({}, seq {}), got {deleted}",
                    task_id.as_str(),
                    wal_seq.as_u64()
                ),
            });
        }

        let vacate_local = decrement_root_rollback_pin_in_tx(
            &tx.tx,
            &voucher_hex,
            &self.cas_root_key,
            active_vouchers - 1,
            now_ms,
        )?;
        Ok(vacate_local.then_some(voucher_hex))
    }

    /// Vacates and removes a released local CAS blob AFTER SQLite commit while
    /// the caller still holds `store.lock_cas_io()`. Logs disk errors without
    /// rolling back committed DB accounting or decrementing again.
    pub(crate) fn vacate_and_remove_local_blob(&self, hex: &str) {
        if let Some(tmp) = vacate_cas_object(&self.cas_root, hex) {
            if let Err(err) = remove_readonly_file(&tmp) {
                tracing::warn!(
                    target: "flowy.storage",
                    digest = %hex,
                    cas_root = %self.cas_root.display(),
                    error = %err,
                    "vacated CAS blob tmp file could not be unlinked after commit"
                );
            }
        } else if let Ok(Some(_)) =
            probe_symlink_metadata(&self.cas_root.join(hex))
        {
            tracing::warn!(
                target: "flowy.storage",
                digest = %hex,
                cas_root = %self.cas_root.display(),
                "released CAS blob could not be vacated on disk after commit"
            );
        }
    }

    /// Stores raw bytes into immutable read-only CAS storage under `kind`.
    pub fn store_bytes(
        &self,
        bytes: &[u8],
        kind: QuotaReservationKind,
    ) -> Res<CasObjectRecord> {
        let staged = stage_stream(&self.cas_root, Cursor::new(bytes))?;
        self.commit_staged(staged, kind)
    }

    /// Verifies `.flowy/cas/<sha256>` exists, is regular, and matches `digest`.
    pub fn verify_object(&self, digest: &ContentDigest) -> Res<u64> {
        let path = self.object_path(digest);
        ensure_no_symlink_components(&path)?;
        let (obs, len) = stream_hash_regular_file(&path)?;
        if obs != *digest {
            let msg = format!("cas mismatch for {digest}: got {obs}");
            return Err(StoreError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                msg,
            )));
        }
        Ok(len)
    }

    pub fn get_object(
        &self,
        d: &ContentDigest,
    ) -> Res<Option<CasObjectRecord>> {
        let conn = self.store.lock_conn()?;
        let row = conn
            .query_row(SQL_GET_CAS, params![d.to_hex()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        row.map(decode_cas_row).transpose()
    }

    /// Reads the per-workspace reference tracking row for `digest` in this root.
    pub fn get_root_ref(
        &self,
        digest: &ContentDigest,
    ) -> Res<Option<CasObjectRootRecord>> {
        let conn = self.store.lock_conn()?;
        let row = conn
            .query_row(
                SQL_GET_ROOT_REC,
                params![digest.to_hex(), &self.cas_root_key],
                read_root_tuple,
            )
            .optional()
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        row.map(decode_root_row).transpose()
    }

    /// Lists all per-workspace reference tracking rows for `digest`, ordered by `cas_root`.
    pub fn list_object_roots(
        &self,
        digest: &ContentDigest,
    ) -> Res<Vec<CasObjectRootRecord>> {
        let conn = self.store.lock_conn()?;
        let mut stmt = conn
            .prepare(SQL_LIST_ROOT_RECS)
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt
            .query(params![digest.to_hex()])
            .map_err(StoreError::from_sqlite)?;
        let mut raw_rows = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            raw_rows
                .push(read_root_tuple(row).map_err(StoreError::from_sqlite)?);
        }
        drop(rows);
        drop(stmt);
        drop(conn);
        raw_rows.into_iter().map(decode_root_row).collect()
    }

    pub fn quota_snapshot(&self) -> Res<QuotaSnapshot> {
        let conn = self.store.lock_conn()?;
        let (t, r, ur, ub): Quad = conn
            .query_row(SQL_GET_QUOTA, [], |q| {
                Ok((q.get(0)?, q.get(1)?, q.get(2)?, q.get(3)?))
            })
            .map_err(StoreError::from_sqlite)?;
        drop(conn);
        Ok(QuotaSnapshot {
            total_limit_bytes: from_db_u64(t),
            rollback_reserve_bytes: from_db_u64(r),
            used_regular_bytes: from_db_u64(ur),
            used_rollback_bytes: from_db_u64(ub),
        })
    }

    /// Decrements a non-pinned `ref_count` owned by this workspace root without
    /// blocking on disk unlink. Active rollback pins must be released via
    /// [`Self::release_rollback_pin`]. Unattributed legacy references (not yet
    /// reconciled via [`Self::reconcile_unique_legacy_roots`]) are preserved
    /// fail-closed and never decremented from this workspace.
    pub fn release_ref(&self, digest: &ContentDigest) -> Res<u64> {
        let (hex, now) = (digest.to_hex(), current_epoch_ms());
        self.store.with_short_write_tx(|tx| {
            let Some((_, global_refs, _, _)) = query_quad(&tx.tx, &hex)? else {
                return Ok(0);
            };
            if let Some((root_refs, root_pins)) =
                query_root_counts(&tx.tx, &hex, &self.cas_root_key)?
                && root_refs > root_pins
            {
                let next_root_refs = root_refs - 1;
                sql_exec(
                    &tx.tx,
                    SQL_SET_ROOT_COUNTS,
                    params![
                        next_root_refs,
                        root_pins,
                        now,
                        &hex,
                        &self.cas_root_key
                    ],
                )?;
                let next_global = global_refs.saturating_sub(1).max(0);
                sql_exec(&tx.tx, SQL_SET_REF, params![next_global, &hex])?;
                return Ok(from_db_u64(next_global));
            }
            Ok(from_db_u64(global_refs))
        })
    }

    /// Releases a rollback pin owned by this workspace root; commits `SQLite`
    /// state updates before vacating and unlinking on disk. Live v4 WAL
    /// vouchers and unattributed legacy pins (not yet reconciled via
    /// [`Self::reconcile_unique_legacy_roots`]) are preserved fail-closed.
    pub fn release_rollback_pin(&self, digest: &ContentDigest) -> Res<bool> {
        let _io_guard = self.store.lock_cas_io()?;
        let (hex, now) = (digest.to_hex(), current_epoch_ms());
        let vacate_local = self.store.with_short_write_tx(|tx| {
            let Some((_, _, _, _)) = query_quad(&tx.tx, &hex)? else {
                return Ok(false);
            };
            let Some((_, root_pins)) =
                query_root_counts(&tx.tx, &hex, &self.cas_root_key)?
            else {
                return Ok(false);
            };
            let active_wal_vouchers = sql_i64(
                &tx.tx,
                SQL_COUNT_WAL_PINS_FOR_ROOT,
                params![&hex, &self.cas_root_key],
            )?
            .max(0);
            if root_pins <= active_wal_vouchers {
                return Ok(false);
            }
            decrement_root_rollback_pin_in_tx(
                &tx.tx,
                &hex,
                &self.cas_root_key,
                active_wal_vouchers,
                now,
            )
        })?;
        if vacate_local {
            self.vacate_and_remove_local_blob(&hex);
        }
        Ok(vacate_local)
    }

    /// Reconciles pre-v3 unattributed `cas_objects` rows into `cas_object_roots`
    /// using the host's exhaustive list of local workspace CAS roots.
    ///
    /// Only single-reference (`ref_count = 1`) legacy rows with zero existing
    /// `cas_object_roots` entries are eligible. A row is attributed only when
    /// `known_cas_roots` contains no invalid/symlink/unreadable roots, every
    /// DB-recorded witness workspace is verified conflict-free, exactly one
    /// local root holds a SHA-256-verified regular blob matching `byte_len`,
    /// and any `mutation_wal.before_sha256` rows agree on that exact root.
    /// Ambiguous, multi-ref, conflicting, missing, or corrupted rows remain
    /// unattributed fail-closed so user data is preserved.
    pub fn reconcile_unique_legacy_roots(
        store: &Arc<RuntimeStore>,
        known_cas_roots: &[PathBuf],
    ) -> Res<LegacyCasAttributionReport> {
        crate::cas_legacy_reconcile::reconcile_unique_legacy_roots(
            store,
            known_cas_roots,
        )
    }

    /// Two-phase GC: commits `SQLite` deletion first, then vacates and unlinks on disk under `cas_io_lock`.
    pub fn collect_garbage(&self, watermark: u64) -> Res<CasGcReport> {
        Self::collect_garbage_across_roots(
            &self.store,
            std::slice::from_ref(&self.cas_root),
            watermark,
        )
    }

    /// Two-phase multi-workspace GC: acquires `cas_io_lock` once, commits
    /// per-root and global `SQLite` deletions, and vacates/unlinks only
    /// reclaimed blobs per validated safe root.
    pub fn collect_garbage_across_roots(
        store: &Arc<RuntimeStore>,
        cas_roots: &[PathBuf],
        watermark: u64,
    ) -> Res<CasGcReport> {
        let safe_roots = dedupe_existing_safe_cas_roots(cas_roots);
        if safe_roots.is_empty() {
            return Ok(CasGcReport::default());
        }

        let _io_guard = store.lock_cas_io()?;
        let now = current_epoch_ms();
        let (root_unlinks, report) = store.with_short_write_tx(|tx| {
            let mut per_root_unlinks: Vec<(usize, String)> = Vec::new();
            let mut cleaned_pairs: HashSet<(usize, String)> = HashSet::new();
            let mut reclaimed_digests: HashSet<String> = HashSet::new();

            for (idx, (_, root_key)) in safe_roots.iter().enumerate() {
                for hex in select_unref_for_root(&tx.tx, root_key)? {
                    if sql_exec(
                        &tx.tx,
                        SQL_DEL_UNREF_ROOT,
                        params![&hex, root_key],
                    )? > 0
                    {
                        if cleaned_pairs.insert((idx, hex.clone())) {
                            per_root_unlinks.push((idx, hex.clone()));
                        }
                        reclaimed_digests.insert(hex);
                    }
                }
            }

            let (mut freed_reg, mut freed_rb) = (0_u64, 0_u64);
            for (hex, len, pinned) in select_unref_global(&tx.tx)? {
                if sql_exec(&tx.tx, SQL_DEL_UNREF_GLOBAL, params![&hex])? > 0 {
                    if pinned {
                        freed_rb = freed_rb.saturating_add(len);
                    } else {
                        freed_reg = freed_reg.saturating_add(len);
                    }
                    for idx in 0..safe_roots.len() {
                        if cleaned_pairs.insert((idx, hex.clone())) {
                            per_root_unlinks.push((idx, hex.clone()));
                        }
                    }
                    reclaimed_digests.insert(hex);
                }
            }
            if freed_reg > 0 {
                sql_exec(
                    &tx.tx,
                    SQL_DEC_REG,
                    params![to_db_u64(freed_reg), now],
                )?;
            }
            if freed_rb > 0 {
                sql_exec(
                    &tx.tx,
                    SQL_DEC_RB,
                    params![to_db_u64(freed_rb), now],
                )?;
            }
            let prot = usize::try_from(sql_i64(&tx.tx, SQL_PROT_CNT, [])?)
                .unwrap_or(0);
            let reg = from_db_u64(sql_i64(&tx.tx, SQL_REG_USED, [])?);
            let rep = CasGcReport {
                unreferenced_reclaimed: reclaimed_digests.len(),
                reclaimed_bytes: freed_reg.saturating_add(freed_rb),
                retained_protected_objects: prot,
                remaining_over_capacity_bytes: reg.saturating_sub(watermark),
            };
            Ok((per_root_unlinks, rep))
        })?;

        for (root_idx, hex) in &root_unlinks {
            if let Some((cas_root, _)) = safe_roots.get(*root_idx)
                && let Some(tmp) = vacate_cas_object(cas_root, hex)
            {
                let _ = remove_readonly_file(&tmp);
            }
        }
        Ok(report)
    }

    fn commit_staged(
        &self,
        staged: StagedBlob,
        kind: QuotaReservationKind,
    ) -> Res<CasObjectRecord> {
        self.commit_staged_with_tx(staged, kind, |_, _, _, _| Ok(()))
            .map(|(rec, ())| rec)
    }

    fn commit_staged_with_tx<T, F>(
        &self,
        staged: StagedBlob,
        kind: QuotaReservationKind,
        after_cas: F,
    ) -> Res<(CasObjectRecord, T)>
    where
        F: FnOnce(&mut ShortWriteTx<'_>, &CasObjectRecord, &str, i64) -> Res<T>,
    {
        let _io_guard = self.store.lock_cas_io().inspect_err(|_| {
            let _ = remove_readonly_file(&staged.temp_path);
        })?;
        let dst = self.object_path(&staged.digest);
        let publish_outcome =
            match publish_staged(&staged, &dst, &self.cas_root) {
                Ok(outcome) => outcome,
                Err(err) => {
                    let _ = remove_readonly_file(&staged.temp_path);
                    return Err(err);
                }
            };
        let (hex, now) = (staged.digest.to_hex(), current_epoch_ms());
        let want_pin = matches!(kind, QuotaReservationKind::RollbackPinned);
        let pin_inc = i64::from(want_pin);
        let tx_res = self.store.with_short_write_tx(|tx| {
            let rec = if let Some((len, refs, pin, created)) =
                query_quad(&tx.tx, &hex)?
            {
                let (was_pin, blen) = (pin != 0, from_db_u64(len));
                let (nref, npin) =
                    (refs.saturating_add(1), was_pin || want_pin);
                let promoted = want_pin && !was_pin;
                if promoted {
                    let k = QuotaReservationKind::RollbackPinned;
                    tx.reserve_quota_bytes(k, blen, now)?;
                    sql_exec(&tx.tx, SQL_DEC_REG, params![len.max(0), now])?;
                }
                let p = params![nref, i64::from(npin), &hex];
                sql_exec(&tx.tx, SQL_UP_PIN, p)?;
                sql_exec(
                    &tx.tx,
                    SQL_UPSERT_ROOT,
                    params![&hex, &self.cas_root_key, pin_inc, now],
                )?;
                CasObjectRecord {
                    digest: staged.digest,
                    byte_len: blen,
                    ref_count: from_db_u64(nref),
                    pinned_for_rollback: npin,
                    created_at_ms: created,
                }
            } else {
                tx.reserve_quota_bytes(kind, staged.byte_len, now)?;
                let b = to_db_u64(staged.byte_len);
                sql_exec(&tx.tx, SQL_INS_CAS, params![&hex, b, pin_inc, now])?;
                sql_exec(
                    &tx.tx,
                    SQL_UPSERT_ROOT,
                    params![&hex, &self.cas_root_key, pin_inc, now],
                )?;
                CasObjectRecord {
                    digest: staged.digest,
                    byte_len: staged.byte_len,
                    ref_count: 1,
                    pinned_for_rollback: want_pin,
                    created_at_ms: now,
                }
            };
            let extra = after_cas(tx, &rec, &self.cas_root_key, now)?;
            Ok((rec, extra))
        });
        match tx_res {
            Ok(pair) => Ok(pair),
            Err(err) => {
                if publish_outcome == PublishOutcome::Created {
                    // Created can also mean that we just restored a missing live blob.
                    if let Err(cleanup) = self.cleanup_failed_publish(&hex) {
                        tracing::warn!(%cleanup, "could not safely clean up failed CAS publish");
                    }
                }
                Err(err)
            }
        }
    }
    // Called under the CAS I/O lock after rollback. Only vacate/unlink when
    // every live reference is accounted for elsewhere, in one consistent snapshot.
    fn cleanup_failed_publish(&self, hex: &str) -> Res<()> {
        let conn = self.store.lock_conn()?;
        let unowned: bool = conn.query_row(
            "SELECT COALESCE((SELECT ref_count FROM cas_objects WHERE sha256 = ?1), 0)
                    = COALESCE(SUM(ref_count), 0)
                AND NOT EXISTS (SELECT 1 FROM cas_object_roots
                                WHERE sha256 = ?1 AND cas_root = ?2 AND ref_count > 0)
                AND NOT EXISTS (SELECT 1 FROM wal_rollback_pins
                                WHERE sha256 = ?1 AND cas_root = ?2)
             FROM cas_object_roots WHERE sha256 = ?1",
            params![hex, &self.cas_root_key],
            |row| row.get(0),
        ).map_err(StoreError::from_sqlite)?;
        drop(conn);
        if unowned {
            self.vacate_and_remove_local_blob(hex);
        }
        Ok(())
    }
}

fn query_quad(c: &Connection, hex: &str) -> Res<Option<Quad>> {
    c.query_row(SQL_GET_QUAD, params![hex], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })
    .optional()
    .map_err(StoreError::from_sqlite)
}

fn query_root_counts(
    c: &Connection,
    hex: &str,
    root_key: &str,
) -> Res<Option<(i64, i64)>> {
    c.query_row(SQL_GET_ROOT_COUNTS, params![hex, root_key], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .optional()
    .map_err(StoreError::from_sqlite)
}

fn query_roots_ref_sum(c: &Connection, hex: &str) -> Res<i64> {
    sql_i64(c, SQL_SUM_ROOT_REFS, params![hex])
}

fn validate_root_pin_decrement_preconditions(
    c: &Connection,
    hex: &str,
    root_key: &str,
    required_pins: i64,
) -> Res<(i64, i64, i64, i64, i64)> {
    let Some((len, global_refs, pin, _)) = query_quad(c, hex)? else {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: "cas_objects row missing during rollback pin release"
                .to_owned(),
        });
    };
    if len < 0 || pin == 0 || global_refs < 1 {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "invalid cas_objects state (len={len}, refs={global_refs}, pin={pin})"
            ),
        });
    }
    let Some((root_refs, root_pins)) = query_root_counts(c, hex, root_key)?
    else {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "cas_object_roots row missing for root '{root_key}'"
            ),
        });
    };
    if required_pins < 1 || root_pins < required_pins || root_refs < root_pins {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "invalid root pin counts for '{root_key}' (refs={root_refs}, pins={root_pins}, required={required_pins})"
            ),
        });
    }
    let attributed_before = query_roots_ref_sum(c, hex)?;
    let Some(unattributed) = global_refs.checked_sub(attributed_before) else {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "global ref_count {global_refs} underflows attributed root sum {attributed_before}"
            ),
        });
    };
    if unattributed < 0 {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "global ref_count {global_refs} is less than attributed root sum {attributed_before}"
            ),
        });
    }
    Ok((len, global_refs, root_refs, root_pins, unattributed))
}

fn decrement_root_rollback_pin_in_tx(
    c: &Connection,
    hex: &str,
    root_key: &str,
    min_remaining_pins: i64,
    now: i64,
) -> Res<bool> {
    let required_pins = min_remaining_pins.checked_add(1).ok_or_else(|| {
        StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: "rollback voucher floor overflow".to_owned(),
        }
    })?;
    let (len, global_refs, root_refs, root_pins, unattributed) =
        validate_root_pin_decrement_preconditions(
            c,
            hex,
            root_key,
            required_pins,
        )?;
    let next_root_refs = root_refs - 1;
    let next_root_pins = root_pins - 1;
    let next_global = global_refs - 1;

    if next_root_refs == 0 && unattributed == 0 {
        if min_remaining_pins != 0 {
            return Err(StoreError::CasIntegrityFailed {
                digest: hex.to_owned(),
                reason: format!(
                    "cannot vacate root '{root_key}' while {min_remaining_pins} WAL vouchers remain"
                ),
            });
        }
        let del_root = sql_exec(c, SQL_DEL_ROOT, params![hex, root_key])?;
        if del_root != 1 {
            return Err(StoreError::CasIntegrityFailed {
                digest: hex.to_owned(),
                reason: format!(
                    "expected 1 cas_object_roots deletion for '{root_key}', got {del_root}"
                ),
            });
        }
        settle_vacated_rollback_row(c, hex, len, next_global, now)?;
        return Ok(true);
    }

    let upd_root = sql_exec(
        c,
        SQL_SET_ROOT_COUNTS,
        params![next_root_refs, next_root_pins, now, hex, root_key],
    )?;
    let upd_cas = sql_exec(c, SQL_SET_REF, params![next_global, hex])?;
    if upd_root != 1 || upd_cas != 1 {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "expected single-row count updates (root={upd_root}, cas={upd_cas})"
            ),
        });
    }
    if next_root_pins == 0 {
        maybe_demote_unpinned_object_in_tx(
            c,
            hex,
            len,
            next_global,
            unattributed,
            now,
        )?;
    }
    Ok(false)
}

fn settle_vacated_rollback_row(
    c: &Connection,
    hex: &str,
    len: i64,
    next_global: i64,
    now: i64,
) -> Res<()> {
    let remaining_roots = sql_i64(c, SQL_COUNT_ROOTS, params![hex])?;
    if next_global == 0 && remaining_roots == 0 {
        let used_rb = sql_i64(c, SQL_GET_RB_USED, [])?;
        if used_rb < len {
            return Err(StoreError::CasIntegrityFailed {
                digest: hex.to_owned(),
                reason: format!(
                    "used_rollback_bytes ({used_rb}) underflows object byte_len ({len})"
                ),
            });
        }
        let del_cas = sql_exec(c, SQL_DEL_CAS, params![hex])?;
        if del_cas != 1 {
            return Err(StoreError::CasIntegrityFailed {
                digest: hex.to_owned(),
                reason: format!(
                    "expected 1 cas_objects deletion, got {del_cas}"
                ),
            });
        }
        let next_rb = used_rb - len;
        let upd_quota = sql_exec(c, SQL_SET_RB, params![next_rb, now])?;
        if upd_quota != 1 {
            return Err(StoreError::CasIntegrityFailed {
                digest: hex.to_owned(),
                reason: format!(
                    "expected 1 quota_ledger update, got {upd_quota}"
                ),
            });
        }
    } else {
        let upd_cas = sql_exec(c, SQL_SET_REF, params![next_global, hex])?;
        if upd_cas != 1 {
            return Err(StoreError::CasIntegrityFailed {
                digest: hex.to_owned(),
                reason: format!(
                    "expected 1 cas_objects ref_count update, got {upd_cas}"
                ),
            });
        }
        // Caller verified `unattributed == 0` before vacating the root row.
        maybe_demote_unpinned_object_in_tx(c, hex, len, next_global, 0, now)?;
    }
    Ok(())
}

/// Demotes a promoted `cas_objects` row back from `pinned_for_rollback = 1` to
/// regular quota once zero rollback pins remain anywhere (and zero unattributed
/// pre-v4 legacy refs exist), provided regular budget can absorb `len` bytes.
fn maybe_demote_unpinned_object_in_tx(
    c: &Connection,
    hex: &str,
    len: i64,
    next_global: i64,
    unattributed: i64,
    now: i64,
) -> Res<()> {
    if unattributed != 0 || next_global <= 0 {
        return Ok(());
    }
    let remaining_pins = sql_i64(c, SQL_SUM_ROOT_PINS, params![hex])?;
    if remaining_pins != 0 {
        return Ok(());
    }
    let (total_limit, rb_reserve, used_reg, used_rb): (i64, i64, i64, i64) = c
        .query_row(SQL_GET_QUOTA, [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(StoreError::from_sqlite)?;
    if used_rb < len {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "used_rollback_bytes ({used_rb}) underflows demoted object byte_len ({len})"
            ),
        });
    }
    let regular_limit = total_limit.saturating_sub(rb_reserve);
    let Some(next_reg) = used_reg.checked_add(len) else {
        return Ok(());
    };
    if next_reg > regular_limit {
        return Ok(());
    }
    let next_rb = used_rb - len;
    let upd_cas = sql_exec(c, SQL_DEMOTE_CAS_PIN, params![hex])?;
    let upd_quota =
        sql_exec(c, SQL_SET_QUOTA_SPLIT, params![next_reg, next_rb, now])?;
    if upd_cas != 1 || upd_quota != 1 {
        return Err(StoreError::CasIntegrityFailed {
            digest: hex.to_owned(),
            reason: format!(
                "expected single-row demotion updates (cas={upd_cas}, quota={upd_quota})"
            ),
        });
    }
    Ok(())
}

fn select_unref_for_root(c: &Connection, root_key: &str) -> Res<Vec<String>> {
    let mut stmt = c
        .prepare(SQL_UNREF_FOR_ROOT)
        .map_err(StoreError::from_sqlite)?;
    let rows = stmt
        .query_map(params![root_key], |r| r.get::<_, String>(0))
        .map_err(StoreError::from_sqlite)?;
    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(StoreError::from_sqlite)?);
    }
    Ok(out)
}

fn select_unref_global(c: &Connection) -> Res<Vec<(String, u64, bool)>> {
    let mut stmt = c
        .prepare(SQL_UNREF_GLOBAL)
        .map_err(StoreError::from_sqlite)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(StoreError::from_sqlite)?;
    let mut out = Vec::new();
    for item in rows {
        let (hex, len, pin) = item.map_err(StoreError::from_sqlite)?;
        out.push((hex, from_db_u64(len), pin != 0));
    }
    Ok(out)
}

fn decode_cas_row(
    r: (String, i64, i64, i64, i64),
) -> StoreResult<CasObjectRecord> {
    Ok(CasObjectRecord {
        digest: ContentDigest::from_hex(&r.0)?,
        byte_len: from_db_u64(r.1),
        ref_count: from_db_u64(r.2),
        pinned_for_rollback: r.3 != 0,
        created_at_ms: r.4,
    })
}

fn read_root_tuple(r: &Row<'_>) -> rusqlite::Result<RootRowTuple> {
    Ok((
        r.get::<_, String>(0)?,
        r.get::<_, String>(1)?,
        r.get::<_, i64>(2)?,
        r.get::<_, i64>(3)?,
        r.get::<_, i64>(4)?,
        r.get::<_, i64>(5)?,
    ))
}

fn decode_root_row(r: RootRowTuple) -> StoreResult<CasObjectRootRecord> {
    Ok(CasObjectRootRecord {
        digest: ContentDigest::from_hex(&r.0)?,
        cas_root: r.1,
        ref_count: from_db_u64(r.2),
        rollback_pin_count: from_db_u64(r.3),
        created_at_ms: r.4,
        updated_at_ms: r.5,
    })
}
