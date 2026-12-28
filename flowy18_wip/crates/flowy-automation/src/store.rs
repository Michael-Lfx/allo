//! SQLite automation and occurrence store.
//!
//! Each primary table has a technical `id` key and a public UUID column. A database
//! at the previous version is migrated in place; one this version does not
//! recognise is moved aside and replaced with an empty one.

mod occurrences;
use flowy_core::fs;
use std::collections::HashMap;
use std::error::Error;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::types::Type;
use rusqlite::{Connection, Params, Row, params};

use crate::model::{
    Access, Action, Automation, AutomationId, Grant, PausedReason, Run, RunId,
    RunStatus, now_ms,
};

const SCHEMA_VERSION: i32 = 4;
const LEGACY_SCHEMA_VERSION: i32 = 2;
const SCHEMA: &str = "
BEGIN;
CREATE TABLE automations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    automation_id TEXT NOT NULL UNIQUE,
    conversation_id TEXT NOT NULL,
    title TEXT NOT NULL,
    action TEXT NOT NULL,
    trigger TEXT NOT NULL,
    access TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    paused_reason TEXT,
    grant_json TEXT,
    next_run_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    context_scope_json TEXT
);
CREATE INDEX automations_due ON automations (enabled, next_run_at_ms);
CREATE INDEX automations_by_conversation ON automations (conversation_id);
CREATE TABLE runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL UNIQUE,
    automation_id TEXT NOT NULL,
    status TEXT NOT NULL,
    work_id TEXT,
    created_at_ms INTEGER NOT NULL,
    started_at_ms INTEGER,
    finished_at_ms INTEGER,
    error TEXT,
    output TEXT,
    delivered_at_ms INTEGER
);
CREATE INDEX runs_by_automation ON runs (automation_id, created_at_ms);
PRAGMA user_version = 4;
COMMIT;
";

/// v2 -> v3. Existing automations count as confirmed (their grant is built
/// in Rust afterwards) and a disabled one was paused by the user. Finished
/// runs are marked delivered so nothing from before the upgrade is written
/// back to a conversation.
const MIGRATE_V2_TO_V3: &str = "
ALTER TABLE automations ADD COLUMN paused_reason TEXT;
ALTER TABLE automations ADD COLUMN grant_json TEXT;
ALTER TABLE runs ADD COLUMN output TEXT;
ALTER TABLE runs ADD COLUMN delivered_at_ms INTEGER;
UPDATE automations SET paused_reason =
    CASE WHEN enabled = 1 THEN NULL ELSE 'user' END;
UPDATE runs SET delivered_at_ms = finished_at_ms
    WHERE finished_at_ms IS NOT NULL;
";

/// v3 -> v4. Legacy automations keep NULL scope and are hidden/denied by the
/// host until explicitly replaced; ownership is never guessed from the
/// current Router directory.
const MIGRATE_V3_TO_V4: &str =
    "ALTER TABLE automations ADD COLUMN context_scope_json TEXT;";

const AUTOMATION_COLUMNS: &str = "automation_id, conversation_id, title, action, \
    trigger, access, enabled, paused_reason, grant_json, next_run_at_ms, \
    created_at_ms, updated_at_ms, context_scope_json";
const RUN_COLUMNS: &str = "run_id, automation_id, status, work_id, \
    created_at_ms, started_at_ms, finished_at_ms, error, output, \
    delivered_at_ms";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("automation requires host-bound authorization")]
    HostBound,
    #[error("automation database: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("automation record: {0}")]
    Json(#[from] serde_json::Error),
    #[error("automation database file: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Schedule(#[from] crate::schedule::ScheduleError),
}

// During rapid re-login both workers can own a connection to one file.
// Share revision notifications and task leases through the last write-back.
// Never reuse an activity registry across different databases.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Lease {
    Execution(AutomationId),
    Trial(AutomationId),
}
#[derive(Default)]
struct Activity {
    database: Option<PathBuf>,
    live: Mutex<std::collections::HashSet<Lease>>,
    revision: AtomicU64,
}

impl Activity {
    fn for_database(path: &Path) -> Result<Arc<Self>, StoreError> {
        static FILES: LazyLock<Mutex<HashMap<PathBuf, Weak<Activity>>>> =
            LazyLock::new(Mutex::default);
        let key = fs::canonicalize(path)?;
        let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
        files.retain(|_, activity| activity.strong_count() != 0);
        if let Some(activity) = files.get(&key).and_then(Weak::upgrade) {
            return Ok(activity);
        }
        let activity = Arc::new(Self {
            database: Some(key.clone()),
            ..Self::default()
        });
        files.insert(key, Arc::downgrade(&activity));
        drop(files);
        Ok(activity)
    }

    fn live(&self) -> MutexGuard<'_, std::collections::HashSet<Lease>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct LiveRun {
    activity: Arc<Activity>,
    task: Lease,
    _lock: Option<File>,
}

impl Drop for LiveRun {
    fn drop(&mut self) {
        self.activity.live().remove(&self.task);
    }
}

/// Keep the owner even when the grant is revoked. Existing v4 rows
/// contain either a bare grant or NULL, neither of which proves ownership.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum Authorization {
    Bound {
        owner_key: String,
        grant: Option<Grant>,
    },
    Legacy(Grant),
}

pub struct AutomationStore {
    conn: Mutex<Connection>,
    data_version: AtomicU64,
    activity: Arc<Activity>,
}

const PENDING: &str = "status = 'interrupted' AND delivered_at_ms IS NULL
    AND run_id NOT IN (SELECT run_id FROM invalidated_interruptions)";

impl std::fmt::Debug for AutomationStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AutomationStore")
    }
}

pub(crate) fn open_sqlite(path: &Path) -> rusqlite::Result<Connection> {
    let open_path = flowy_core::persistence::windows_extended_path(path);
    #[expect(
        clippy::disallowed_methods,
        reason = "open_sqlite normalizes path via flowy_core::persistence::windows_extended_path"
    )]
    Connection::open(open_path)
}

impl AutomationStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut conn = open_sqlite(path)?;
        let version = user_version(&conn).ok();
        match version {
            Some(LEGACY_SCHEMA_VERSION) => {
                // One transaction across both steps: a transient failure
                // leaves the valid v2 file untouched and is surfaced, never
                // mistaken for an unknown database that should be replaced.
                migrate_v2_to_v4(&mut conn)?;
                return Self::init(conn, Activity::for_database(path)?);
            }
            Some(3) => {
                migrate_v3_to_v4(&mut conn)?;
                return Self::init(conn, Activity::for_database(path)?);
            }
            _ => {}
        }
        // An unreadable file counts as unknown and is kept as a backup.
        if !is_current_or_empty(&conn).unwrap_or(false) {
            drop(conn);
            let backup = backup_path(path);
            fs::rename(path, &backup)?;
            conn = open_sqlite(path)?;
        }
        Self::init(conn, Activity::for_database(path)?)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?, Arc::default())
    }

    fn init(
        conn: Connection,
        activity: Arc<Activity>,
    ) -> Result<Self, StoreError> {
        if user_version(&conn)? == 0 {
            conn.execute_batch(SCHEMA)?;
        }
        // An edit must durably invalidate pending cards without inventing a
        // delivery timestamp or removing their original run from history.
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS invalidated_interruptions (
                run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE
             );",
        )?;
        conn.execute_batch(occurrences::SCHEMA)?;
        // A host-bound grant is an envelope, not a legacy Grant. Until
        // this host can validate its owner and exact trial, leave both
        // the definition and its history exclusively to the owning host.
        conn.execute_batch(
            "CREATE TEMP TABLE host_owner(key TEXT PRIMARY KEY); CREATE TEMP VIEW local_automations AS SELECT * FROM automations
             WHERE CASE WHEN json_valid(grant_json)
                 THEN json_type(grant_json, '$.owner_key') IS NULL OR json_extract(grant_json, '$.owner_key') IN (SELECT key FROM host_owner) ELSE 1 END;
             CREATE TEMP VIEW local_runs AS SELECT * FROM runs
             WHERE automation_id NOT IN (
                SELECT automation_id FROM automations
                EXCEPT SELECT automation_id FROM local_automations
             );",
        )?;
        activity.revision.fetch_add(1, Ordering::Release);
        Ok(Self {
            data_version: AtomicU64::new(conn.pragma_query_value(
                None,
                "data_version",
                |row| row.get(0),
            )?),
            conn: Mutex::new(conn),
            activity,
        })
    }

    /// Monotonic counter bumped whenever any run record changes state on disk.
    /// SQLite `data_version` is connection-local. A change catches commits
    /// from another process without scanning every automation on idle polls.
    #[must_use]
    pub fn runs_revision(&self) -> u64 {
        if self.activity.database.is_some()
            && let Ok(conn) = self.conn.try_lock()
            && let Ok(version) =
                conn.pragma_query_value(None, "data_version", |row| row.get(0))
            && self.data_version.swap(version, Ordering::Relaxed) != version
        {
            self.bump_runs_revision();
        }
        self.activity.revision.load(Ordering::Acquire)
    }

    fn bump_runs_revision(&self) {
        self.activity.revision.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn try_lease(&self, run: &Run) -> Option<LiveRun> {
        self.try_lock_task(run.automation_id).unwrap_or_else(|error| {
            tracing::warn!(kind = ?error.kind(), "automation lease unavailable");
            None
        })
    }

    fn try_lock_task(
        &self,
        task: AutomationId,
    ) -> std::io::Result<Option<LiveRun>> {
        self.try_lock(Lease::Execution(task))
    }
    /// Held past execution until the exact callback commits or is revoked.
    pub(crate) fn reserve_trial(
        &self,
        task: AutomationId,
    ) -> Result<Option<LiveRun>, StoreError> {
        Ok(self.try_lock(Lease::Trial(task))?)
    }
    fn try_lock(&self, task: Lease) -> std::io::Result<Option<LiveRun>> {
        // Never unlink the lock file: another process could still own its
        // original inode. The OS releases the lease on crash or close.
        let lock = if let Some(database) = &self.activity.database {
            let path = database.with_added_extension(match task {
                Lease::Execution(id) => format!("{id}.lock"),
                Lease::Trial(id) => format!("{id}.trial.lock"),
            });
            let file = fs::open_with(
                path,
                OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .read(true)
                    .write(true),
            )?;
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(error)) => return Err(error),
            }
            Some(file)
        } else {
            None
        };
        let mut live = self.activity.live();
        if !live.insert(task) {
            return Ok(None);
        }

        drop(live);
        Ok(Some(LiveRun {
            activity: Arc::clone(&self.activity),
            task,
            _lock: lock,
        }))
    }

    pub(crate) fn pending_interruptions(
        &self,
        conversation: &str,
    ) -> Result<Vec<Run>, StoreError> {
        self.runs(
            &format!(
                "WHERE {PENDING} AND automation_id IN
            (SELECT automation_id FROM automations WHERE conversation_id = ?1)
            ORDER BY created_at_ms, id"
            ),
            [conversation],
        )
    }

    pub(crate) fn is_interruption_pending(&self, id: RunId) -> bool {
        self.lock().query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM local_runs WHERE {PENDING} AND run_id = ?1)"),
            [id.to_string()], |row| row.get(0),
        ).unwrap_or(false)
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Inserts or replaces the automation. The owning conversation never
    /// changes after creation.
    pub fn save(&self, automation: &Automation) -> Result<(), StoreError> {
        self.save_if_current(None, &mut automation.clone())
            .map(|_| ())
    }

    /// A delayed edit or authorization callback cannot overwrite a newer
    /// definition, pause, deletion or advancement of the schedule.
    pub fn replace_if_current(
        &self,
        expected: &Automation,
        replacement: &Automation,
    ) -> Result<bool, StoreError> {
        self.save_if_current(Some(expected), &mut replacement.clone())
    }

    pub fn bind_host(&self, key: &str) -> Result<(), StoreError> {
        self.lock()
            .execute("INSERT OR IGNORE INTO host_owner VALUES (?1)", [key])?;
        Ok(())
    }
    pub(crate) fn save_if_current(
        &self,
        expected: Option<&Automation>,
        automation: &mut Automation,
    ) -> Result<bool, StoreError> {
        let action = serde_json::to_string(&automation.action)?;
        let trigger = serde_json::to_string(&automation.trigger)?;
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let prior = occurrences::current(&tx, automation.id)?;
        if prior.is_none() && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM automations WHERE automation_id=?1)",
            [automation.id.to_string()], |row| row.get::<_,bool>(0),
        )? {
            return Err(StoreError::HostBound);
        }
        if expected.is_some() && expected != prior.as_ref() {
            return Ok(false);
        }
        // Serialize the cutoff with claims, even if a peer advanced run
        // history without changing the task snapshot.
        if let Some(old) = expected
            && automation.enabled
            && !old.same_authority(automation)
            && let Some(current) = automation.grant.as_mut()
        {
            current.retry_floor = tx.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM runs",
                [],
                |row| row.get(0),
            )?;
        }
        let auth = match &automation.owner_key {
            Some(key) => Some(Authorization::Bound {
                owner_key: key.clone(),
                grant: automation.grant.clone(),
            }),
            None => automation.grant.clone().map(Authorization::Legacy),
        };
        let grant = auth.as_ref().map(serde_json::to_string).transpose()?;
        let next = occurrences::prepare_edit(&tx, prior.as_ref(), automation)?;
        tx.execute(
            "INSERT OR IGNORE INTO invalidated_interruptions(run_id)
             SELECT r.run_id FROM runs r JOIN automations a USING(automation_id)
             WHERE a.automation_id = ?1 AND r.delivered_at_ms IS NULL
             AND r.status IN ('running', 'interrupted')
             AND (a.title != ?2 OR a.action != ?3 OR a.access != ?4)",
            params![
                automation.id.to_string(),
                automation.title,
                action,
                automation.access.as_str()
            ],
        )?;
        tx.execute(
            &format!(
                "INSERT INTO automations ({AUTOMATION_COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
                 ON CONFLICT (automation_id) DO UPDATE SET title = excluded.title, \
                 action = excluded.action, trigger = excluded.trigger, \
                 access = excluded.access, enabled = excluded.enabled, \
                 paused_reason = excluded.paused_reason, \
                 grant_json = excluded.grant_json, \
                 next_run_at_ms = excluded.next_run_at_ms, \
                 updated_at_ms = excluded.updated_at_ms"
            ),
            params![
                automation.id.to_string(),
                automation.conversation_id,
                automation.title,
                action,
                trigger,
                automation.access.as_str(),
                automation.enabled,
                automation.paused_reason.map(PausedReason::as_str),
                grant,
                next,
                automation.created_at_ms,
                automation.updated_at_ms,
                automation.context_scope_json,
            ],
        )?;
        tx.commit()?;
        drop(conn);
        self.bump_runs_revision();
        Ok(true)
    }

    /// Deletes the automation and its runs. Returns whether it existed.
    pub fn delete(&self, id: AutomationId) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if occurrences::current(&tx, id)?.is_none() {
            return Ok(false);
        }
        let deleted_runs = tx.execute(
            "DELETE FROM runs WHERE automation_id = ?1",
            [id.to_string()],
        )?;
        let removed = tx.execute(
            "DELETE FROM automations WHERE automation_id = ?1",
            [id.to_string()],
        )?;
        tx.commit()?;
        drop(conn);
        if removed > 0 || deleted_runs > 0 {
            self.bump_runs_revision();
        }
        Ok(removed == 1)
    }

    pub fn get(
        &self,
        id: AutomationId,
    ) -> Result<Option<Automation>, StoreError> {
        Ok(self
            .automations("WHERE automation_id = ?1", [id.to_string()])?
            .pop())
    }

    pub fn list(&self) -> Result<Vec<Automation>, StoreError> {
        self.automations("ORDER BY created_at_ms, id", [])
    }

    pub fn list_for(
        &self,
        conversation_id: &str,
    ) -> Result<Vec<Automation>, StoreError> {
        self.automations(
            "WHERE conversation_id = ?1 ORDER BY created_at_ms, id",
            [conversation_id],
        )
    }

    /// Enabled automations whose next run is at or before `now_ms`.
    pub fn due(&self, now_ms: i64) -> Result<Vec<Automation>, StoreError> {
        self.automations(
            "WHERE enabled = 1 AND next_run_at_ms <= ?1 ORDER BY next_run_at_ms",
            [now_ms],
        )
    }

    fn automations(
        &self,
        filter: &str,
        params: impl Params,
    ) -> Result<Vec<Automation>, StoreError> {
        let conn = self.lock();
        let mut statement = conn.prepare(&format!(
            "SELECT {AUTOMATION_COLUMNS} FROM local_automations {filter}"
        ))?;
        let rows = statement
            .query_map(params, automation_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(conn);
        Ok(rows)
    }

    pub(crate) fn claim_manual(
        &self,
        expected: &Automation,
        run: &Run,
    ) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(
            rusqlite::TransactionBehavior::Immediate,
        )?;
        if !occurrences::current(&tx, expected.id)?.is_some_and(|current| {
            current.same_authority(expected)
                && current.updated_at_ms == expected.updated_at_ms
        }) {
            return Ok(false);
        }
        Self::write_run(&tx, run)?;
        tx.commit()?;
        drop(conn);
        self.bump_runs_revision();
        Ok(true)
    }

    /// Inserts or replaces the run. A run whose automation was deleted is
    /// not written back. A delivery time already stored is never cleared.
    pub fn save_run(&self, run: &Run) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(
            rusqlite::TransactionBehavior::Immediate,
        )?;
        if occurrences::current(&tx, run.automation_id)?.is_none() {
            return Ok(());
        }
        Self::write_run(&tx, run)?;
        occurrences::write_snapshot(&tx, run, run.scheduled_trigger)?;
        tx.commit()?;
        drop(conn);
        self.bump_runs_revision();
        Ok(())
    }

    fn write_run(conn: &Connection, run: &Run) -> Result<(), StoreError> {
        conn.execute(
            &format!(
                "INSERT INTO runs ({RUN_COLUMNS}) \
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10 \
                 WHERE EXISTS (SELECT 1 FROM automations WHERE automation_id = ?2) \
                 ON CONFLICT (run_id) DO UPDATE SET status = excluded.status, \
                 work_id = excluded.work_id, \
                 started_at_ms = excluded.started_at_ms, \
                 finished_at_ms = excluded.finished_at_ms, \
                 error = excluded.error, \
                 output = excluded.output, \
                 delivered_at_ms = COALESCE(excluded.delivered_at_ms, runs.delivered_at_ms)"
            ),
            params![
                run.id.to_string(),
                run.automation_id.to_string(),
                run.status.as_str(),
                run.work_id,
                run.created_at_ms,
                run.started_at_ms,
                run.finished_at_ms,
                run.error,
                run.output,
                run.delivered_at_ms,
            ],
        )?;
        Ok(())
    }

    pub(crate) fn retryable(
        &self,
        task: AutomationId,
        run: RunId,
        floor: i64,
    ) -> Result<bool, StoreError> {
        Ok(self.lock().query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE automation_id = ?1 AND run_id = ?2 AND id > ?3 AND status IN (?4, ?5))",
            params![task.to_string(), run.to_string(), floor, RunStatus::Failed.as_str(), RunStatus::Interrupted.as_str()], |row| row.get(0))?)
    }

    /// Records that the run's result was written back to the conversation.
    /// Returns false if it was already delivered or no longer exists.
    pub fn mark_delivered(
        &self,
        id: RunId,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let updated = self.lock().execute(
            "UPDATE runs SET delivered_at_ms = ?1 \
             WHERE run_id = ?2 AND delivered_at_ms IS NULL AND automation_id IN (SELECT automation_id FROM local_automations)",
            params![now_ms, id.to_string()],
        )? == 1;
        if updated {
            self.bump_runs_revision();
        }
        Ok(updated)
    }

    pub fn run(&self, id: RunId) -> Result<Option<Run>, StoreError> {
        Ok(self.runs("WHERE run_id = ?1", [id.to_string()])?.pop())
    }

    /// Newest first.
    pub fn runs_for(
        &self,
        automation_id: AutomationId,
        limit: usize,
    ) -> Result<Vec<Run>, StoreError> {
        self.runs(
            "WHERE automation_id = ?1 ORDER BY created_at_ms DESC, id DESC LIMIT ?2",
            params![
                automation_id.to_string(),
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
        )
    }

    fn runs(
        &self,
        filter: &str,
        params: impl Params,
    ) -> Result<Vec<Run>, StoreError> {
        let conn = self.lock();
        let mut statement =
            conn.prepare(&format!("SELECT {RUN_COLUMNS}, {extras} FROM local_runs LEFT JOIN run_occurrences USING(run_id) {filter}", extras = occurrences::EXTRAS))?;
        let rows = statement
            .query_map(params, run_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(conn);
        Ok(rows)
    }

    /// Called once at startup: runs left `running` by the previous process
    /// become `interrupted`. They are not retried. Returns the runs so the
    /// host can write a failure message for each.
    pub fn mark_running_interrupted(
        &self,
        now_ms: i64,
    ) -> Result<Vec<Run>, StoreError> {
        // A worker cannot commit a final status between this read and
        // the update. Never hold the process registry lock during I/O.
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let pending = tx
            .prepare(&format!(
                "SELECT {RUN_COLUMNS}, {extras}, run_id NOT IN (SELECT run_id FROM invalidated_interruptions)
                 FROM local_runs LEFT JOIN run_occurrences USING(run_id)
                 WHERE automation_id IN (SELECT automation_id FROM local_automations)
                 AND (status = 'running' OR ({PENDING}))", extras = occurrences::EXTRAS
            ))?
            .query_map([], |row| Ok((run_from_row(row)?,row.get::<_,bool>(15)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut interrupted = Vec::new();
        let mut changed = false;
        for (mut run, valid) in pending {
            // A previous account switch may have rejected the delivery.
            // Retry only the message, preserving the first interruption.
            if run.status == RunStatus::Running {
                // An I/O error cannot establish that the process has gone
                // away. Roll back and surface it, unlike actual lock contention.
                let Some(_lease) = self.try_lock_task(run.automation_id)?
                else {
                    continue;
                };
                tx.execute(
                    "UPDATE runs SET status = 'interrupted', finished_at_ms = ?1 \
                     WHERE run_id = ?2 AND status = 'running'",
                    params![now_ms, run.id.to_string()],
                )?;
                run.status = RunStatus::Interrupted;
                run.finished_at_ms = Some(now_ms);
                changed = true;
            }
            if valid {
                interrupted.push(run);
            }
        }
        tx.commit()?;
        drop(conn);
        if changed {
            self.bump_runs_revision();
        }
        Ok(interrupted)
    }

    /// Keeps the newest `keep` runs of each automation; running runs are
    /// never removed. Also retain the most recent inbox-sized window
    /// of acknowledged occurrences in notification order. A delivery
    /// acknowledgement confirms persistence, not a read by the user.
    pub fn prune(&self, keep: usize) -> Result<usize, StoreError> {
        self.prune_with_inbox(keep, 100)
    }

    /// Include legacy missed/skipped events without occurrence metadata.
    pub fn prune_with_inbox(
        &self,
        keep: usize,
        capacity: usize,
    ) -> Result<usize, StoreError> {
        let pruned = self.lock().execute(
            &format!("DELETE FROM runs WHERE automation_id IN (SELECT automation_id FROM local_automations)
             AND status != 'running' AND NOT ({PENDING}) \
             AND NOT (status IN ('missed', 'skipped') AND delivered_at_ms IS NULL) \
             AND run_id NOT IN (
                SELECT run_id FROM local_runs
                WHERE status IN ('missed', 'skipped') AND delivered_at_ms IS NOT NULL
                ORDER BY COALESCE(finished_at_ms,created_at_ms) DESC, run_id ASC LIMIT ?2
             )
             AND run_id NOT IN (SELECT previous_run_id FROM run_occurrences WHERE previous_run_id IS NOT NULL) \
             AND id NOT IN (SELECT id FROM (SELECT id, ROW_NUMBER() OVER ( \
             PARTITION BY automation_id ORDER BY created_at_ms DESC, id DESC \
             ) AS position FROM runs) WHERE position <= ?1)"),
            [i64::try_from(keep).unwrap_or(i64::MAX),i64::try_from(capacity).unwrap_or(i64::MAX)],
        )?;
        if pruned > 0 {
            self.bump_runs_revision();
        }
        Ok(pruned)
    }
}

fn user_version(conn: &Connection) -> rusqlite::Result<i32> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn is_current_or_empty(conn: &Connection) -> rusqlite::Result<bool> {
    let version = user_version(conn)?;
    if version == SCHEMA_VERSION {
        return Ok(true);
    }
    let objects: i64 =
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
            row.get(0)
        })?;
    Ok(version == 0 && objects == 0)
}

/// Upgrades a version 2 database directly to v4 in one transaction. On any
/// failure nothing is changed and the error is propagated to the caller.
fn migrate_v2_to_v4(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute_batch(MIGRATE_V2_TO_V3)?;
    let rows = {
        let mut statement = tx.prepare(
            "SELECT automation_id, action, access, created_at_ms FROM automations",
        )?;
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
    };
    for (id, action, access, created_at_ms) in rows {
        let action: Action = serde_json::from_str(&action)?;
        let access = Access::parse(&access).unwrap_or_default();
        let grant = serde_json::to_string(&Grant::confirm(
            &action,
            access,
            created_at_ms,
        ))?;
        tx.execute(
            "UPDATE automations SET grant_json = ?1 WHERE automation_id = ?2",
            params![grant, id],
        )?;
    }
    tx.execute_batch(MIGRATE_V3_TO_V4)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    tx.commit()?;
    Ok(())
}

/// Upgrades v3 to v4 atomically; old automations keep NULL ownership.
fn migrate_v3_to_v4(conn: &mut Connection) -> Result<(), StoreError> {
    let tx = conn.transaction()?;
    tx.execute_batch(MIGRATE_V3_TO_V4)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    tx.commit()?;
    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".bak-{}", now_ms()));
    PathBuf::from(name)
}

type ParseResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

fn decode<T>(
    row: &Row<'_>,
    index: usize,
    parse: impl FnOnce(&str) -> ParseResult<T>,
) -> rusqlite::Result<T> {
    let text: String = row.get(index)?;
    parse(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(index, Type::Text, error)
    })
}

fn decode_optional<T>(
    row: &Row<'_>,
    index: usize,
    parse: impl FnOnce(&str) -> ParseResult<T>,
) -> rusqlite::Result<Option<T>> {
    let text: Option<String> = row.get(index)?;
    text.map(|text| {
        parse(&text).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(index, Type::Text, error)
        })
    })
    .transpose()
}

fn known<T>(value: Option<T>, text: &str) -> ParseResult<T> {
    value.ok_or_else(|| format!("unknown value {text:?}").into())
}

fn automation_from_row(row: &Row<'_>) -> rusqlite::Result<Automation> {
    let (owner_key, grant) = match decode_optional(row, 8, |text| {
        Ok(serde_json::from_str(text)?)
    })? {
        Some(Authorization::Bound { owner_key, grant }) => {
            (Some(owner_key), grant)
        }
        Some(Authorization::Legacy(grant)) => (None, Some(grant)),
        None => (None, None),
    };
    Ok(Automation {
        id: decode(row, 0, |text| Ok(AutomationId::parse(text)?))?,
        conversation_id: row.get(1)?,
        title: row.get(2)?,
        action: decode(row, 3, |text| Ok(serde_json::from_str(text)?))?,
        trigger: decode(row, 4, |text| Ok(serde_json::from_str(text)?))?,
        access: decode(row, 5, |text| known(Access::parse(text), text))?,
        enabled: row.get(6)?,
        paused_reason: decode_optional(row, 7, |text| {
            known(PausedReason::parse(text), text)
        })?,
        grant,
        owner_key,
        next_run_at_ms: row.get(9)?,
        created_at_ms: row.get(10)?,
        updated_at_ms: row.get(11)?,
        context_scope_json: row.get(12)?,
    })
}

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: decode(row, 0, |text| Ok(RunId::parse(text)?))?,
        automation_id: decode(row, 1, |text| Ok(AutomationId::parse(text)?))?,
        status: decode(row, 2, |text| known(RunStatus::parse(text), text))?,
        work_id: row.get(3)?,
        created_at_ms: row.get(4)?,
        started_at_ms: row.get(5)?,
        finished_at_ms: row.get(6)?,
        error: row.get(7)?,
        output: row.get(8)?,
        delivered_at_ms: row.get(9)?,
        scheduled_at_ms: row.get(10)?,
        last_scheduled_at_ms: row.get(11)?,
        occurrence_count: row.get(12)?,
        scheduled_trigger: decode_optional(row, 14, |text| {
            Ok(serde_json::from_str(text)?)
        })?,
        previous_run_id: decode_optional(row, 13, |text| {
            Ok(RunId::parse(text)?)
        })?,
    })
}

#[cfg(test)]
mod tests;

mod legacy;
pub use legacy::{
    export_legacy_history, legacy_task_ids, migrate_legacy_store,
    validate_automation_database,
};
