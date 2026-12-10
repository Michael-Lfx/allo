//! Immutable SHA-256 content-addressed backup store and atomic quota ledger.
//!
//! Stores read-only snapshots under `.flowy/cas/<sha256>` without ever hard-linking
//! mutable source files. All streaming I/O, hashing, and GC unlinks run outside
//! `SQLite` short write transactions, keeping `rollback_reserve_bytes` isolated.

use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::{Connection, OptionalExtension, params};

use crate::ids::ContentDigest;
#[cfg(unix)]
use crate::local_file_io::sync_dir_if_unix;
use crate::local_file_io::{
    copy_stream_with_sha256, create_private_tmp_file, current_epoch_ms,
    ensure_no_reparse_ancestors, from_db_u64, open_regular_reader,
    probe_symlink_metadata, remove_readonly_file, sql_exec, sql_i64,
    stream_hash_regular_file, to_db_u64,
};
use crate::sqlite_runtime::{QuotaReservationKind, RuntimeStore};
use crate::store_error::{StoreError, StoreResult};

type Res<T> = StoreResult<T>;
type Quad = (i64, i64, i64, i64);

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

const SQL_GET_CAS: &str = "SELECT sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms FROM cas_objects WHERE sha256 = ?1";
const SQL_GET_QUAD: &str = "SELECT byte_len, ref_count, pinned_for_rollback, created_at_ms FROM cas_objects WHERE sha256 = ?1";
const SQL_GET_QUOTA: &str = "SELECT total_limit_bytes, rollback_reserve_bytes, used_regular_bytes, used_rollback_bytes FROM quota_ledger WHERE ledger_id = 1";
const SQL_UNREF: &str = "SELECT sha256, byte_len, pinned_for_rollback FROM cas_objects WHERE ref_count = 0 ORDER BY created_at_ms ASC, sha256 ASC";
const SQL_SET_REF: &str =
    "UPDATE cas_objects SET ref_count = ?1 WHERE sha256 = ?2";
const SQL_DEC_REF: &str = "UPDATE cas_objects SET ref_count = MAX(0, ref_count - 1) WHERE sha256 = ?1";
const SQL_UNPROMOTE: &str = "UPDATE cas_objects SET ref_count = MAX(0, ref_count - 1), pinned_for_rollback = 0 WHERE sha256 = ?1";
const SQL_DEL_CAS: &str = "DELETE FROM cas_objects WHERE sha256 = ?1";
const SQL_DEL_UNREF: &str =
    "DELETE FROM cas_objects WHERE sha256 = ?1 AND ref_count = 0";
const SQL_DEL_ONE: &str =
    "DELETE FROM cas_objects WHERE sha256 = ?1 AND ref_count <= 1";
const SQL_PROT_CNT: &str =
    "SELECT COUNT(*) FROM cas_objects WHERE ref_count > 0";
const SQL_REG_USED: &str =
    "SELECT used_regular_bytes FROM quota_ledger WHERE ledger_id = 1";
const SQL_UP_PIN: &str = "UPDATE cas_objects SET ref_count = ?1, pinned_for_rollback = ?2 WHERE sha256 = ?3";
const SQL_INS_CAS: &str = "INSERT INTO cas_objects (sha256, byte_len, ref_count, pinned_for_rollback, created_at_ms) VALUES (?1, ?2, 1, ?3, ?4)";
const SQL_DEC_REG: &str = "UPDATE quota_ledger SET used_regular_bytes = MAX(0, used_regular_bytes - ?1), updated_at_ms = ?2 WHERE ledger_id = 1";
const SQL_INC_REG: &str = "UPDATE quota_ledger SET used_regular_bytes = used_regular_bytes + ?1, updated_at_ms = ?2 WHERE ledger_id = 1";
const SQL_DEC_RB: &str = "UPDATE quota_ledger SET used_rollback_bytes = MAX(0, used_rollback_bytes - ?1), updated_at_ms = ?2 WHERE ledger_id = 1";

/// Metadata row stored in `cas_objects` for one immutable snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CasObjectRecord {
    pub digest: ContentDigest,
    pub byte_len: u64,
    pub ref_count: u64,
    pub pinned_for_rollback: bool,
    pub created_at_ms: i64,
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
    store: Arc<RuntimeStore>,
}

impl CasStore {
    pub fn open(cas_root: PathBuf, store: Arc<RuntimeStore>) -> Res<Self> {
        ensure_no_symlink_components(&cas_root)?;
        fs::create_dir_all(&cas_root)?;
        ensure_no_symlink_components(&cas_root)?;
        Ok(Self { cas_root, store })
    }

    pub fn for_workspace(root: &Path, store: Arc<RuntimeStore>) -> Res<Self> {
        ensure_no_symlink_components(root)?;
        Self::open(root.join(".flowy").join("cas"), store)
    }

    pub const fn runtime_store(&self) -> &Arc<RuntimeStore> {
        &self.store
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
        ensure_no_symlink_components(src)?;
        ensure_no_reparse_ancestors(src)?;
        let staged = stage_stream(&self.cas_root, open_regular_reader(src)?)?;
        self.commit_staged(staged, kind)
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

    /// Decrements `ref_count` without blocking on disk unlink (reclaimed in GC).
    pub fn release_ref(&self, digest: &ContentDigest) -> Res<u64> {
        let hex = digest.to_hex();
        self.store.with_short_write_tx(|tx| {
            let Some((_, refs, _, _)) = query_quad(&tx.tx, &hex)? else {
                return Ok(0);
            };
            let next = refs.saturating_sub(1).max(0);
            sql_exec(&tx.tx, SQL_SET_REF, params![next, &hex])?;
            Ok(from_db_u64(next))
        })
    }

    /// Releases a rollback pin; atomically vacates CAS slot inside tx and unlinks outside locks.
    pub fn release_rollback_pin(&self, digest: &ContentDigest) -> Res<bool> {
        let (hex, now) = (digest.to_hex(), current_epoch_ms());
        let (reclaimed, vacated) = self.store.with_short_write_tx(|tx| {
            let Some((len, refs, pin, _)) = query_quad(&tx.tx, &hex)? else {
                return Ok((false, None));
            };
            let next = refs.saturating_sub(1).max(0);
            if pin != 0 && next == 0 {
                sql_exec(&tx.tx, SQL_DEL_CAS, params![&hex])?;
                sql_exec(&tx.tx, SQL_DEC_RB, params![len.max(0), now])?;
                let tmp = vacate_cas_object(&self.cas_root, &hex);
                return Ok((true, tmp));
            }
            sql_exec(&tx.tx, SQL_SET_REF, params![next, &hex])?;
            Ok((false, None))
        })?;
        if let Some(tmp) = vacated {
            let _ = remove_readonly_file(&tmp);
        }
        Ok(reclaimed)
    }

    /// Two-phase GC: ref-count valve first (vacated inside tx, unlinked outside), then capacity.
    pub fn collect_garbage(&self, watermark: u64) -> Res<CasGcReport> {
        let now = current_epoch_ms();
        let (vacated_paths, report) = self.store.with_short_write_tx(|tx| {
            let mut vacated = Vec::new();
            let (mut count, mut freed_reg, mut freed_rb) =
                (0_usize, 0_u64, 0_u64);
            for (hex, len, pinned) in select_unref(&tx.tx)? {
                if sql_exec(&tx.tx, SQL_DEL_UNREF, params![&hex])? > 0 {
                    count += 1;
                    if pinned {
                        freed_rb = freed_rb.saturating_add(len);
                    } else {
                        freed_reg = freed_reg.saturating_add(len);
                    }
                    if let Some(tmp) = vacate_cas_object(&self.cas_root, &hex) {
                        vacated.push(tmp);
                    }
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
                unreferenced_reclaimed: count,
                reclaimed_bytes: freed_reg.saturating_add(freed_rb),
                retained_protected_objects: prot,
                remaining_over_capacity_bytes: reg.saturating_sub(watermark),
            };
            Ok((vacated, rep))
        })?;
        for tmp in &vacated_paths {
            let _ = remove_readonly_file(tmp);
        }
        Ok(report)
    }

    fn commit_staged(
        &self,
        staged: StagedBlob,
        kind: QuotaReservationKind,
    ) -> Res<CasObjectRecord> {
        let (hex, now) = (staged.digest.to_hex(), current_epoch_ms());
        let want_pin = matches!(kind, QuotaReservationKind::RollbackPinned);
        let tx_res = self.store.with_short_write_tx(|tx| {
            if let Some((len, refs, pin, created)) = query_quad(&tx.tx, &hex)? {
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
                return Ok((
                    false,
                    promoted,
                    CasObjectRecord {
                        digest: staged.digest,
                        byte_len: blen,
                        ref_count: from_db_u64(nref),
                        pinned_for_rollback: npin,
                        created_at_ms: created,
                    },
                ));
            }
            tx.reserve_quota_bytes(kind, staged.byte_len, now)?;
            let (b, p) = (to_db_u64(staged.byte_len), i64::from(want_pin));
            sql_exec(&tx.tx, SQL_INS_CAS, params![&hex, b, p, now])?;
            Ok((
                true,
                false,
                CasObjectRecord {
                    digest: staged.digest,
                    byte_len: staged.byte_len,
                    ref_count: 1,
                    pinned_for_rollback: want_pin,
                    created_at_ms: now,
                },
            ))
        });
        let (inserted, promoted, rec) = match tx_res {
            Ok(triple) => triple,
            Err(err) => {
                let _ = remove_readonly_file(&staged.temp_path);
                return Err(err);
            }
        };
        let dst = self.object_path(&staged.digest);
        if let Err(io_err) =
            publish_staged(&staged.temp_path, &dst, &self.cas_root)
        {
            let _ = remove_readonly_file(&staged.temp_path);
            let db_len = to_db_u64(rec.byte_len);
            let _ = self.store.with_short_write_tx(|tx| {
                if inserted {
                    let sql = if want_pin { SQL_DEC_RB } else { SQL_DEC_REG };
                    if sql_exec(&tx.tx, SQL_DEL_ONE, params![&hex])? > 0 {
                        sql_exec(&tx.tx, sql, params![db_len, now])?;
                    }
                } else if promoted {
                    sql_exec(&tx.tx, SQL_UNPROMOTE, params![&hex])?;
                    sql_exec(&tx.tx, SQL_DEC_RB, params![db_len, now])?;
                    sql_exec(&tx.tx, SQL_INC_REG, params![db_len, now])?;
                } else {
                    sql_exec(&tx.tx, SQL_DEC_REF, params![&hex])?;
                }
                Ok(())
            });
            return Err(StoreError::Io(io_err));
        }
        Ok(rec)
    }
}

struct StagedBlob {
    temp_path: PathBuf,
    digest: ContentDigest,
    byte_len: u64,
}

fn vacate_cas_object(cas_root: &Path, hex: &str) -> Option<PathBuf> {
    let src = cas_root.join(hex);
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cas_root.join(format!(".gc.{}.{seq}.tmp", std::process::id()));
    match fs::rename(&src, &tmp) {
        Ok(()) => Some(tmp),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(_) => Some(src),
    }
}

fn query_quad(c: &Connection, hex: &str) -> Res<Option<Quad>> {
    c.query_row(SQL_GET_QUAD, params![hex], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    })
    .optional()
    .map_err(StoreError::from_sqlite)
}

fn select_unref(c: &Connection) -> Res<Vec<(String, u64, bool)>> {
    let mut stmt = c.prepare(SQL_UNREF).map_err(StoreError::from_sqlite)?;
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

fn stage_stream(cas_root: &Path, mut r: impl Read) -> Res<StagedBlob> {
    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cas_root.join(format!(".stage.{}.{seq}.tmp", std::process::id()));
    let res = (|| -> io::Result<StagedBlob> {
        let mut w = create_private_tmp_file(&tmp)?;
        let (digest, byte_len) = copy_stream_with_sha256(&mut r, Some(&mut w))?;
        drop(r);
        w.sync_all()?;
        drop(w);
        let mut perms = fs::metadata(&tmp)?.permissions();
        perms.set_readonly(true);
        fs::set_permissions(&tmp, perms)?;
        Ok(StagedBlob {
            temp_path: tmp.clone(),
            digest,
            byte_len,
        })
    })();
    if res.is_err() {
        let _ = remove_readonly_file(&tmp);
    }
    res.map_err(StoreError::Io)
}

fn publish_staged(staged: &Path, dst: &Path, root: &Path) -> io::Result<()> {
    if probe_symlink_metadata(dst)?.is_some() {
        let _ = remove_readonly_file(staged);
        return Ok(());
    }
    match fs::rename(staged, dst) {
        Ok(()) => {
            #[cfg(unix)]
            sync_dir_if_unix(root)?;
            #[cfg(not(unix))]
            let _ = root;
            Ok(())
        }
        Err(_) if probe_symlink_metadata(dst)?.is_some() => {
            let _ = remove_readonly_file(staged);
            Ok(())
        }
        Err(e) => Err(e),
    }
}
