//! Crash-resumable 5-step rollback executor backed by `rollback_plans` and `mutation_wal`.
//!
//! Host-only undo surface invoked exclusively by explicit user commands; never
//! registered as a model-callable tool. Steps: (1) plan WAL -> (2) fast-check,
//! hard-link capability probe & stage immutable CAS to same-dir `.flw.rb.*` ->
//! (3) persist durable rollback journal & atomically detach target via same-dir
//! quarantine `rename` -> (4) verify quarantined bytes and commit via
//! non-clobbering `hard_link` (or create independent conflict snapshot on
//! mismatch) -> (5) mark `rolled_back`, advance plan & remove journal.

use std::io;
use std::path::{Path, PathBuf};

use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::{Connection, OptionalExtension, Params, params};
use thiserror::Error;
use uuid::Uuid;

use crate::cas_blob_io::{
    CasDirProbe, canonical_cas_root_key, find_innermost_cas_dir,
    probe_existing_safe_workspace_cas_dir, same_physical_dir,
    validate_cas_root_path,
};
use crate::cas_store::CasStore;
use crate::ids::{ContentDigest, TaskId, VolumeFileId, WalSeq};
use crate::local_file_io::{
    current_epoch_ms, ensure_no_reparse_ancestors, from_db_u64,
    is_unsafe_link_metadata, probe_regular_file_identity,
    probe_symlink_metadata, sql_exec, stream_hash_regular_file_with_identity,
    to_db_u64, validate_absolute_lexical_path,
};
use crate::rollback_quarantine;
use crate::schema::CURRENT_SCHEMA_VERSION;
use crate::sqlite_runtime::{
    MutationWalEntry, QuotaReservationKind, RuntimeStore, TaskResourceKind,
    WalIntentState as W, WriterExclusiveGuard, WriterSharedGuard,
};
use crate::store_error::{StoreError, StoreResult};

use RollbackError as E;
use RollbackPlanState as S;
use RollbackStepOutcome as O;

type RbRes<T> = Result<T, RollbackError>;
type Digest = ContentDigest;
type Plan = RollbackPlanRecord;

fn db_err(e: rusqlite::Error) -> StoreError {
    StoreError::from_sqlite(e)
}

const SQL_GET: &str = "SELECT plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms FROM rollback_plans WHERE plan_id = ?1";
const SQL_OPEN: &str = "SELECT plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms FROM rollback_plans WHERE state IN ('planned', 'in_progress') ORDER BY updated_at_ms ASC, plan_id ASC";
pub(crate) const SQL_ACT: &str = "SELECT plan_id FROM rollback_plans WHERE task_id = ?1 AND state IN ('planned', 'in_progress') LIMIT 1";
const SQL_INS: &str = "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)";
const SQL_WAL: &str = "UPDATE mutation_wal SET intent_state = ?1, after_sha256 = ?2 WHERE task_id = ?3 AND wal_seq = ?4 AND intent_state = ?5";
pub(crate) const SQL_ABORT_WAL: &str = "UPDATE mutation_wal SET intent_state = ?1 WHERE task_id = ?2 AND wal_seq = ?3 AND intent_state = ?4";
const SQL_RB_COND: &str = "UPDATE mutation_wal SET intent_state = ?1 WHERE task_id = ?2 AND wal_seq = ?3 AND intent_state = ?4";
const SQL_ST: &str = "UPDATE rollback_plans SET current_wal_seq = ?1, state = ?2, last_error = ?3, updated_at_ms = ?4 WHERE plan_id = ?5";
const SQL_ST_COND: &str = "UPDATE rollback_plans SET current_wal_seq = ?1, state = ?2, last_error = ?3, updated_at_ms = ?4 WHERE plan_id = ?5 AND state = ?6 AND current_wal_seq = ?7";
const SQL_ST_IN_PROG: &str = "UPDATE rollback_plans SET current_wal_seq = ?1, state = ?2, last_error = ?3, updated_at_ms = ?4 WHERE plan_id = ?5 AND state = 'in_progress' AND current_wal_seq = ?6";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RollbackPlanState {
    Planned,
    InProgress,
    Completed,
    Failed,
}

impl RollbackPlanState {
    const fn as_db_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "planned" => Ok(Self::Planned),
            "in_progress" => Ok(Self::InProgress),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            other => Err(StoreError::InvalidIdentifier {
                kind: "RollbackPlanState",
                reason: format!("unknown state '{other}'"),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackPlanRecord {
    pub plan_id: String,
    pub task_id: TaskId,
    pub target_wal_seq: WalSeq,
    pub current_wal_seq: WalSeq,
    pub state: RollbackPlanState,
    pub last_error: Option<String>,
    pub updated_at_ms: i64,
}

/// Non-destructive backup copy created before an explicit conflict-preserving
/// rollback overwrites or removes an externally edited or unverified target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedConflictCopy {
    pub wal_seq: WalSeq,
    pub target_path: PathBuf,
    pub copy_path: PathBuf,
    pub observed_sha256: ContentDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConflictMode {
    FailClosed,
    PreserveCurrentCopy,
}

pub(crate) struct StepApplyOutcome {
    pub(crate) disk_mutated: bool,
    pub(crate) preserved_copy: Option<PreservedConflictCopy>,
}

impl StepApplyOutcome {
    pub(crate) const fn no_op() -> Self {
        Self {
            disk_mutated: false,
            preserved_copy: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RollbackStepOutcome {
    Stepped {
        plan: RollbackPlanRecord,
        wal_seq: WalSeq,
        target_path: PathBuf,
        disk_mutated: bool,
        preserved_copy: Option<PreservedConflictCopy>,
    },
    AlreadyCompleted(RollbackPlanRecord),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackReport {
    pub plan: RollbackPlanRecord,
    pub steps_executed: usize,
    pub files_mutated: usize,
    pub preserved_copies: Vec<PreservedConflictCopy>,
}

/// Summary of resuming incomplete rollback plans for a workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RollbackResumeReport {
    /// Plans that ran to [`RollbackPlanState::Completed`].
    pub completed: Vec<RollbackReport>,
    /// Tasks whose workspace-owned plan failed mid-resume (possibly after
    /// rolling back one or more earlier WAL steps).
    pub failed_task_ids: Vec<TaskId>,
}

impl RollbackResumeReport {
    /// Iterates every task touched by a completed or failed rollback plan in
    /// this workspace so callers can synchronize verification report freshness.
    pub fn affected_task_ids(&self) -> impl Iterator<Item = &TaskId> {
        self.completed
            .iter()
            .map(|report| &report.plan.task_id)
            .chain(self.failed_task_ids.iter())
    }
}

#[derive(Debug, Error)]
pub enum RollbackError {
    #[error("rollback plan not found: {0}")]
    PlanNotFound(String),
    #[error("active rollback plan exists for {0}: {1}")]
    ActivePlanExists(String, String),
    #[error("invalid rollback target {1} for {0} (latest {2})")]
    InvalidTargetSeq(String, u64, u64),
    #[error("rollback plan {0} failed: {1}")]
    PlanFailed(String, String),
    #[error("target '{path}' modified (expected {expected}, got {observed})")]
    TargetModifiedExternally {
        path: PathBuf,
        expected: String,
        observed: String,
    },
    #[error(
        "prepared WAL entry ({task_id}, seq {wal_seq}) for '{path}' has no verified post-write digest (observed {observed}); refusing to overwrite or delete without conflict-preserving recovery"
    )]
    PreparedContentUnverified {
        task_id: String,
        wal_seq: u64,
        path: PathBuf,
        observed: String,
    },
    #[error("missing WAL entry for {0} seq {1}")]
    MissingWalEntry(String, u64),
    #[error("CAS object missing for digest {0}")]
    MissingCasObject(ContentDigest),
    #[error("CAS integrity failed for {0}: got {1}")]
    CasIntegrityFailed(ContentDigest, ContentDigest),
    #[error("unsafe rollback path '{0}': {1}")]
    UnsafeTargetPath(PathBuf, String),
    #[error("WAL entry ({0}, seq {1}) is not prepared")]
    MutationNotPrepared(String, u64),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("rollback I/O error: {0}")]
    Io(#[from] io::Error),
}

enum StepPrep {
    Active(Plan),
    Done(Plan),
}

enum PlanOwnership {
    OtherRoot,
    OwnedValid,
    OwnedDamaged(RollbackError),
}

/// RAII guard holding the Level-1 shared `<db>-writer.lock` across
/// `record_prepared_mutation -> disk write -> commit/abort`.
///
/// Automatically releases the shared OS writer lock on `commit`, `abort`, or
/// panic unwind, ensuring compliant v5 writes are never falsely auto-aborted
/// while live and immediately become recoverable after an unmutated crash.
#[derive(Debug)]
pub struct PreparedMutationGuard {
    executor: RollbackExecutor,
    entry: MutationWalEntry,
    _writer_guard: WriterSharedGuard,
}

impl PreparedMutationGuard {
    /// Returns the persisted `Prepared` [`MutationWalEntry`] bound to this guard.
    pub const fn entry(&self) -> &MutationWalEntry {
        &self.entry
    }

    /// Commits `after` into `mutation_wal` while holding the shared writer lock,
    /// then releases the guard.
    pub fn commit(self, after: Digest) -> RbRes<()> {
        self.executor.commit_mutation_locked(
            &self.entry.task_id,
            self.entry.wal_seq,
            after,
        )
    }

    /// Safely aborts this unmutated `Prepared` WAL entry while holding the
    /// shared writer lock, then releases the guard.
    pub fn abort(self) -> RbRes<()> {
        self.executor.abort_prepared_mutation_locked(
            &self.entry.task_id,
            self.entry.wal_seq,
        )
    }
}

/// Host-only crash-resumable rollback executor paired with [`CasStore`].
#[derive(Clone, Debug)]
pub struct RollbackExecutor {
    cas: CasStore,
}

impl RollbackExecutor {
    pub const fn new(cas: CasStore) -> Self {
        Self { cas }
    }

    pub(crate) fn store(&self) -> &RuntimeStore {
        self.cas.runtime_store()
    }

    pub(crate) const fn cas(&self) -> &CasStore {
        &self.cas
    }

    /// Acquires the Level-1 shared `<db>-writer.lock`, atomically snapshots
    /// existing bytes into `rollback_reserve_bytes`, appends a `Prepared` WAL
    /// row, and stamps `writer_protocol = 5` on its rollback pin voucher.
    pub fn begin_prepared_mutation(
        &self,
        tid: &TaskId,
        target: &Path,
        volume_file_id: Option<VolumeFileId>,
    ) -> RbRes<PreparedMutationGuard> {
        let writer_guard = self.store().lock_writer_shared()?;
        let entry = self.record_prepared_mutation_with_protocol(
            tid,
            target,
            volume_file_id,
            CURRENT_SCHEMA_VERSION,
        )?;
        Ok(PreparedMutationGuard {
            executor: self.clone(),
            entry,
            _writer_guard: writer_guard,
        })
    }

    /// Atomically snapshots existing bytes into `rollback_reserve_bytes`,
    /// appends a `Prepared` WAL row, and binds a per-WAL rollback pin voucher.
    ///
    /// Enforces the same workspace/CAS ownership boundary and active-plan
    /// (`SQL_ACT`) serialization BEFORE mutating disk or charging quota.
    /// Stamps legacy `writer_protocol = 4` because the caller did not supply a
    /// long-lived [`WriterSharedGuard`]; use [`Self::begin_prepared_mutation`]
    /// for boot-recoverable v5 writes.
    pub fn record_prepared_mutation(
        &self,
        tid: &TaskId,
        target: &Path,
        volume_file_id: Option<VolumeFileId>,
    ) -> RbRes<MutationWalEntry> {
        let _writer_guard = self.store().lock_writer_shared()?;
        self.record_prepared_mutation_with_protocol(
            tid,
            target,
            volume_file_id,
            4,
        )
    }

    fn record_prepared_mutation_with_protocol(
        &self,
        tid: &TaskId,
        target: &Path,
        volume_file_id: Option<VolumeFileId>,
        writer_protocol: u32,
    ) -> RbRes<MutationWalEntry> {
        validate_target_path(target)?;
        let target_path = target.to_string_lossy().into_owned();
        for _ in 0..2 {
            let exists_before_lock = probe_symlink_metadata(target)?.is_some();
            self.verify_target_owned_for_prepare(target, exists_before_lock)?;
            if let Some(active_id) = self.find_active_plan_id(tid)? {
                return Err(E::ActivePlanExists(
                    tid.as_str().into(),
                    active_id,
                ));
            }
            let pre_entries = self.store().list_mutation_wal(tid)?;
            if let Some(jseq) =
                rollback_quarantine::find_live_step_journal_for_seqs(
                    self.cas.cas_root_path(),
                    tid,
                    unsettled_wal_seqs(&pre_entries),
                )?
            {
                return Err(live_step_journal_err(tid, jseq, None));
            }
            if exists_before_lock {
                let mut active_plan_hit: Option<String> = None;
                let res = self.cas.commit_file_backup_with_tx(
                    target,
                    QuotaReservationKind::RollbackPinned,
                    |tx, rec, cas_root_key, now, handle_vid| {
                        let active: Option<String> = tx
                            .tx
                            .query_row(SQL_ACT, params![tid.as_str()], |r| {
                                r.get(0)
                            })
                            .optional()
                            .map_err(db_err)?;
                        if let Some(plan_id) = active {
                            active_plan_hit = Some(plan_id);
                            return Err(StoreError::WalSequenceConflict {
                                task_id: tid.as_str().to_owned(),
                                expected_next: 0,
                                got: 0,
                            });
                        }
                        let unsettled =
                            list_unsettled_wal_seqs_in_tx(&tx.tx, tid)?;
                        if let Some(jseq) =
                            rollback_quarantine::find_live_step_journal_for_seqs(
                                self.cas.cas_root_path(),
                                tid,
                                unsettled,
                            )
                            .map_err(|err| StoreError::CasIntegrityFailed {
                                digest: rec.digest.to_hex(),
                                reason: err.to_string(),
                            })?
                        {
                            return Err(StoreError::CasIntegrityFailed {
                                digest: rec.digest.to_hex(),
                                reason: format!(
                                    "pending rollback quarantine journal exists for ({}, seq {}); resume rollback recovery first",
                                    tid.as_str(),
                                    jseq.as_u64()
                                ),
                            });
                        }
                        let latest = tx.latest_wal_seq(tid)?;
                        let entry = MutationWalEntry {
                            task_id: tid.clone(),
                            wal_seq: latest.next_for_task(tid)?,
                            target_path: target_path.clone(),
                            before_sha256: Some(rec.digest),
                            after_sha256: None,
                            intent_state: W::Prepared,
                            volume_file_id: volume_file_id.or(Some(handle_vid)),
                            recorded_at_ms: now,
                        };
                        tx.append_mutation_wal_with_protocol(
                            &entry,
                            writer_protocol,
                        )?;
                        CasStore::insert_wal_rollback_pin_in_tx(
                            tx,
                            tid,
                            entry.wal_seq,
                            &rec.digest.to_hex(),
                            cas_root_key,
                            now,
                            writer_protocol,
                        )?;
                        Ok(entry)
                    },
                );
                if let Some(plan_id) = active_plan_hit {
                    return Err(E::ActivePlanExists(
                        tid.as_str().into(),
                        plan_id,
                    ));
                }
                let (_, entry) = res?;
                return Ok(entry);
            }

            let io_guard = self.store().lock_cas_io()?;
            if probe_symlink_metadata(target)?.is_some() {
                drop(io_guard);
                continue;
            }
            self.verify_target_owned_for_prepare(target, false)?;
            let now = current_epoch_ms();
            return self.store().with_short_write_tx(|tx| {
                let active: Option<String> = tx
                    .tx
                    .query_row(SQL_ACT, params![tid.as_str()], |r| r.get(0))
                    .optional()
                    .map_err(db_err)?;
                if let Some(ex) = active {
                    return Ok(Err(E::ActivePlanExists(
                        tid.as_str().into(),
                        ex,
                    )));
                }
                let unsettled = list_unsettled_wal_seqs_in_tx(&tx.tx, tid)?;
                if let Some(jseq) =
                    rollback_quarantine::find_live_step_journal_for_seqs(
                        self.cas.cas_root_path(),
                        tid,
                        unsettled,
                    )
                    .map_err(|err| {
                        StoreError::CasIntegrityFailed {
                            digest: "none".to_owned(),
                            reason: err.to_string(),
                        }
                    })?
                {
                    return Ok(Err(live_step_journal_err(tid, jseq, None)));
                }
                let latest = tx.latest_wal_seq(tid)?;
                let entry = MutationWalEntry {
                    task_id: tid.clone(),
                    wal_seq: latest.next_for_task(tid)?,
                    target_path: target_path.clone(),
                    before_sha256: None,
                    after_sha256: None,
                    intent_state: W::Prepared,
                    volume_file_id: None,
                    recorded_at_ms: now,
                };
                tx.append_mutation_wal_with_protocol(&entry, writer_protocol)?;
                Ok(Ok(entry))
            })?;
        }
        Err(E::Io(io::Error::new(
            io::ErrorKind::WouldBlock,
            format!(
                "target '{}' appeared concurrently during prepare",
                target.display()
            ),
        )))
    }

    pub fn commit_mutation(
        &self,
        tid: &TaskId,
        seq: WalSeq,
        after: Digest,
    ) -> RbRes<()> {
        let _writer_guard = self.store().lock_writer_shared()?;
        self.commit_mutation_locked(tid, seq, after)
    }

    fn commit_mutation_locked(
        &self,
        tid: &TaskId,
        seq: WalSeq,
        after: Digest,
    ) -> RbRes<()> {
        self.update_prepared_wal_after_digest_locked(
            tid,
            seq,
            after,
            W::Committed,
        )
    }

    /// Persists a writer-verified post-write `after_sha256` on a `Prepared` WAL
    /// row without marking it `Committed`.
    ///
    /// Must ONLY be called by a writer holding the exact bytes it wrote when a
    /// post-write step fails before commit; never called from abort or undo to
    /// promote arbitrary on-disk bytes into trusted evidence.
    pub fn record_prepared_written_digest(
        &self,
        tid: &TaskId,
        seq: WalSeq,
        after: Digest,
    ) -> RbRes<()> {
        let _writer_guard = self.store().lock_writer_shared()?;
        self.update_prepared_wal_after_digest_locked(
            tid,
            seq,
            after,
            W::Prepared,
        )
    }

    fn update_prepared_wal_after_digest_locked(
        &self,
        tid: &TaskId,
        seq: WalSeq,
        after: Digest,
        next_state: W,
    ) -> RbRes<()> {
        let _io_guard = self.store().lock_cas_io()?;
        let entries = self.store().list_mutation_wal(tid)?;
        let Some(entry) = entries.iter().find(|item| item.wal_seq == seq)
        else {
            return Err(E::MutationNotPrepared(
                tid.as_str().into(),
                seq.as_u64(),
            ));
        };
        if entry.intent_state != W::Prepared {
            return Err(E::MutationNotPrepared(
                tid.as_str().into(),
                seq.as_u64(),
            ));
        }
        if next_state == W::Prepared
            && entry.after_sha256.is_some_and(|existing| existing != after)
        {
            return Err(E::MutationNotPrepared(
                tid.as_str().into(),
                seq.as_u64(),
            ));
        }
        self.verify_wal_entry_owned(entry)?;
        if let Some(jseq) =
            rollback_quarantine::find_live_step_journal_for_seqs(
                self.cas.cas_root_path(),
                tid,
                unsettled_wal_seqs(&entries),
            )?
        {
            return Err(live_step_journal_err(tid, jseq, entry.before_sha256));
        }
        let (hex, seq_db) = (after.to_hex(), to_db_u64(seq.as_u64()));
        let (target_state, prep) =
            (next_state.as_db_str(), W::Prepared.as_db_str());
        let expected_before_hex = entry.before_sha256.map(|d| d.to_hex());
        let updated = self.store().with_short_write_tx(|tx| {
            let active: Option<String> = tx
                .tx
                .query_row(SQL_ACT, params![tid.as_str()], |r| r.get(0))
                .optional()
                .map_err(db_err)?;
            if let Some(ex) = active {
                return Ok(Err(E::ActivePlanExists(tid.as_str().into(), ex)));
            }
            self.verify_voucher_in_tx(
                &tx.tx,
                tid,
                seq,
                expected_before_hex.as_deref(),
            )?;
            let rows = sql_exec(
                &tx.tx,
                SQL_WAL,
                params![target_state, &hex, tid.as_str(), seq_db, prep],
            )?;
            Ok(Ok(rows))
        })??;
        if updated != 1 {
            return Err(E::MutationNotPrepared(
                tid.as_str().into(),
                seq.as_u64(),
            ));
        }
        Ok(())
    }

    /// Marks an uncommitted `Prepared` WAL entry as `Failed` and atomically
    /// consumes its v4 rollback pin voucher ONLY when disk is proven unmutated.
    ///
    /// Rejects fail-closed (preserving `Prepared`, voucher, backup, and quota)
    /// when target bytes already changed on disk, disappeared, became unsafe,
    /// belong to another workspace root, or an active rollback plan exists.
    pub fn abort_prepared_mutation(
        &self,
        tid: &TaskId,
        seq: WalSeq,
    ) -> RbRes<()> {
        let _writer_guard = self.store().lock_writer_shared()?;
        self.abort_prepared_mutation_locked(tid, seq)
    }

    fn abort_prepared_mutation_locked(
        &self,
        tid: &TaskId,
        seq: WalSeq,
    ) -> RbRes<()> {
        let _io_guard = self.store().lock_cas_io()?;
        let entries = self.store().list_mutation_wal(tid)?;
        let Some(entry) = entries.iter().find(|item| item.wal_seq == seq)
        else {
            return Err(E::MutationNotPrepared(
                tid.as_str().into(),
                seq.as_u64(),
            ));
        };
        if entry.intent_state != W::Prepared {
            return Err(E::MutationNotPrepared(
                tid.as_str().into(),
                seq.as_u64(),
            ));
        }
        self.verify_wal_entry_owned(entry)?;
        if let Some(jseq) =
            rollback_quarantine::find_live_step_journal_for_seqs(
                self.cas.cas_root_path(),
                tid,
                unsettled_wal_seqs(&entries),
            )?
        {
            return Err(live_step_journal_err(tid, jseq, entry.before_sha256));
        }

        let target = PathBuf::from(&entry.target_path);
        verify_target_unmutated_for_abort(entry, &target)?;

        let seq_db = to_db_u64(seq.as_u64());
        let (failed, prep) = (W::Failed.as_db_str(), W::Prepared.as_db_str());
        let now = current_epoch_ms();
        let vacate_hex = self.store().with_short_write_tx(|tx| {
            let active: Option<String> = tx
                .tx
                .query_row(SQL_ACT, params![tid.as_str()], |r| r.get(0))
                .optional()
                .map_err(db_err)?;
            if let Some(ex) = active {
                return Ok(Err(E::ActivePlanExists(tid.as_str().into(), ex)));
            }
            let rows = sql_exec(
                &tx.tx,
                SQL_ABORT_WAL,
                params![failed, tid.as_str(), seq_db, prep],
            )?;
            if rows != 1 {
                return Ok(Err(E::MutationNotPrepared(
                    tid.as_str().into(),
                    seq.as_u64(),
                )));
            }
            let vacate = self.cas.consume_wal_rollback_pin_in_tx(
                tx,
                tid,
                seq,
                entry.before_sha256,
                now,
            )?;
            Ok(Ok(vacate))
        })??;
        if let Some(hex) = vacate_hex {
            self.cas.vacate_and_remove_local_blob(&hex);
        }
        Ok(())
    }

    fn verify_exclusive_guard(
        &self,
        guard: &WriterExclusiveGuard,
    ) -> RbRes<()> {
        if !self.store().writer_exclusive_belongs(guard) {
            return Err(StoreError::InvalidCapabilityPath {
                reason:
                    "WriterExclusiveGuard does not belong to this RuntimeStore"
                        .to_owned(),
            }
            .into());
        }
        Ok(())
    }

    fn acquire_rollback_exclusive_guard(&self) -> RbRes<WriterExclusiveGuard> {
        self.store().try_lock_writer_exclusive()?.ok_or_else(|| {
            E::Io(io::Error::new(
                io::ErrorKind::WouldBlock,
                "database writer lock is busy",
            ))
        })
    }

    fn ensure_task_scope_owned(&self, tid: &TaskId) -> RbRes<()> {
        if !self.task_scope_agrees_with_cas(tid)? {
            return Err(StoreError::InvalidCapabilityPath {
                reason: format!(
                    "task '{}' scope does not belong to CAS root '{}'",
                    tid.as_str(),
                    self.cas.cas_root_key()
                ),
            }
            .into());
        }
        Ok(())
    }

    /// Step 1: Persists a crash-resumable rollback plan down to `target` after
    /// acquiring the non-blocking exclusive Level-1 writer lock and verifying
    /// workspace/scope ownership across the entire targeted WAL range.
    pub fn plan_rollback(&self, tid: &TaskId, target: WalSeq) -> RbRes<Plan> {
        let guard = self.acquire_rollback_exclusive_guard()?;
        self.plan_rollback_with_guard(tid, target, &guard)
    }

    /// Step 1 under a caller-held [`WriterExclusiveGuard`].
    pub fn plan_rollback_with_guard(
        &self,
        tid: &TaskId,
        target: WalSeq,
        guard: &WriterExclusiveGuard,
    ) -> RbRes<Plan> {
        self.verify_exclusive_guard(guard)?;
        let _io_guard = self.store().lock_cas_io()?;
        self.ensure_task_scope_owned(tid)?;
        let pre_entries = self.store().list_mutation_wal(tid)?;
        let pre_latest = pre_entries
            .last()
            .map_or(WalSeq::ZERO, |entry| entry.wal_seq);
        if target <= pre_latest {
            if pre_latest > target {
                self.verify_wal_range_owned(
                    tid,
                    &pre_entries,
                    target,
                    pre_latest,
                )?;
            } else if pre_latest.as_u64() > 0
                && let Some(last_entry) = pre_entries.last()
            {
                self.verify_wal_entry_owned(last_entry)?;
            }
        }

        let id = format!("rb-{}", Uuid::now_v7());
        let (now, ts) = (current_epoch_ms(), tid.as_str());
        self.store().with_short_write_tx(|tx| {
            let active: Option<String> = tx
                .tx
                .query_row(SQL_ACT, params![ts], |r| r.get(0))
                .optional()
                .map_err(db_err)?;
            if let Some(ex) = active {
                return Ok(Err(E::ActivePlanExists(ts.into(), ex)));
            }
            let latest = tx.latest_wal_seq(tid)?;
            let (req, lat) = (target.as_u64(), latest.as_u64());
            if target > latest {
                return Ok(Err(E::InvalidTargetSeq(ts.into(), req, lat)));
            }
            if latest != pre_latest {
                return Err(StoreError::WalSequenceConflict {
                    task_id: ts.to_owned(),
                    expected_next: pre_latest.as_u64(),
                    got: lat,
                });
            }
            let mut matched_vouchers_in_tx = 0_usize;
            if latest > target {
                for seq_num in (req + 1)..=lat {
                    let seq = WalSeq::new(seq_num);
                    let expected_before = pre_entries
                        .iter()
                        .find(|item| item.wal_seq == seq)
                        .and_then(|item| item.before_sha256)
                        .map(|d| d.to_hex());
                    if self.verify_voucher_in_tx(
                        &tx.tx,
                        tid,
                        seq,
                        expected_before.as_deref(),
                    )? {
                        matched_vouchers_in_tx += 1;
                    }
                }
                if self.cas.workspace_root().is_none()
                    && matched_vouchers_in_tx == 0
                {
                    return Err(StoreError::InvalidCapabilityPath {
                        reason: format!(
                            "non-standard CAS root '{}' has no live voucher in rollback range ({}..={}) for task '{}'",
                            self.cas.cas_root_key(),
                            req + 1,
                            lat,
                            ts
                        ),
                    });
                }
            } else if lat > 0 {
                let expected_before = pre_entries
                    .last()
                    .and_then(|item| item.before_sha256)
                    .map(|d| d.to_hex());
                let matched = self.verify_voucher_in_tx(
                    &tx.tx,
                    tid,
                    latest,
                    expected_before.as_deref(),
                )?;
                if self.cas.workspace_root().is_none() && !matched {
                    return Err(StoreError::InvalidCapabilityPath {
                        reason: format!(
                            "non-standard CAS root '{}' has no live voucher on latest WAL seq {} for task '{}'",
                            self.cas.cas_root_key(),
                            lat,
                            ts
                        ),
                    });
                }
            }
            let state = if latest == target {
                S::Completed
            } else {
                S::Planned
            };
            let (t_db, l_db) = (to_db_u64(req), to_db_u64(lat));
            let a = params![&id, ts, t_db, l_db, state.as_db_str(), now];
            sql_exec(&tx.tx, SQL_INS, a)?;
            Ok(Ok(Plan {
                plan_id: id.clone(),
                task_id: tid.clone(),
                target_wal_seq: target,
                current_wal_seq: latest,
                state,
                last_error: None,
                updated_at_ms: now,
            }))
        })?
    }

    pub fn get_plan(&self, plan_id: &str) -> RbRes<Option<Plan>> {
        let conn = self.store().lock_conn()?;
        let row = load_plans(&conn, SQL_GET, params![plan_id])?.pop();
        drop(conn);
        Ok(row)
    }

    pub fn list_incomplete_plans(&self) -> RbRes<Vec<Plan>> {
        let conn = self.store().lock_conn()?;
        let out = load_plans(&conn, SQL_OPEN, [])?;
        drop(conn);
        Ok(out)
    }

    /// Executes exactly one `mutation_wal` rollback step (Steps 2-5) for `plan_id`.
    ///
    /// Acquires the non-blocking exclusive Level-1 writer lock, serializes
    /// Steps 2-5 under `cas_io_lock`, validates plan workspace/scope/voucher
    /// ownership BEFORE transitioning `Planned -> InProgress`, and atomically
    /// marks `rolled_back`, consumes the v4 pin voucher, and advances the plan
    /// cursor in Step 5 before vacating any released local CAS blob on disk.
    pub fn execute_next_step(&self, plan_id: &str) -> RbRes<O> {
        let guard = self.acquire_rollback_exclusive_guard()?;
        self.execute_next_step_with_guard_and_mode(
            plan_id,
            &guard,
            ConflictMode::FailClosed,
        )
    }

    /// Executes one rollback step in explicit conflict-preserving recovery mode.
    ///
    /// When a target file has unverified `Prepared` content or an external
    /// modification, durably saves a non-overwriting sibling backup copy before
    /// restoring the pre-image (or removing a created file).
    pub fn execute_next_step_preserving_conflicts(
        &self,
        plan_id: &str,
    ) -> RbRes<O> {
        let guard = self.acquire_rollback_exclusive_guard()?;
        self.execute_next_step_with_guard_and_mode(
            plan_id,
            &guard,
            ConflictMode::PreserveCurrentCopy,
        )
    }

    /// Executes one rollback step under a caller-held [`WriterExclusiveGuard`].
    pub fn execute_next_step_with_guard(
        &self,
        plan_id: &str,
        guard: &WriterExclusiveGuard,
    ) -> RbRes<O> {
        self.execute_next_step_with_guard_and_mode(
            plan_id,
            guard,
            ConflictMode::FailClosed,
        )
    }

    /// Executes one conflict-preserving rollback step under a caller-held
    /// [`WriterExclusiveGuard`].
    pub fn execute_next_step_preserving_conflicts_with_guard(
        &self,
        plan_id: &str,
        guard: &WriterExclusiveGuard,
    ) -> RbRes<O> {
        self.execute_next_step_with_guard_and_mode(
            plan_id,
            guard,
            ConflictMode::PreserveCurrentCopy,
        )
    }

    fn execute_next_step_with_guard_and_mode(
        &self,
        plan_id: &str,
        guard: &WriterExclusiveGuard,
        conflict_mode: ConflictMode,
    ) -> RbRes<O> {
        self.verify_exclusive_guard(guard)?;
        let _io_guard = self.store().lock_cas_io()?;
        let pre_plan = self
            .get_plan(plan_id)?
            .ok_or_else(|| E::PlanNotFound(plan_id.into()))?;
        match pre_plan.state {
            S::Completed => return Ok(O::AlreadyCompleted(pre_plan)),
            S::Failed => {
                let msg =
                    pre_plan.last_error.unwrap_or_else(|| "unknown".into());
                return Err(E::PlanFailed(pre_plan.plan_id, msg));
            }
            S::Planned | S::InProgress => {}
        }
        self.ensure_task_scope_owned(&pre_plan.task_id)?;
        let entries = self.store().list_mutation_wal(&pre_plan.task_id)?;
        if pre_plan.current_wal_seq > pre_plan.target_wal_seq {
            self.verify_wal_range_owned(
                &pre_plan.task_id,
                &entries,
                pre_plan.target_wal_seq,
                pre_plan.current_wal_seq,
            )?;
        } else if pre_plan.current_wal_seq.as_u64() > 0 {
            let Some(anchor) = entries
                .iter()
                .find(|item| item.wal_seq == pre_plan.current_wal_seq)
            else {
                return Err(E::MissingWalEntry(
                    pre_plan.task_id.as_str().into(),
                    pre_plan.current_wal_seq.as_u64(),
                ));
            };
            self.verify_wal_entry_owned(anchor)?;
        } else if let Some(last_entry) = entries.last() {
            self.verify_wal_entry_owned(last_entry)?;
        } else {
            return Err(StoreError::InvalidCapabilityPath {
                reason: format!(
                    "cannot execute unowned empty rollback plan '{}'",
                    pre_plan.plan_id
                ),
            }
            .into());
        }

        let mut plan = match self.prepare_step(plan_id)? {
            StepPrep::Active(p) => p,
            StepPrep::Done(p) => return Ok(O::AlreadyCompleted(p)),
        };
        let step_seq = plan.current_wal_seq;
        let Some(entry) = entries
            .iter()
            .find(|item| item.wal_seq == step_seq)
            .cloned()
        else {
            let t = plan.task_id.as_str().into();
            let err = E::MissingWalEntry(t, step_seq.as_u64());
            self.mark_failed(&mut plan, step_seq, &err.to_string())?;
            return Err(err);
        };
        let prev = step_seq.as_u64().saturating_sub(1);
        // Pre-validate any non-standard coalesced tails BEFORE mutating `target_path`
        // so a tail error never leaves disk restored while `step_seq` stays `Committed`.
        let mut coalesced_tails: Vec<(WalSeq, W)> = Vec::new();
        if self.cas.workspace_root().is_none()
            && prev > plan.target_wal_seq.as_u64()
        {
            let mut has_remaining_voucher = false;
            for rem_seq in (plan.target_wal_seq.as_u64() + 1)..=prev {
                if self
                    .lookup_voucher(&plan.task_id, WalSeq::new(rem_seq))?
                    .is_some()
                {
                    has_remaining_voucher = true;
                    break;
                }
            }
            if !has_remaining_voucher {
                for tail_seq in
                    ((plan.target_wal_seq.as_u64() + 1)..=prev).rev()
                {
                    let Some(tail_entry) = entries
                        .iter()
                        .find(|item| item.wal_seq.as_u64() == tail_seq)
                    else {
                        let err = E::MissingWalEntry(
                            plan.task_id.as_str().into(),
                            tail_seq,
                        );
                        let _ = self.mark_failed(
                            &mut plan,
                            step_seq,
                            &err.to_string(),
                        );
                        return Err(err);
                    };
                    if !matches!(
                        tail_entry.intent_state,
                        W::RolledBack | W::Failed
                    ) {
                        let err: RollbackError = StoreError::CasIntegrityFailed {
                            digest: tail_entry
                                .before_sha256
                                .map_or_else(|| "none".to_owned(), |d| d.to_hex()),
                            reason: format!(
                                "unvouchered trailing WAL ({}, seq {}) is not settled ({:?})",
                                plan.task_id.as_str(),
                                tail_seq,
                                tail_entry.intent_state
                            ),
                        }
                        .into();
                        let _ = self.mark_failed(
                            &mut plan,
                            step_seq,
                            &err.to_string(),
                        );
                        return Err(err);
                    }
                    if let Err(err) =
                        validate_target_path(Path::new(&tail_entry.target_path))
                    {
                        let _ = self.mark_failed(
                            &mut plan,
                            step_seq,
                            &err.to_string(),
                        );
                        return Err(err);
                    }
                    if tail_entry.intent_state == W::Failed
                        && rollback_quarantine::has_step_journal(
                            self.cas.cas_root_path(),
                            &tail_entry.task_id,
                            tail_entry.wal_seq,
                        )?
                    {
                        let err = live_step_journal_err(
                            &tail_entry.task_id,
                            tail_entry.wal_seq,
                            tail_entry.before_sha256,
                        );
                        let _ = self.mark_failed(
                            &mut plan,
                            step_seq,
                            &err.to_string(),
                        );
                        return Err(err);
                    }
                    coalesced_tails
                        .push((tail_entry.wal_seq, tail_entry.intent_state));
                }
            }
        }
        let target_path = PathBuf::from(&entry.target_path);
        let apply_outcome = match rollback_quarantine::apply_wal_step(
            &self.cas,
            &entry,
            &plan.plan_id,
            &target_path,
            conflict_mode,
        ) {
            Ok(outcome) => outcome,
            Err(err) => {
                let _ = self.mark_failed(&mut plan, step_seq, &err.to_string());
                return Err(err);
            }
        };
        let next_cursor = if coalesced_tails.is_empty() {
            WalSeq::new(prev)
        } else {
            plan.target_wal_seq
        };
        let mut next_plan = plan;
        next_plan.current_wal_seq = next_cursor;
        let done = next_plan.current_wal_seq <= next_plan.target_wal_seq;
        next_plan.state = if done { S::Completed } else { S::InProgress };
        next_plan.last_error = None;
        next_plan.updated_at_ms = current_epoch_ms();
        let rb = W::RolledBack.as_db_str();
        let expected_wal_state = entry.intent_state.as_db_str();
        let e_db = to_db_u64(entry.wal_seq.as_u64());
        let expected_seq_db = to_db_u64(step_seq.as_u64());
        let vacate_hex = self.store().with_short_write_tx(|tx| {
            let wal_rows = sql_exec(
                &tx.tx,
                SQL_RB_COND,
                params![rb, next_plan.task_id.as_str(), e_db, expected_wal_state],
            )?;
            if wal_rows != 1 {
                return Err(StoreError::CasIntegrityFailed {
                    digest: entry
                        .before_sha256
                        .map_or_else(|| "none".to_owned(), |d| d.to_hex()),
                    reason: format!(
                        "WAL ({}, seq {}) changed from '{expected_wal_state}' before Step 5 commit",
                        next_plan.task_id.as_str(),
                        entry.wal_seq.as_u64()
                    ),
                });
            }
            let vacate = self.cas.consume_wal_rollback_pin_in_tx(
                tx,
                &next_plan.task_id,
                entry.wal_seq,
                entry.before_sha256,
                next_plan.updated_at_ms,
            )?;
            for &(tail_seq, tail_state) in &coalesced_tails {
                if CasStore::lookup_wal_rollback_pin(
                    &tx.tx,
                    &next_plan.task_id,
                    tail_seq,
                )?
                .is_some()
                {
                    return Err(StoreError::CasIntegrityFailed {
                        digest: "none".to_owned(),
                        reason: format!(
                            "unexpected live voucher on coalesced tail ({}, seq {})",
                            next_plan.task_id.as_str(),
                            tail_seq.as_u64()
                        ),
                    });
                }
                let tail_rows = sql_exec(
                    &tx.tx,
                    SQL_RB_COND,
                    params![
                        rb,
                        next_plan.task_id.as_str(),
                        to_db_u64(tail_seq.as_u64()),
                        tail_state.as_db_str()
                    ],
                )?;
                if tail_rows != 1 {
                    return Err(StoreError::CasIntegrityFailed {
                        digest: "none".to_owned(),
                        reason: format!(
                            "trailing WAL ({}, seq {}) changed from '{}' before Step 5 commit",
                            next_plan.task_id.as_str(),
                            tail_seq.as_u64(),
                            tail_state.as_db_str()
                        ),
                    });
                }
            }
            let plan_rows =
                save_in_progress_plan_state(&tx.tx, &next_plan, expected_seq_db)?;
            if plan_rows != 1 {
                return Err(StoreError::CasIntegrityFailed {
                    digest: entry
                        .before_sha256
                        .map_or_else(|| "none".to_owned(), |d| d.to_hex()),
                    reason: format!(
                        "rollback plan '{}' no longer in_progress at seq {} during Step 5 commit",
                        next_plan.plan_id,
                        step_seq.as_u64()
                    ),
                });
            }
            Ok(vacate)
        })?;
        if let Some(hex) = vacate_hex {
            self.cas.vacate_and_remove_local_blob(&hex);
        }
        rollback_quarantine::remove_step_journal(
            self.cas.cas_root_path(),
            &entry.task_id,
            entry.wal_seq,
        );
        Ok(O::Stepped {
            plan: next_plan,
            wal_seq: entry.wal_seq,
            target_path,
            disk_mutated: apply_outcome.disk_mutated,
            preserved_copy: apply_outcome.preserved_copy,
        })
    }

    pub fn execute_plan(&self, plan_id: &str) -> RbRes<RollbackReport> {
        let guard = self.acquire_rollback_exclusive_guard()?;
        self.execute_plan_with_guard_and_mode(
            plan_id,
            &guard,
            ConflictMode::FailClosed,
        )
    }

    /// Runs `plan_id` to completion in explicit conflict-preserving mode,
    /// saving a durable sibling backup copy of any externally edited or
    /// unverified `Prepared` file before restoring its pre-image.
    pub fn execute_plan_preserving_conflicts(
        &self,
        plan_id: &str,
    ) -> RbRes<RollbackReport> {
        let guard = self.acquire_rollback_exclusive_guard()?;
        self.execute_plan_with_guard_and_mode(
            plan_id,
            &guard,
            ConflictMode::PreserveCurrentCopy,
        )
    }

    /// Executes an entire rollback plan under a caller-held [`WriterExclusiveGuard`].
    pub fn execute_plan_with_guard(
        &self,
        plan_id: &str,
        guard: &WriterExclusiveGuard,
    ) -> RbRes<RollbackReport> {
        self.execute_plan_with_guard_and_mode(
            plan_id,
            guard,
            ConflictMode::FailClosed,
        )
    }

    /// Executes an entire conflict-preserving rollback plan under a caller-held
    /// [`WriterExclusiveGuard`].
    pub fn execute_plan_preserving_conflicts_with_guard(
        &self,
        plan_id: &str,
        guard: &WriterExclusiveGuard,
    ) -> RbRes<RollbackReport> {
        self.execute_plan_with_guard_and_mode(
            plan_id,
            guard,
            ConflictMode::PreserveCurrentCopy,
        )
    }

    fn execute_plan_with_guard_and_mode(
        &self,
        plan_id: &str,
        guard: &WriterExclusiveGuard,
        conflict_mode: ConflictMode,
    ) -> RbRes<RollbackReport> {
        self.verify_exclusive_guard(guard)?;
        let (mut steps_executed, mut files_mutated) = (0_usize, 0_usize);
        let mut preserved_copies = Vec::new();
        loop {
            let plan = match self.execute_next_step_with_guard_and_mode(
                plan_id,
                guard,
                conflict_mode,
            )? {
                O::Stepped {
                    plan,
                    disk_mutated,
                    preserved_copy,
                    ..
                } => {
                    steps_executed += 1;
                    files_mutated += usize::from(disk_mutated);
                    if let Some(copy) = preserved_copy {
                        preserved_copies.push(copy);
                    }
                    if plan.state != S::Completed {
                        continue;
                    }
                    plan
                }
                O::AlreadyCompleted(plan) => plan,
            };
            return Ok(RollbackReport {
                plan,
                steps_executed,
                files_mutated,
                preserved_copies,
            });
        }
    }

    pub fn resume_incomplete_plans(&self) -> RbRes<Vec<RollbackReport>> {
        Ok(self.resume_incomplete_plans_report()?.completed)
    }

    /// Resumes all incomplete workspace-owned rollback plans and reports both
    /// completed plans and failed tasks so callers still synchronize
    /// verification freshness when a multi-step plan fails closed after rolling
    /// back earlier steps.
    pub fn resume_incomplete_plans_report(
        &self,
    ) -> RbRes<RollbackResumeReport> {
        let guard = self.acquire_rollback_exclusive_guard()?;
        self.resume_incomplete_plans_report_with_guard(&guard)
    }

    /// Resumes all incomplete workspace-owned rollback plans under a caller-held
    /// [`WriterExclusiveGuard`].
    pub fn resume_incomplete_plans_report_with_guard(
        &self,
        guard: &WriterExclusiveGuard,
    ) -> RbRes<RollbackResumeReport> {
        self.verify_exclusive_guard(guard)?;
        let mut outcome = RollbackResumeReport::default();
        for plan in self.list_incomplete_plans()? {
            match self.classify_plan_ownership(&plan) {
                Ok(PlanOwnership::OwnedValid) => {}
                Ok(PlanOwnership::OtherRoot) => continue,
                Ok(PlanOwnership::OwnedDamaged(err)) => {
                    match self.mark_owned_plan_failed(&plan, &err.to_string()) {
                        Ok(rows) if rows > 0 => {
                            tracing::warn!(
                                target: "flowy.storage",
                                plan_id = %plan.plan_id,
                                task_id = %plan.task_id,
                                error = %err,
                                "isolated damaged workspace-owned rollback plan while resuming incomplete plans"
                            );
                            if !outcome.failed_task_ids.contains(&plan.task_id)
                            {
                                outcome.failed_task_ids.push(plan.task_id);
                            }
                        }
                        Ok(_) => {}
                        Err(mark_err) => {
                            tracing::warn!(
                                target: "flowy.storage",
                                plan_id = %plan.plan_id,
                                task_id = %plan.task_id,
                                error = %mark_err,
                                "could not persist failed state for damaged rollback plan"
                            );
                        }
                    }
                    continue;
                }
                Err(err) => {
                    tracing::warn!(
                        target: "flowy.storage",
                        plan_id = %plan.plan_id,
                        task_id = %plan.task_id,
                        error = %err,
                        "skipping rollback plan whose workspace ownership check failed"
                    );
                    continue;
                }
            }
            match self.execute_plan_with_guard(&plan.plan_id, guard) {
                Ok(report) => outcome.completed.push(report),
                Err(err) => {
                    tracing::warn!(
                        target: "flowy.storage",
                        plan_id = %plan.plan_id,
                        task_id = %plan.task_id,
                        error = %err,
                        "isolated rollback plan failure while resuming incomplete plans"
                    );
                    if !outcome.failed_task_ids.contains(&plan.task_id) {
                        outcome.failed_task_ids.push(plan.task_id);
                    }
                }
            }
        }
        if let Ok(_io_guard) = self.store().lock_cas_io() {
            rollback_quarantine::prune_completed_step_journals(
                self.cas.cas_root_path(),
                self.store(),
            );
        }
        Ok(outcome)
    }

    fn find_active_plan_id(&self, tid: &TaskId) -> RbRes<Option<String>> {
        let conn = self.store().lock_conn()?;
        let active: Option<String> = conn
            .query_row(SQL_ACT, params![tid.as_str()], |r| r.get(0))
            .optional()
            .map_err(db_err)?;
        drop(conn);
        Ok(active)
    }

    fn verify_target_owned_for_prepare(
        &self,
        target: &Path,
        has_existing_file: bool,
    ) -> RbRes<()> {
        if self.cas.workspace_root().is_some() {
            if !self.target_matches_standard_cas(target) {
                return Err(E::UnsafeTargetPath(
                    target.to_path_buf(),
                    format!(
                        "target path does not belong to CAS root '{}'",
                        self.cas.cas_root_key()
                    ),
                ));
            }
            return Ok(());
        }
        match find_innermost_cas_dir(target) {
            CasDirProbe::Found(dir, key)
                if key != self.cas.cas_root_key()
                    || !same_physical_dir(&dir, self.cas.cas_root_path()) =>
            {
                return Err(E::UnsafeTargetPath(
                    target.to_path_buf(),
                    format!(
                        "target path belongs to another workspace CAS root '{key}'"
                    ),
                ));
            }
            CasDirProbe::Unverifiable => {
                return Err(E::UnsafeTargetPath(
                    target.to_path_buf(),
                    "target workspace CAS boundary is unverifiable".to_owned(),
                ));
            }
            CasDirProbe::Found(_, _) | CasDirProbe::NotFound => {}
        }
        if !has_existing_file {
            return Err(E::UnsafeTargetPath(
                target.to_path_buf(),
                format!(
                    "non-standard CAS root '{}' cannot prepare unvouchered new file without workspace layout",
                    self.cas.cas_root_key()
                ),
            ));
        }
        Ok(())
    }

    fn lookup_voucher(
        &self,
        tid: &TaskId,
        seq: WalSeq,
    ) -> RbRes<Option<(String, String)>> {
        let conn = self.store().lock_conn()?;
        let row = CasStore::lookup_wal_rollback_pin(&conn, tid, seq)?;
        drop(conn);
        Ok(row)
    }

    fn verify_voucher_in_tx(
        &self,
        conn: &Connection,
        tid: &TaskId,
        seq: WalSeq,
        expected_before_hex: Option<&str>,
    ) -> StoreResult<bool> {
        let Some((voucher_hex, voucher_root)) =
            CasStore::lookup_wal_rollback_pin(conn, tid, seq)?
        else {
            return Ok(false);
        };
        if voucher_root != self.cas.cas_root_key() {
            return Err(StoreError::InvalidCapabilityPath {
                reason: format!(
                    "rollback voucher for ({}, seq {}) belongs to CAS root '{}', not '{}'",
                    tid.as_str(),
                    seq.as_u64(),
                    voucher_root,
                    self.cas.cas_root_key()
                ),
            });
        }
        if expected_before_hex != Some(voucher_hex.as_str()) {
            return Err(StoreError::CasIntegrityFailed {
                digest: voucher_hex,
                reason: format!(
                    "WAL ({}, seq {}) before_sha256 {:?} mismatches voucher",
                    tid.as_str(),
                    seq.as_u64(),
                    expected_before_hex
                ),
            });
        }
        Ok(true)
    }

    fn target_matches_standard_cas(&self, target: &Path) -> bool {
        let Some(ws_root) = self.cas.workspace_root() else {
            return false;
        };
        let Ok(clean_ws) = validate_cas_root_path(ws_root) else {
            return false;
        };
        if canonical_cas_root_key(&clean_ws).is_none() {
            return false;
        }
        match find_innermost_cas_dir(target) {
            CasDirProbe::Found(found_cas_dir, found_key) => {
                found_key == self.cas.cas_root_key()
                    && same_physical_dir(
                        &found_cas_dir,
                        self.cas.cas_root_path(),
                    )
            }
            CasDirProbe::NotFound | CasDirProbe::Unverifiable => false,
        }
    }

    pub(crate) fn verify_wal_entry_owned(
        &self,
        entry: &MutationWalEntry,
    ) -> RbRes<bool> {
        let target = Path::new(&entry.target_path);
        validate_target_path(target)?;
        let voucher = self.lookup_voucher(&entry.task_id, entry.wal_seq)?;
        if let Some((voucher_hex, voucher_root)) = voucher {
            if voucher_root != self.cas.cas_root_key() {
                return Err(StoreError::InvalidCapabilityPath {
                    reason: format!(
                        "WAL ({}, seq {}) belongs to CAS root '{}', not '{}'",
                        entry.task_id.as_str(),
                        entry.wal_seq.as_u64(),
                        voucher_root,
                        self.cas.cas_root_key()
                    ),
                }
                .into());
            }
            let expected_hex = entry.before_sha256.map(|d| d.to_hex());
            if expected_hex.as_deref() != Some(voucher_hex.as_str()) {
                return Err(StoreError::CasIntegrityFailed {
                    digest: voucher_hex,
                    reason: format!(
                        "WAL ({}, seq {}) before_sha256 {:?} mismatches voucher",
                        entry.task_id.as_str(),
                        entry.wal_seq.as_u64(),
                        expected_hex
                    ),
                }
                .into());
            }
            if self.cas.workspace_root().is_some() {
                if !self.target_matches_standard_cas(target) {
                    return Err(E::UnsafeTargetPath(
                        target.to_path_buf(),
                        format!(
                            "target path does not belong to CAS root '{}'",
                            self.cas.cas_root_key()
                        ),
                    ));
                }
            } else {
                match find_innermost_cas_dir(target) {
                    CasDirProbe::Found(dir, key)
                        if key != self.cas.cas_root_key()
                            || !same_physical_dir(
                                &dir,
                                self.cas.cas_root_path(),
                            ) =>
                    {
                        return Err(E::UnsafeTargetPath(
                            target.to_path_buf(),
                            format!(
                                "target path belongs to another workspace CAS root '{key}'"
                            ),
                        ));
                    }
                    CasDirProbe::Unverifiable => {
                        return Err(E::UnsafeTargetPath(
                            target.to_path_buf(),
                            "target workspace CAS boundary is unverifiable"
                                .to_owned(),
                        ));
                    }
                    CasDirProbe::Found(_, _) | CasDirProbe::NotFound => {}
                }
            }
            return Ok(true);
        }

        if !self.target_matches_standard_cas(target) {
            return Err(E::UnsafeTargetPath(
                target.to_path_buf(),
                format!(
                    "target path is not provably owned by CAS root '{}'",
                    self.cas.cas_root_key()
                ),
            ));
        }
        Ok(false)
    }

    fn verify_wal_range_owned(
        &self,
        tid: &TaskId,
        entries: &[MutationWalEntry],
        target_wal_seq: WalSeq,
        current_wal_seq: WalSeq,
    ) -> RbRes<()> {
        let is_nonstandard = self.cas.workspace_root().is_none();
        let mut saw_matched_voucher = false;
        for seq_num in (target_wal_seq.as_u64() + 1)..=current_wal_seq.as_u64()
        {
            let Some(entry) =
                entries.iter().find(|item| item.wal_seq.as_u64() == seq_num)
            else {
                return Err(E::MissingWalEntry(tid.as_str().into(), seq_num));
            };
            if is_nonstandard {
                let target = Path::new(&entry.target_path);
                validate_target_path(target)?;
                if self
                    .lookup_voucher(&entry.task_id, entry.wal_seq)?
                    .is_some()
                {
                    if self.verify_wal_entry_owned(entry)? {
                        saw_matched_voucher = true;
                    }
                } else if matches!(
                    entry.intent_state,
                    W::RolledBack | W::Failed
                ) && matches!(
                    find_innermost_cas_dir(target),
                    CasDirProbe::NotFound
                ) {
                    // Settled step whose voucher was already consumed on this
                    // standalone non-standard CAS root; permitted only when the
                    // range still carries a live voucher owned by this root.
                } else {
                    return Err(E::UnsafeTargetPath(
                        target.to_path_buf(),
                        format!(
                            "non-standard CAS root '{}' cannot claim unvouchered WAL ({}, seq {})",
                            self.cas.cas_root_key(),
                            tid.as_str(),
                            seq_num
                        ),
                    ));
                }
            } else {
                let _ = self.verify_wal_entry_owned(entry)?;
            }
        }
        if is_nonstandard && !saw_matched_voucher {
            return Err(StoreError::InvalidCapabilityPath {
                reason: format!(
                    "non-standard CAS root '{}' has no live voucher in WAL range ({}..={}) for task '{}'",
                    self.cas.cas_root_key(),
                    target_wal_seq.as_u64() + 1,
                    current_wal_seq.as_u64(),
                    tid.as_str()
                ),
            }
            .into());
        }
        Ok(())
    }

    fn fs_scope_matches_cas(&self, root_locator: &str) -> bool {
        let Some((scope_cas_dir, scope_key)) =
            probe_existing_safe_workspace_cas_dir(Path::new(root_locator))
        else {
            return false;
        };
        scope_key == self.cas.cas_root_key()
            && same_physical_dir(&scope_cas_dir, self.cas.cas_root_path())
    }

    pub(crate) fn task_scope_agrees_with_cas(
        &self,
        task_id: &TaskId,
    ) -> RbRes<bool> {
        if let Some(item) = self.store().get_work_item(task_id)?
            && let Some(scope_id) = item.task_scope_id.as_ref()
        {
            let Some(scope) = self.store().get_task_scope(scope_id)? else {
                return Ok(false);
            };
            if scope.task_id != *task_id {
                return Ok(false);
            }
            if scope.resource_kind == TaskResourceKind::Fs
                && !self.fs_scope_matches_cas(&scope.root_locator)
            {
                return Ok(false);
            }
        }
        for scope in self.store().list_task_scopes_for_task(task_id)? {
            if scope.resource_kind == TaskResourceKind::Fs
                && !self.fs_scope_matches_cas(&scope.root_locator)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn classify_plan_ownership(&self, plan: &Plan) -> RbRes<PlanOwnership> {
        if !self.task_scope_agrees_with_cas(&plan.task_id)? {
            return Ok(PlanOwnership::OtherRoot);
        }
        let entries = self.store().list_mutation_wal(&plan.task_id)?;
        let valid_check = if plan.current_wal_seq > plan.target_wal_seq {
            self.verify_wal_range_owned(
                &plan.task_id,
                &entries,
                plan.target_wal_seq,
                plan.current_wal_seq,
            )
        } else if plan.current_wal_seq.as_u64() > 0 {
            if let Some(anchor) = entries
                .iter()
                .find(|item| item.wal_seq == plan.current_wal_seq)
            {
                self.verify_wal_entry_owned(anchor).map(|_| ())
            } else {
                Err(E::MissingWalEntry(
                    plan.task_id.as_str().into(),
                    plan.current_wal_seq.as_u64(),
                ))
            }
        } else if let Some(last_entry) = entries.last() {
            self.verify_wal_entry_owned(last_entry).map(|_| ())
        } else {
            return Ok(PlanOwnership::OtherRoot);
        };

        let Err(err) = valid_check else {
            return Ok(PlanOwnership::OwnedValid);
        };

        let include_all_for_missing_gap =
            matches!(err, E::MissingWalEntry(_, _));
        let mut has_own_proof = false;
        let is_standard = self.cas.workspace_root().is_some();
        for entry in &entries {
            let seq = entry.wal_seq.as_u64();
            let in_plan_scope = if plan.current_wal_seq > plan.target_wal_seq {
                (seq > plan.target_wal_seq.as_u64()
                    && seq <= plan.current_wal_seq.as_u64())
                    || (plan.state == S::InProgress
                        && seq > plan.current_wal_seq.as_u64())
            } else if plan.current_wal_seq.as_u64() > 0 {
                seq == plan.current_wal_seq.as_u64()
            } else {
                true
            };
            if !in_plan_scope && !include_all_for_missing_gap {
                continue;
            }
            if let Some((_, voucher_root)) =
                self.lookup_voucher(&entry.task_id, entry.wal_seq)?
            {
                if voucher_root != self.cas.cas_root_key() {
                    return Ok(PlanOwnership::OtherRoot);
                }
                has_own_proof = true;
            } else {
                match find_innermost_cas_dir(Path::new(&entry.target_path)) {
                    CasDirProbe::Found(dir, key) => {
                        if key != self.cas.cas_root_key()
                            || !same_physical_dir(
                                &dir,
                                self.cas.cas_root_path(),
                            )
                        {
                            return Ok(PlanOwnership::OtherRoot);
                        }
                        if is_standard {
                            has_own_proof = true;
                        }
                    }
                    CasDirProbe::NotFound | CasDirProbe::Unverifiable => {}
                }
            }
        }
        if has_own_proof {
            Ok(PlanOwnership::OwnedDamaged(err))
        } else {
            Ok(PlanOwnership::OtherRoot)
        }
    }

    fn mark_owned_plan_failed(
        &self,
        plan: &Plan,
        err: &str,
    ) -> StoreResult<usize> {
        let _io_guard = self.store().lock_cas_io()?;
        let mut updated = plan.clone();
        updated.state = S::Failed;
        updated.last_error = Some(err.to_owned());
        updated.updated_at_ms = current_epoch_ms();
        let expected_state = plan.state.as_db_str();
        let expected_seq_db = to_db_u64(plan.current_wal_seq.as_u64());
        self.store().with_short_write_tx(|tx| {
            save_conditional_plan_state(
                &tx.tx,
                &updated,
                expected_state,
                expected_seq_db,
            )
        })
    }

    fn prepare_step(&self, plan_id: &str) -> RbRes<StepPrep> {
        let now = current_epoch_ms();
        self.store().with_short_write_tx(|tx| {
            let mut list = load_plans(&tx.tx, SQL_GET, params![plan_id])?;
            let Some(mut plan) = list.pop() else {
                return Ok(Err(E::PlanNotFound(plan_id.into())));
            };
            match plan.state {
                S::Completed => return Ok(Ok(StepPrep::Done(plan))),
                S::Failed => {
                    let msg =
                        plan.last_error.unwrap_or_else(|| "unknown".into());
                    return Ok(Err(E::PlanFailed(plan.plan_id, msg)));
                }
                S::Planned | S::InProgress => {}
            }
            let done = plan.current_wal_seq <= plan.target_wal_seq;
            if done || plan.state == S::Planned {
                plan.state = if done { S::Completed } else { S::InProgress };
                plan.updated_at_ms = now;
                save_plan_state(&tx.tx, &plan)?;
            }
            let prep = if done {
                StepPrep::Done(plan)
            } else {
                StepPrep::Active(plan)
            };
            Ok(Ok(prep))
        })?
    }

    fn mark_failed(
        &self,
        plan: &mut Plan,
        expected_seq: WalSeq,
        err: &str,
    ) -> StoreResult<()> {
        plan.state = S::Failed;
        plan.last_error = Some(err.to_owned());
        plan.updated_at_ms = current_epoch_ms();
        let expected_seq_db = to_db_u64(expected_seq.as_u64());
        self.store().with_short_write_tx(|tx| {
            let _ = save_in_progress_plan_state(&tx.tx, plan, expected_seq_db)?;
            Ok(())
        })
    }
}

fn verify_target_unmutated_for_abort(
    entry: &MutationWalEntry,
    target: &Path,
) -> RbRes<()> {
    validate_target_path(target)?;
    let meta = probe_symlink_metadata(target)?;
    if let Some(expected_before) = entry.before_sha256 {
        let Some(meta) = meta else {
            return Err(external_err(
                target,
                Some(expected_before),
                "<absent>",
            ));
        };
        if is_unsafe_link_metadata(target, &meta) || !meta.is_file() {
            return Err(E::UnsafeTargetPath(
                target.to_path_buf(),
                "target is not a safe regular file during abort check"
                    .to_owned(),
            ));
        }
        let Some(expected_vid) = entry.volume_file_id else {
            return Err(external_err(
                target,
                Some(expected_before),
                "<missing-file-identity>",
            ));
        };
        let (observed, _, observed_identity) =
            stream_hash_regular_file_with_identity(target)?;
        if observed != expected_before {
            return Err(external_err(
                target,
                Some(expected_before),
                &observed.to_hex(),
            ));
        }
        if observed_identity != expected_vid {
            return Err(external_err(
                target,
                Some(expected_before),
                "<replaced-file-identity>",
            ));
        }
        validate_target_path(target)?;
        match probe_regular_file_identity(target)? {
            Some(after_identity) if after_identity == observed_identity => {}
            Some(_) => {
                return Err(external_err(
                    target,
                    Some(expected_before),
                    "<replaced-file-identity>",
                ));
            }
            None => {
                return Err(external_err(
                    target,
                    Some(expected_before),
                    "<absent>",
                ));
            }
        }
    } else if meta.is_some() {
        return Err(external_err(target, None, "<present>"));
    }
    Ok(())
}

fn save_plan_state(c: &Connection, p: &Plan) -> StoreResult<()> {
    let s = to_db_u64(p.current_wal_seq.as_u64());
    let st = p.state.as_db_str();
    let a =
        params![s, st, p.last_error.as_deref(), p.updated_at_ms, &p.plan_id];
    sql_exec(c, SQL_ST, a)?;
    Ok(())
}

fn save_in_progress_plan_state(
    c: &Connection,
    p: &Plan,
    expected_seq_db: i64,
) -> StoreResult<usize> {
    let s = to_db_u64(p.current_wal_seq.as_u64());
    let st = p.state.as_db_str();
    sql_exec(
        c,
        SQL_ST_IN_PROG,
        params![
            s,
            st,
            p.last_error.as_deref(),
            p.updated_at_ms,
            &p.plan_id,
            expected_seq_db
        ],
    )
}

fn save_conditional_plan_state(
    c: &Connection,
    p: &Plan,
    expected_state: &str,
    expected_seq_db: i64,
) -> StoreResult<usize> {
    let s = to_db_u64(p.current_wal_seq.as_u64());
    let st = p.state.as_db_str();
    sql_exec(
        c,
        SQL_ST_COND,
        params![
            s,
            st,
            p.last_error.as_deref(),
            p.updated_at_ms,
            &p.plan_id,
            expected_state,
            expected_seq_db
        ],
    )
}

pub(crate) fn unsettled_wal_seqs(
    entries: &[MutationWalEntry],
) -> impl Iterator<Item = WalSeq> + '_ {
    entries
        .iter()
        .filter(|e| e.intent_state != W::RolledBack)
        .map(|e| e.wal_seq)
}

fn list_unsettled_wal_seqs_in_tx(
    conn: &Connection,
    tid: &TaskId,
) -> StoreResult<Vec<WalSeq>> {
    let mut stmt = conn
        .prepare(
            "SELECT wal_seq FROM mutation_wal
             WHERE task_id = ?1 AND intent_state != 'rolled_back'
             ORDER BY wal_seq ASC",
        )
        .map_err(db_err)?;
    let mut rows = stmt.query(params![tid.as_str()]).map_err(db_err)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(db_err)? {
        let raw: i64 = row.get(0).map_err(db_err)?;
        out.push(WalSeq::new(from_db_u64(raw)));
    }
    Ok(out)
}

fn live_step_journal_err(
    tid: &TaskId,
    seq: WalSeq,
    before_sha256: Option<Digest>,
) -> RollbackError {
    StoreError::CasIntegrityFailed {
        digest: before_sha256
            .map_or_else(|| "none".to_owned(), |d| d.to_hex()),
        reason: format!(
            "pending rollback quarantine journal exists for ({}, seq {}); resume rollback recovery first",
            tid.as_str(),
            seq.as_u64()
        ),
    }
    .into()
}

pub(crate) fn external_err(
    p: &Path,
    exp: Option<Digest>,
    obs: &str,
) -> RollbackError {
    let expected = exp.map_or_else(|| "<absent>".into(), |d| d.to_hex());
    E::TargetModifiedExternally {
        path: p.to_path_buf(),
        expected,
        observed: obs.to_owned(),
    }
}

pub(crate) fn validate_target_path(path: &Path) -> RbRes<()> {
    let bad = |msg: String| E::UnsafeTargetPath(path.to_path_buf(), msg);
    validate_absolute_lexical_path(path).map_err(bad)?;
    ensure_no_symlink_components(path).map_err(|e| bad(e.to_string()))?;
    ensure_no_reparse_ancestors(path).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidInput => bad(e.to_string()),
        _ => E::Io(e),
    })
}

fn load_plans(
    c: &Connection,
    sql: &str,
    p: impl Params,
) -> StoreResult<Vec<Plan>> {
    let mut stmt = c.prepare(sql).map_err(db_err)?;
    let mut rows = stmt.query(p).map_err(db_err)?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().map_err(db_err)? {
        let state: String = r.get(4).map_err(db_err)?;
        out.push(Plan {
            plan_id: r.get(0).map_err(db_err)?,
            task_id: TaskId::new(r.get::<_, String>(1).map_err(db_err)?)?,
            target_wal_seq: WalSeq::new(from_db_u64(r.get(2).map_err(db_err)?)),
            current_wal_seq: WalSeq::new(from_db_u64(
                r.get(3).map_err(db_err)?,
            )),
            state: S::from_db_str(&state)?,
            last_error: r.get(5).map_err(db_err)?,
            updated_at_ms: r.get(6).map_err(db_err)?,
        });
    }
    Ok(out)
}
