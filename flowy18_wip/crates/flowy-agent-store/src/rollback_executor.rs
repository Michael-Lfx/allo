//! Crash-resumable 5-step rollback executor backed by `rollback_plans` and `mutation_wal`.
//!
//! Host-only undo surface invoked exclusively by explicit user commands; never
//! registered as a model-callable tool. Steps: (1) plan WAL -> (2) verify target
//! current `sha256` -> (3) stage immutable CAS to same-dir `.tmp` -> (4) `fsync`,
//! close handle, atomic `rename` -> (5) mark `rolled_back` & advance plan.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_core::fs;
use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::{Connection, OptionalExtension, Params, params};
use thiserror::Error;
use uuid::Uuid;

use crate::cas_store::CasStore;
use crate::ids::{ContentDigest, TaskId, VolumeFileId, WalSeq};
#[cfg(unix)]
use crate::local_file_io::sync_dir_if_unix;
use crate::local_file_io::{
    copy_stream_with_sha256, create_private_tmp_file, current_epoch_ms,
    ensure_no_reparse_ancestors, from_db_u64, is_unsafe_link_metadata,
    lexical_path_is_under_root, open_regular_reader, probe_symlink_metadata,
    remove_readonly_file, sql_exec, stream_hash_regular_file, to_db_u64,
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
const SQL_RB: &str = "UPDATE mutation_wal SET intent_state = ?1 WHERE task_id = ?2 AND wal_seq = ?3";
const SQL_ST: &str = "UPDATE rollback_plans SET current_wal_seq = ?1, state = ?2, last_error = ?3, updated_at_ms = ?4 WHERE plan_id = ?5";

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RollbackStepOutcome {
    Stepped {
        plan: RollbackPlanRecord,
        wal_seq: WalSeq,
        target_path: PathBuf,
        disk_mutated: bool,
    },
    AlreadyCompleted(RollbackPlanRecord),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackReport {
    pub plan: RollbackPlanRecord,
    pub steps_executed: usize,
    pub files_mutated: usize,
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
    pub fn record_prepared_mutation(
        &self,
        tid: &TaskId,
        target: &Path,
        volume_file_id: Option<VolumeFileId>,
    ) -> RbRes<MutationWalEntry> {
        validate_target_path(target)?;
        let target_path = target.to_string_lossy().into_owned();
        if probe_symlink_metadata(target)?.is_some() {
            let (_, entry) = self.cas.commit_file_backup_with_tx(
                target,
                QuotaReservationKind::RollbackPinned,
                |tx, rec, cas_root_key, now| {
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
            )?;
            return Ok(entry);
        }
        let now = current_epoch_ms();
        Ok(self.store().with_short_write_tx(|tx| {
            let latest = tx.latest_wal_seq(tid)?;
            let entry = MutationWalEntry {
                task_id: tid.clone(),
                wal_seq: latest.next_for_task(tid)?,
                target_path,
                before_sha256: None,
                after_sha256: None,
                intent_state: W::Prepared,
                volume_file_id,
                recorded_at_ms: now,
            };
            tx.append_mutation_wal(&entry)?;
            Ok(entry)
        })?)
    }

    pub fn commit_mutation(
        &self,
        tid: &TaskId,
        seq: WalSeq,
        after: Digest,
    ) -> RbRes<()> {
        let (hex, seq_db) = (after.to_hex(), to_db_u64(seq.as_u64()));
        let (done, prep) = (W::Committed.as_db_str(), W::Prepared.as_db_str());
        let args = params![done, &hex, tid.as_str(), seq_db, prep];
        let rows = self
            .store()
            .with_short_write_tx(|tx| sql_exec(&tx.tx, SQL_WAL, args))?;
        if rows != 1 {
            let (task_key, seq_num) = (tid.as_str().into(), seq.as_u64());
            return Err(E::MutationNotPrepared(task_key, seq_num));
        }
        Ok(())
    }

    /// Marks an uncommitted `Prepared` WAL entry as `Failed` when the guarded
    /// write fails before mutating disk so no orphan `Prepared` row lingers.
    pub fn abort_prepared_mutation(
        &self,
        tid: &TaskId,
        seq: WalSeq,
    ) -> RbRes<()> {
        let seq_db = to_db_u64(seq.as_u64());
        let (failed, prep) = (W::Failed.as_db_str(), W::Prepared.as_db_str());
        let args = params![failed, tid.as_str(), seq_db, prep];
        let rows = self
            .store()
            .with_short_write_tx(|tx| sql_exec(&tx.tx, SQL_ABORT_WAL, args))?;
        if rows != 1 {
            let (task_key, seq_num) = (tid.as_str().into(), seq.as_u64());
            return Err(E::MutationNotPrepared(task_key, seq_num));
        }
        Ok(())
    }

    /// Step 1: Persists a crash-resumable rollback plan down to `target`.
    pub fn plan_rollback(&self, tid: &TaskId, target: WalSeq) -> RbRes<Plan> {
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
    pub fn execute_next_step(&self, plan_id: &str) -> RbRes<O> {
        let mut plan = match self.prepare_step(plan_id)? {
            StepPrep::Active(p) => p,
            StepPrep::Done(p) => return Ok(O::AlreadyCompleted(p)),
        };
        let entry = self
            .store()
            .list_mutation_wal(&plan.task_id)?
            .into_iter()
            .find(|item| item.wal_seq == plan.current_wal_seq);
        let Some(entry) = entry else {
            let t = plan.task_id.as_str().into();
            let err = E::MissingWalEntry(t, plan.current_wal_seq.as_u64());
            self.mark_failed(&mut plan, &err.to_string())?;
            return Err(err);
        };
        let target_path = PathBuf::from(&entry.target_path);
        let disk_mutated = match self.apply_wal_step(&entry, &target_path) {
            Ok(m) => m,
            Err(err) => {
                let _ = self.mark_failed(&mut plan, &err.to_string());
                return Err(err);
            }
        };
        let prev = plan.current_wal_seq.as_u64().saturating_sub(1);
        plan.current_wal_seq = WalSeq::new(prev);
        let done = plan.current_wal_seq <= plan.target_wal_seq;
        plan.state = if done { S::Completed } else { S::InProgress };
        plan.last_error = None;
        plan.updated_at_ms = current_epoch_ms();
        let rb = W::RolledBack.as_db_str();
        let e_db = to_db_u64(entry.wal_seq.as_u64());
        self.store().with_short_write_tx(|tx| {
            sql_exec(&tx.tx, SQL_RB, params![rb, plan.task_id.as_str(), e_db])?;
            save_plan_state(&tx.tx, &plan)
        })?;
        Ok(O::Stepped {
            plan,
            wal_seq: entry.wal_seq,
            target_path,
            disk_mutated,
        })
    }

    pub fn execute_plan(&self, plan_id: &str) -> RbRes<RollbackReport> {
        let (mut steps_executed, mut files_mutated) = (0_usize, 0_usize);
        loop {
            let plan = match self.execute_next_step(plan_id)? {
                O::Stepped {
                    plan, disk_mutated, ..
                } => {
                    steps_executed += 1;
                    files_mutated += usize::from(disk_mutated);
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
        let ws_root = self.cas.workspace_root();
        let mut outcome = RollbackResumeReport::default();
        for plan in self.list_incomplete_plans()? {
            if let Some(root) = ws_root {
                match self.plan_belongs_to_workspace(&plan.task_id, root) {
                    Ok(true) => {}
                    Ok(false) => continue,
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

    fn plan_belongs_to_workspace(
        &self,
        task_id: &TaskId,
        workspace_root: &Path,
    ) -> RbRes<bool> {
        let entries = self.store().list_mutation_wal(task_id)?;
        if entries.is_empty() {
            return Ok(false);
        }
        if validate_absolute_lexical_path(workspace_root).is_err()
            || ensure_no_symlink_components(workspace_root).is_err()
            || ensure_no_reparse_ancestors(workspace_root).is_err()
        {
            return Ok(false);
        }
        let root_str = workspace_root.to_string_lossy();
        for entry in &entries {
            let target = Path::new(&entry.target_path);
            if validate_absolute_lexical_path(target).is_err()
                || !lexical_path_is_under_root(&entry.target_path, &root_str)
                || ensure_no_symlink_components(target).is_err()
                || ensure_no_reparse_ancestors(target).is_err()
            {
                return Ok(false);
            }
        }
        Ok(true)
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
    ) -> RbRes<bool> {
        validate_target_path(target)?;
        let exp = entry.after_sha256;
        let exists = probe_symlink_metadata(target)?.is_some();
        let strict = match entry.intent_state {
            W::RolledBack => return Ok(false),
            W::Failed => {
                if let Some(before) = entry.before_sha256 {
                    let (obs, _) = stream_hash_regular_file(target)?;
                    check_digest(target, true, Some(before), obs)?;
                } else if exists {
                    return Err(external_err(target, None, "<present>"));
                }
                return Ok(false);
            }
            W::Committed => true,
            W::Prepared => false,
        };
        if exists {
            let (obs, _) = stream_hash_regular_file(target)?;
            if entry.before_sha256 == Some(obs) {
                return Ok(false);
            }
            check_digest(target, strict, exp, obs)?;
        } else if entry.before_sha256.is_none() {
            return Ok(false);
        } else if strict {
            return Err(external_err(target, exp, "<absent>"));
        }
        if let Some(before) = entry.before_sha256 {
            self.restore_from_cas_atomic(before, target)?;
        } else {
            remove_readonly_file(target)?;
            #[cfg(unix)]
            if let Some(p) =
                target.parent().filter(|p| !p.as_os_str().is_empty())
            {
                sync_dir_if_unix(p)?;
            }
        }
        Ok(true)
    }

    fn restore_from_cas_atomic(
        &self,
        digest: Digest,
        target: &Path,
    ) -> RbRes<()> {
        let cas_path = self.cas.object_path(&digest);
        let cas_ok = matches!(
            probe_symlink_metadata(&cas_path)?,
            Some(m) if !is_unsafe_link_metadata(&cas_path, &m) && m.is_file()
        );
        if !cas_ok {
            return Err(E::MissingCasObject(digest));
        }
        ensure_no_symlink_components(&cas_path)?;
        let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
        let Some(parent) = parent else {
            return Err(E::UnsafeTargetPath(target.into(), "no parent".into()));
        };
        ensure_no_symlink_components(parent)?;
        fs::create_dir_all(parent)?;

        let (seq, pid) =
            (TMP_SEQ.fetch_add(1, Ordering::Relaxed), std::process::id());
        let tmp = target.with_file_name(format!(".flw.rb.{pid:x}.{seq:x}.tmp"));
        let res = (|| -> RbRes<()> {
            let mut r = open_regular_reader(&cas_path)?;
            let mut w = create_private_tmp_file(&tmp)?;
            let (obs, _) = copy_stream_with_sha256(&mut r, Some(&mut w))?;
            drop(r);
            if obs != digest {
                drop(w);
                return Err(E::CasIntegrityFailed(digest, obs));
            }
            w.sync_all()?;
            drop(w);
            validate_target_path(target)?;
            fs::rename(&tmp, target)?;
            #[cfg(unix)]
            sync_dir_if_unix(parent)?;
            Ok(())
        })();
        if res.is_err() {
            let _ = remove_readonly_file(&tmp);
        }
        res
    }

    fn mark_failed(&self, plan: &mut Plan, err: &str) -> StoreResult<()> {
        plan.state = S::Failed;
        plan.last_error = Some(err.to_owned());
        plan.updated_at_ms = current_epoch_ms();
        self.store()
            .with_short_write_tx(|tx| save_plan_state(&tx.tx, plan))
    }
}

fn save_plan_state(c: &Connection, p: &Plan) -> StoreResult<()> {
    let s = to_db_u64(p.current_wal_seq.as_u64());
    let st = p.state.as_db_str();
    let a =
        params![s, st, p.last_error.as_deref(), p.updated_at_ms, &p.plan_id];
    sql_exec(c, SQL_ST, a)?;
    Ok(())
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
