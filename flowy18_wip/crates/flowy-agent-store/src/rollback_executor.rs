//! Crash-resumable 5-step rollback executor backed by `rollback_plans` and `mutation_wal`.
//!
//! Host-only undo surface invoked exclusively by explicit user commands; never
//! registered as a model-callable tool. Steps: (1) plan WAL -> (2) fast-check
//! & stage immutable CAS to same-dir `.flw.rb.*.tmp` -> (3) atomically detach
//! target via same-dir quarantine `rename` -> (4) verify quarantined bytes and
//! commit via non-clobbering `hard_link` (or restore/promote conflict copy on
//! mismatch) -> (5) mark `rolled_back` & advance plan.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::fs;
use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::{Connection, OptionalExtension, Params, params};
use thiserror::Error;
use uuid::Uuid;

use crate::cas_blob_io::{
    CasDirProbe, canonical_cas_root_key, find_innermost_cas_dir,
    same_physical_dir, validate_cas_root_path,
};
use crate::cas_store::CasStore;
use crate::ids::{ContentDigest, TaskId, VolumeFileId, WalSeq};
#[cfg(unix)]
use crate::local_file_io::sync_dir_if_unix;
use crate::local_file_io::{
    copy_stream_with_sha256, create_private_tmp_file, current_epoch_ms,
    ensure_no_reparse_ancestors, from_db_u64, is_unsafe_link_metadata,
    open_regular_reader, probe_symlink_metadata, remove_readonly_file,
    sql_exec, stream_hash_regular_file, to_db_u64,
    validate_absolute_lexical_path,
};
use crate::sqlite_runtime::{
    MutationWalEntry, QuotaReservationKind, RuntimeStore, WalIntentState as W,
};
use crate::store_error::{StoreError, StoreResult};

use RollbackError as E;
use RollbackPlanState as S;
use RollbackStepOutcome as O;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
type RbRes<T> = Result<T, RollbackError>;
type Digest = ContentDigest;
type Plan = RollbackPlanRecord;

fn db_err(e: rusqlite::Error) -> StoreError {
    StoreError::from_sqlite(e)
}

const SQL_GET: &str = "SELECT plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms FROM rollback_plans WHERE plan_id = ?1";
const SQL_OPEN: &str = "SELECT plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms FROM rollback_plans WHERE state IN ('planned', 'in_progress') ORDER BY updated_at_ms ASC, plan_id ASC";
const SQL_ACT: &str = "SELECT plan_id FROM rollback_plans WHERE task_id = ?1 AND state IN ('planned', 'in_progress') LIMIT 1";
const SQL_INS: &str = "INSERT INTO rollback_plans (plan_id, task_id, target_wal_seq, current_wal_seq, state, last_error, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)";
const SQL_WAL: &str = "UPDATE mutation_wal SET intent_state = ?1, after_sha256 = ?2 WHERE task_id = ?3 AND wal_seq = ?4 AND intent_state = ?5";
const SQL_ABORT_WAL: &str = "UPDATE mutation_wal SET intent_state = ?1 WHERE task_id = ?2 AND wal_seq = ?3 AND intent_state = ?4";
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
enum ConflictMode {
    FailClosed,
    PreserveCurrentCopy,
}

struct StepApplyOutcome {
    disk_mutated: bool,
    preserved_copy: Option<PreservedConflictCopy>,
}

impl StepApplyOutcome {
    const fn no_op() -> Self {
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

/// Host-only crash-resumable rollback executor paired with [`CasStore`].
#[derive(Clone, Debug)]
pub struct RollbackExecutor {
    cas: CasStore,
}

impl RollbackExecutor {
    pub const fn new(cas: CasStore) -> Self {
        Self { cas }
    }

    fn store(&self) -> &RuntimeStore {
        self.cas.runtime_store()
    }

    /// Atomically snapshots existing bytes into `rollback_reserve_bytes`,
    /// appends a `Prepared` WAL row, and binds a per-WAL rollback pin voucher.
    ///
    /// Enforces the same workspace/CAS ownership boundary and active-plan
    /// (`SQL_ACT`) serialization BEFORE mutating disk or charging quota.
    pub fn record_prepared_mutation(
        &self,
        tid: &TaskId,
        target: &Path,
        volume_file_id: Option<VolumeFileId>,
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
            if exists_before_lock {
                let mut active_plan_hit: Option<String> = None;
                let res = self.cas.commit_file_backup_with_tx(
                    target,
                    QuotaReservationKind::RollbackPinned,
                    |tx, rec, cas_root_key, now| {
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
                        let latest = tx.latest_wal_seq(tid)?;
                        let entry = MutationWalEntry {
                            task_id: tid.clone(),
                            wal_seq: latest.next_for_task(tid)?,
                            target_path: target_path.clone(),
                            before_sha256: Some(rec.digest),
                            after_sha256: None,
                            intent_state: W::Prepared,
                            volume_file_id,
                            recorded_at_ms: now,
                        };
                        tx.append_mutation_wal(&entry)?;
                        CasStore::insert_wal_rollback_pin_in_tx(
                            tx,
                            tid,
                            entry.wal_seq,
                            &rec.digest.to_hex(),
                            cas_root_key,
                            now,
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
                let latest = tx.latest_wal_seq(tid)?;
                let entry = MutationWalEntry {
                    task_id: tid.clone(),
                    wal_seq: latest.next_for_task(tid)?,
                    target_path: target_path.clone(),
                    before_sha256: None,
                    after_sha256: None,
                    intent_state: W::Prepared,
                    volume_file_id,
                    recorded_at_ms: now,
                };
                tx.append_mutation_wal(&entry)?;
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
        self.update_prepared_wal_after_digest(tid, seq, after, W::Committed)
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
        self.update_prepared_wal_after_digest(tid, seq, after, W::Prepared)
    }

    fn update_prepared_wal_after_digest(
        &self,
        tid: &TaskId,
        seq: WalSeq,
        after: Digest,
        next_state: W,
    ) -> RbRes<()> {
        let _io_guard = self.store().lock_cas_io()?;
        let Some(entry) = self.load_wal_entry(tid, seq)? else {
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
        self.verify_wal_entry_owned(&entry)?;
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
        let _io_guard = self.store().lock_cas_io()?;
        let Some(entry) = self.load_wal_entry(tid, seq)? else {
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
        self.verify_wal_entry_owned(&entry)?;

        let target = PathBuf::from(&entry.target_path);
        verify_target_unmutated_for_abort(&entry, &target)?;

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

    /// Step 1: Persists a crash-resumable rollback plan down to `target` after
    /// verifying ownership across the entire targeted WAL range.
    pub fn plan_rollback(&self, tid: &TaskId, target: WalSeq) -> RbRes<Plan> {
        let _io_guard = self.store().lock_cas_io()?;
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
    /// Serializes Steps 2-5 under `cas_io_lock`, validates plan workspace/voucher
    /// ownership BEFORE transitioning `Planned -> InProgress`, and atomically
    /// marks `rolled_back`, consumes the v4 pin voucher, and advances the plan
    /// cursor in Step 5 before vacating any released local CAS blob on disk.
    pub fn execute_next_step(&self, plan_id: &str) -> RbRes<O> {
        self.execute_next_step_with_mode(plan_id, ConflictMode::FailClosed)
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
        self.execute_next_step_with_mode(
            plan_id,
            ConflictMode::PreserveCurrentCopy,
        )
    }

    fn execute_next_step_with_mode(
        &self,
        plan_id: &str,
        conflict_mode: ConflictMode,
    ) -> RbRes<O> {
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
        let target_path = PathBuf::from(&entry.target_path);
        let apply_outcome =
            match self.apply_wal_step(&entry, &target_path, conflict_mode) {
                Ok(outcome) => outcome,
                Err(err) => {
                    let _ =
                        self.mark_failed(&mut plan, step_seq, &err.to_string());
                    return Err(err);
                }
            };
        let prev = step_seq.as_u64().saturating_sub(1);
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
                    if let Err(err) = self.apply_wal_step(
                        tail_entry,
                        Path::new(&tail_entry.target_path),
                        conflict_mode,
                    ) {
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
        Ok(O::Stepped {
            plan: next_plan,
            wal_seq: entry.wal_seq,
            target_path,
            disk_mutated: apply_outcome.disk_mutated,
            preserved_copy: apply_outcome.preserved_copy,
        })
    }

    pub fn execute_plan(&self, plan_id: &str) -> RbRes<RollbackReport> {
        self.execute_plan_with_mode(plan_id, ConflictMode::FailClosed)
    }

    /// Runs `plan_id` to completion in explicit conflict-preserving mode,
    /// saving a durable sibling backup copy of any externally edited or
    /// unverified `Prepared` file before restoring its pre-image.
    pub fn execute_plan_preserving_conflicts(
        &self,
        plan_id: &str,
    ) -> RbRes<RollbackReport> {
        self.execute_plan_with_mode(plan_id, ConflictMode::PreserveCurrentCopy)
    }

    fn execute_plan_with_mode(
        &self,
        plan_id: &str,
        conflict_mode: ConflictMode,
    ) -> RbRes<RollbackReport> {
        let (mut steps_executed, mut files_mutated) = (0_usize, 0_usize);
        let mut preserved_copies = Vec::new();
        loop {
            let plan = match self
                .execute_next_step_with_mode(plan_id, conflict_mode)?
            {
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
            match self.execute_plan(&plan.plan_id) {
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

    fn load_wal_entry(
        &self,
        tid: &TaskId,
        seq: WalSeq,
    ) -> RbRes<Option<MutationWalEntry>> {
        Ok(self
            .store()
            .list_mutation_wal(tid)?
            .into_iter()
            .find(|item| item.wal_seq == seq))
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

    fn verify_wal_entry_owned(&self, entry: &MutationWalEntry) -> RbRes<bool> {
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

    fn classify_plan_ownership(&self, plan: &Plan) -> RbRes<PlanOwnership> {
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

    fn apply_wal_step(
        &self,
        entry: &MutationWalEntry,
        target: &Path,
        conflict_mode: ConflictMode,
    ) -> RbRes<StepApplyOutcome> {
        validate_target_path(target)?;
        let trusted_after = match entry.intent_state {
            W::RolledBack => return Ok(StepApplyOutcome::no_op()),
            W::Failed => {
                return verify_failed_wal_step(entry, target, conflict_mode);
            }
            // Only the writer's own explicit `after_sha256` is trusted; never
            // infer an earlier entry's output from any subsequent WAL entry's
            // `before_sha256` (an external human edit may have intervened).
            W::Committed | W::Prepared => entry.after_sha256,
        };
        if let Some(before) = entry.before_sha256 {
            self.apply_restore_step(
                entry,
                before,
                trusted_after,
                target,
                conflict_mode,
            )
        } else {
            apply_delete_step(entry, trusted_after, target, conflict_mode)
        }
    }

    fn apply_restore_step(
        &self,
        entry: &MutationWalEntry,
        before: Digest,
        trusted_after: Option<Digest>,
        target: &Path,
        conflict_mode: ConflictMode,
    ) -> RbRes<StepApplyOutcome> {
        // Phase 1: fast read-only pre-check to reject obvious conflicts or
        // idempotent already-restored targets before streaming CAS bytes.
        match probe_symlink_metadata(target)? {
            Some(meta) => {
                if is_unsafe_link_metadata(target, &meta) || !meta.is_file() {
                    return Err(E::UnsafeTargetPath(
                        target.to_path_buf(),
                        "target is not a safe regular file".to_owned(),
                    ));
                }
                let (pre_obs, _) = stream_hash_regular_file(target)?;
                if pre_obs == before {
                    return Ok(StepApplyOutcome::no_op());
                }
                if conflict_mode == ConflictMode::FailClosed
                    && let Some(err) = classify_observed_conflict(
                        entry,
                        target,
                        trusted_after,
                        pre_obs,
                    )
                {
                    return Err(err);
                }
            }
            None => {
                if conflict_mode == ConflictMode::FailClosed {
                    return Err(absent_conflict_err(
                        entry,
                        target,
                        trusted_after,
                    ));
                }
            }
        }

        // Phase 2: stage verified CAS bytes to a private same-dir temp file
        // while `target` remains untouched.
        let tmp = self.stage_cas_restore_tmp(before, target)?;

        // Phase 3 & 4: atomically detach the exact live `target` into a
        // private quarantine name, verify the quarantined inode's exact bytes,
        // and place `tmp` with non-clobbering `hard_link`.
        let res = (|| -> RbRes<StepApplyOutcome> {
            validate_target_path(target)?;
            if let Some(meta) = probe_symlink_metadata(target)?
                && (is_unsafe_link_metadata(target, &meta) || !meta.is_file())
            {
                return Err(E::UnsafeTargetPath(
                    target.to_path_buf(),
                    "target is not a safe regular file".to_owned(),
                ));
            }
            let parent = target_parent(target)?;
            let quarantine = allocate_quarantine_path(parent)?;
            let ctx = QuarantineRestoreCtx {
                entry,
                before,
                trusted_after,
                target,
                conflict_mode,
            };
            match fs::rename(target, &quarantine) {
                Ok(()) => {
                    commit_restore_with_quarantine(&ctx, &tmp, &quarantine)
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    if conflict_mode == ConflictMode::FailClosed {
                        Err(absent_conflict_err(entry, target, trusted_after))
                    } else {
                        commit_staged_tmp_to_absent_target(
                            &tmp,
                            target,
                            trusted_after,
                        )
                    }
                }
                Err(err) => Err(E::Io(err)),
            }
        })();
        if !matches!(&res, Ok(outcome) if outcome.disk_mutated) {
            let _ = remove_readonly_file(&tmp);
        }
        res
    }

    fn ensure_cas_object_ready(&self, digest: Digest) -> RbRes<PathBuf> {
        let cas_path = self.cas.object_path(&digest);
        let cas_ok = matches!(
            probe_symlink_metadata(&cas_path)?,
            Some(m) if !is_unsafe_link_metadata(&cas_path, &m) && m.is_file()
        );
        if !cas_ok {
            return Err(E::MissingCasObject(digest));
        }
        ensure_no_symlink_components(&cas_path)?;
        Ok(cas_path)
    }

    fn stage_cas_restore_tmp(
        &self,
        digest: Digest,
        target: &Path,
    ) -> RbRes<PathBuf> {
        let cas_path = self.ensure_cas_object_ready(digest)?;
        let parent = target_parent(target)?;
        ensure_no_symlink_components(parent)?;
        fs::create_dir_all(parent)?;

        let pid = std::process::id();
        let mut last_err = None;
        for _ in 0..8 {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let nonce = Uuid::now_v7().simple();
            let tmp = target
                .with_file_name(format!(".flw.rb.{pid:x}.{seq:x}.{nonce}.tmp"));
            let w = match create_private_tmp_file(&tmp) {
                Ok(w) => w,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    last_err = Some(err);
                    continue;
                }
                Err(err) => return Err(E::Io(err)),
            };
            let res = (|| -> RbRes<()> {
                let mut w = w;
                let mut r = open_regular_reader(&cas_path)?;
                let (obs, _) = copy_stream_with_sha256(&mut r, Some(&mut w))?;
                drop(r);
                if obs != digest {
                    drop(w);
                    return Err(E::CasIntegrityFailed(digest, obs));
                }
                w.sync_all()?;
                drop(w);
                Ok(())
            })();
            if let Err(err) = res {
                let _ = remove_readonly_file(&tmp);
                return Err(err);
            }
            return Ok(tmp);
        }
        Err(E::Io(last_err.unwrap_or_else(|| {
            io::Error::new(
                io::ErrorKind::AlreadyExists,
                "exhausted restore temp filename retries",
            )
        })))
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

struct QuarantineRestoreCtx<'a> {
    entry: &'a MutationWalEntry,
    before: Digest,
    trusted_after: Option<Digest>,
    target: &'a Path,
    conflict_mode: ConflictMode,
}

fn verify_failed_wal_step(
    entry: &MutationWalEntry,
    target: &Path,
    conflict_mode: ConflictMode,
) -> RbRes<StepApplyOutcome> {
    if conflict_mode == ConflictMode::PreserveCurrentCopy {
        return Ok(StepApplyOutcome::no_op());
    }
    let exists = probe_symlink_metadata(target)?.is_some();
    if let Some(before) = entry.before_sha256 {
        if !exists {
            return Err(external_err(target, Some(before), "<absent>"));
        }
        let (obs, _) = stream_hash_regular_file(target)?;
        check_digest(target, true, Some(before), obs)?;
    } else if exists {
        return Err(external_err(target, None, "<present>"));
    }
    Ok(StepApplyOutcome::no_op())
}

fn classify_observed_conflict(
    entry: &MutationWalEntry,
    target: &Path,
    trusted_after: Option<Digest>,
    obs: Digest,
) -> Option<RollbackError> {
    match (entry.intent_state, trusted_after) {
        (_, Some(exp)) if exp == obs => None,
        (W::Prepared, None) => Some(E::PreparedContentUnverified {
            task_id: entry.task_id.as_str().to_owned(),
            wal_seq: entry.wal_seq.as_u64(),
            path: target.to_path_buf(),
            observed: obs.to_hex(),
        }),
        (_, exp) => Some(external_err(target, exp, &obs.to_hex())),
    }
}

fn absent_conflict_err(
    entry: &MutationWalEntry,
    target: &Path,
    trusted_after: Option<Digest>,
) -> RollbackError {
    if entry.intent_state == W::Prepared && trusted_after.is_none() {
        E::PreparedContentUnverified {
            task_id: entry.task_id.as_str().to_owned(),
            wal_seq: entry.wal_seq.as_u64(),
            path: target.to_path_buf(),
            observed: "<absent>".to_owned(),
        }
    } else {
        external_err(target, trusted_after, "<absent>")
    }
}

fn target_parent(target: &Path) -> RbRes<&Path> {
    target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            E::UnsafeTargetPath(target.to_path_buf(), "no parent".to_owned())
        })
}

#[cfg(unix)]
fn sync_parent_dir(target: &Path) -> io::Result<()> {
    if let Some(p) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        sync_dir_if_unix(p)?;
    }
    Ok(())
}

fn allocate_quarantine_path(parent: &Path) -> RbRes<PathBuf> {
    let pid = std::process::id();
    for _ in 0..8 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nonce = Uuid::now_v7().simple();
        let cand = parent.join(format!(".flw.q.{pid:x}.{seq:x}.{nonce}.tmp"));
        if probe_symlink_metadata(&cand)?.is_none() {
            return Ok(cand);
        }
    }
    Err(E::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted quarantine filename retries",
    )))
}

fn hash_quarantined_regular_file(
    quarantine: &Path,
    target: &Path,
) -> RbRes<Digest> {
    let lmeta = fs::symlink_metadata(quarantine)?;
    if is_unsafe_link_metadata(quarantine, &lmeta) || !lmeta.is_file() {
        return Err(E::UnsafeTargetPath(
            target.to_path_buf(),
            "target is not a safe regular file".to_owned(),
        ));
    }
    #[cfg(windows)]
    let mut file = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ (0x1) | FILE_SHARE_DELETE (0x4): deliberately omits
        // FILE_SHARE_WRITE (0x2) so any external writer holding an active write
        // handle triggers ERROR_SHARING_VIOLATION and fails closed.
        const SHARE_READ_DELETE: u32 = 0x1 | 0x4;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).share_mode(SHARE_READ_DELETE);
        fs::open_with(quarantine, &opts)?
    };
    #[cfg(not(windows))]
    let mut file = open_regular_reader(quarantine).map_err(|err| {
        if err.kind() == io::ErrorKind::InvalidInput {
            E::UnsafeTargetPath(target.to_path_buf(), err.to_string())
        } else {
            E::Io(err)
        }
    })?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(E::UnsafeTargetPath(
            target.to_path_buf(),
            "quarantined target is not a regular file".to_owned(),
        ));
    }
    let (obs, _) = copy_stream_with_sha256(&mut file, None)?;
    drop(file);
    Ok(obs)
}

fn unlink_hard_link_preserving_readonly(
    unlink_path: &Path,
    surviving_link: &Path,
) -> io::Result<()> {
    #[cfg(windows)]
    let was_readonly = fs::symlink_metadata(unlink_path).is_ok_and(|m| {
        !is_unsafe_link_metadata(unlink_path, &m)
            && m.is_file()
            && m.permissions().readonly()
    });
    let res = remove_readonly_file(unlink_path);
    #[cfg(windows)]
    if was_readonly
        && let Ok(meta) = fs::symlink_metadata(surviving_link)
        && !is_unsafe_link_metadata(surviving_link, &meta)
        && meta.is_file()
    {
        let mut perms = meta.permissions();
        perms.set_readonly(true);
        let _ = fs::set_permissions(surviving_link, perms);
    }
    #[cfg(not(windows))]
    let _ = surviving_link;
    res
}

fn best_effort_sync_file(path: &Path) {
    #[cfg(windows)]
    let file = {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true);
        fs::open_with(path, &opts)
    };
    #[cfg(not(windows))]
    let file = fs::open(path);
    if let Ok(f) = file {
        let _ = f.sync_all();
    }
}

fn is_hard_link_unsupported(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        err.kind() == io::ErrorKind::Unsupported
            || matches!(err.raw_os_error(), Some(1 | 50))
    }
    #[cfg(not(windows))]
    {
        err.kind() == io::ErrorKind::Unsupported
    }
}

fn restore_quarantine_strict(
    quarantine: &Path,
    target: &Path,
) -> io::Result<()> {
    match fs::hard_link(quarantine, target) {
        Ok(()) => {
            let _ = unlink_hard_link_preserving_readonly(quarantine, target);
            #[cfg(unix)]
            let _ = sync_parent_dir(target);
            Ok(())
        }
        Err(err) if is_hard_link_unsupported(&err) => {
            if matches!(probe_symlink_metadata(target), Ok(None))
                && fs::rename(quarantine, target).is_ok()
            {
                #[cfg(unix)]
                let _ = sync_parent_dir(target);
                return Ok(());
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

fn restore_quarantine_or_preserve(
    wal_seq: WalSeq,
    quarantine: &Path,
    target: &Path,
    observed_sha256: Digest,
) {
    if let Err(err) = restore_quarantine_strict(quarantine, target)
        && err.kind() == io::ErrorKind::AlreadyExists
    {
        let _ = promote_quarantine_to_conflict_copy(
            wal_seq,
            target,
            quarantine,
            observed_sha256,
        );
    }
}

fn restore_quarantine_after_probe_err(quarantine: &Path, target: &Path) {
    let is_regular = matches!(
        probe_symlink_metadata(quarantine),
        Ok(Some(m)) if !is_unsafe_link_metadata(quarantine, &m) && m.is_file()
    );
    if is_regular {
        if let Err(err) = restore_quarantine_strict(quarantine, target)
            && err.kind() == io::ErrorKind::AlreadyExists
        {
            let _ = link_quarantine_to_conflict_copy_path(target, quarantine);
        }
    } else if matches!(probe_symlink_metadata(target), Ok(None)) {
        let _ = fs::rename(quarantine, target);
        #[cfg(unix)]
        let _ = sync_parent_dir(target);
    }
}

fn commit_staged_tmp_to_absent_target(
    tmp: &Path,
    target: &Path,
    trusted_after: Option<Digest>,
) -> RbRes<StepApplyOutcome> {
    match fs::hard_link(tmp, target) {
        Ok(()) => {
            let _ = remove_readonly_file(tmp);
            #[cfg(unix)]
            sync_parent_dir(target)?;
            Ok(StepApplyOutcome {
                disk_mutated: true,
                preserved_copy: None,
            })
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            Err(external_err(target, trusted_after, "<concurrent-write>"))
        }
        Err(err) => Err(E::Io(err)),
    }
}

fn commit_restore_with_quarantine(
    ctx: &QuarantineRestoreCtx<'_>,
    tmp: &Path,
    quarantine: &Path,
) -> RbRes<StepApplyOutcome> {
    let obs = match hash_quarantined_regular_file(quarantine, ctx.target) {
        Ok(obs) => obs,
        Err(err) => {
            restore_quarantine_after_probe_err(quarantine, ctx.target);
            return Err(err);
        }
    };
    if obs == ctx.before {
        return match restore_quarantine_strict(quarantine, ctx.target) {
            Ok(()) => Ok(StepApplyOutcome::no_op()),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let _ = remove_readonly_file(quarantine);
                Err(external_err(
                    ctx.target,
                    ctx.trusted_after,
                    "<concurrent-write>",
                ))
            }
            Err(err) => Err(E::Io(err)),
        };
    }

    if let Some(conflict_err) = classify_observed_conflict(
        ctx.entry,
        ctx.target,
        ctx.trusted_after,
        obs,
    ) {
        return match ctx.conflict_mode {
            ConflictMode::FailClosed => {
                restore_quarantine_or_preserve(
                    ctx.entry.wal_seq,
                    quarantine,
                    ctx.target,
                    obs,
                );
                Err(conflict_err)
            }
            ConflictMode::PreserveCurrentCopy => {
                let copy = match promote_quarantine_to_conflict_copy(
                    ctx.entry.wal_seq,
                    ctx.target,
                    quarantine,
                    obs,
                ) {
                    Ok(copy) => copy,
                    Err(err) => {
                        let _ =
                            restore_quarantine_strict(quarantine, ctx.target);
                        return Err(err);
                    }
                };
                match fs::hard_link(tmp, ctx.target) {
                    Ok(()) => {
                        let _ = remove_readonly_file(tmp);
                        #[cfg(unix)]
                        sync_parent_dir(ctx.target)?;
                        Ok(StepApplyOutcome {
                            disk_mutated: true,
                            preserved_copy: Some(copy),
                        })
                    }
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                        Err(external_err(
                            ctx.target,
                            ctx.trusted_after,
                            "<concurrent-write>",
                        ))
                    }
                    Err(err) => {
                        let _ = restore_quarantine_strict(
                            &copy.copy_path,
                            ctx.target,
                        );
                        Err(E::Io(err))
                    }
                }
            }
        };
    }

    match fs::hard_link(tmp, ctx.target) {
        Ok(()) => {
            let _ = remove_readonly_file(tmp);
            let _ = remove_readonly_file(quarantine);
            #[cfg(unix)]
            sync_parent_dir(ctx.target)?;
            Ok(StepApplyOutcome {
                disk_mutated: true,
                preserved_copy: None,
            })
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let _ = remove_readonly_file(quarantine);
            Err(external_err(
                ctx.target,
                ctx.trusted_after,
                "<concurrent-write>",
            ))
        }
        Err(err) => {
            let _ = restore_quarantine_strict(quarantine, ctx.target);
            Err(E::Io(err))
        }
    }
}

fn apply_delete_step(
    entry: &MutationWalEntry,
    trusted_after: Option<Digest>,
    target: &Path,
    conflict_mode: ConflictMode,
) -> RbRes<StepApplyOutcome> {
    let Some(meta) = probe_symlink_metadata(target)? else {
        return Ok(StepApplyOutcome::no_op());
    };
    if is_unsafe_link_metadata(target, &meta) || !meta.is_file() {
        return Err(E::UnsafeTargetPath(
            target.to_path_buf(),
            "target is not a safe regular file".to_owned(),
        ));
    }
    // Phase 1 read-only pre-check: reject already-modified or unverified
    // `FailClosed` targets without renaming `target` into a transient
    // quarantine file (preventing crash-stranded `.flw.q.*` files from looking
    // absent on restart).
    if conflict_mode == ConflictMode::FailClosed {
        let (pre_obs, _) = stream_hash_regular_file(target)?;
        if let Some(err) =
            classify_observed_conflict(entry, target, trusted_after, pre_obs)
        {
            return Err(err);
        }
    }
    let parent = target_parent(target)?;
    ensure_no_symlink_components(parent)?;
    let quarantine = allocate_quarantine_path(parent)?;
    match fs::rename(target, &quarantine) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(StepApplyOutcome::no_op());
        }
        Err(err) => return Err(E::Io(err)),
    }

    let obs = match hash_quarantined_regular_file(&quarantine, target) {
        Ok(obs) => obs,
        Err(err) => {
            restore_quarantine_after_probe_err(&quarantine, target);
            return Err(err);
        }
    };
    if let Some(conflict_err) =
        classify_observed_conflict(entry, target, trusted_after, obs)
    {
        return match conflict_mode {
            ConflictMode::FailClosed => {
                restore_quarantine_or_preserve(
                    entry.wal_seq,
                    &quarantine,
                    target,
                    obs,
                );
                Err(conflict_err)
            }
            ConflictMode::PreserveCurrentCopy => {
                let copy = match promote_quarantine_to_conflict_copy(
                    entry.wal_seq,
                    target,
                    &quarantine,
                    obs,
                ) {
                    Ok(copy) => copy,
                    Err(err) => {
                        let _ = restore_quarantine_strict(&quarantine, target);
                        return Err(err);
                    }
                };
                Ok(StepApplyOutcome {
                    disk_mutated: true,
                    preserved_copy: Some(copy),
                })
            }
        };
    }

    remove_readonly_file(&quarantine)?;
    #[cfg(unix)]
    sync_parent_dir(target)?;
    Ok(StepApplyOutcome {
        disk_mutated: true,
        preserved_copy: None,
    })
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> &str {
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    if end == 0 { "file" } else { &input[..end] }
}

fn link_quarantine_to_conflict_copy_path(
    target: &Path,
    quarantine: &Path,
) -> RbRes<PathBuf> {
    let parent = target_parent(target)?;
    ensure_no_symlink_components(parent)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            E::UnsafeTargetPath(
                target.to_path_buf(),
                "invalid file name".to_owned(),
            )
        })?;
    let truncated_stem = truncate_utf8_bytes(file_name, 120);
    let ts = current_epoch_ms().max(0);
    let pid = std::process::id();
    let mut last_err = None;
    for _ in 0..8 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let copy_name =
            format!("{truncated_stem}.flowy-conflict.{ts}.{pid:x}.{seq:x}.bak");
        let copy_path = parent.join(copy_name);
        match fs::hard_link(quarantine, &copy_path) {
            Ok(()) => {
                best_effort_sync_file(&copy_path);
                let _ = unlink_hard_link_preserving_readonly(
                    quarantine, &copy_path,
                );
                #[cfg(unix)]
                sync_parent_dir(target)?;
                return Ok(copy_path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
            }
            Err(err) => return Err(E::Io(err)),
        }
    }
    Err(E::Io(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted conflict copy filename retries",
        )
    })))
}

fn promote_quarantine_to_conflict_copy(
    wal_seq: WalSeq,
    target: &Path,
    quarantine: &Path,
    observed_sha256: Digest,
) -> RbRes<PreservedConflictCopy> {
    let copy_path = link_quarantine_to_conflict_copy_path(target, quarantine)?;
    Ok(PreservedConflictCopy {
        wal_seq,
        target_path: target.to_path_buf(),
        copy_path,
        observed_sha256,
    })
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
        let (observed, _) = stream_hash_regular_file(target)?;
        if observed != expected_before {
            return Err(external_err(
                target,
                Some(expected_before),
                &observed.to_hex(),
            ));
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

fn external_err(p: &Path, exp: Option<Digest>, obs: &str) -> RollbackError {
    let expected = exp.map_or_else(|| "<absent>".into(), |d| d.to_hex());
    E::TargetModifiedExternally {
        path: p.to_path_buf(),
        expected,
        observed: obs.to_owned(),
    }
}

fn check_digest(
    p: &Path,
    strict: bool,
    exp: Option<Digest>,
    obs: Digest,
) -> RbRes<()> {
    if (strict && exp != Some(obs)) || exp.is_some_and(|e| e != obs) {
        return Err(external_err(p, exp, &obs.to_hex()));
    }
    Ok(())
}

fn validate_target_path(path: &Path) -> RbRes<()> {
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
