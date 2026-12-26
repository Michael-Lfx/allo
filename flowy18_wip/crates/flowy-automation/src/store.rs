//! Two-table SQLite store.
//!
//! Each table has a technical `id` key and a public UUID column. A database
//! at the previous version is migrated in place; one this version does not
//! recognise is moved aside and replaced with an empty one.

use flowy_core::fs;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Params, Row, params};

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
    #[error("automation database: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("automation record: {0}")]
    Json(#[from] serde_json::Error),
    #[error("automation database file: {0}")]
    Io(#[from] std::io::Error),
}

// A new account service can open the same store while the old worker
// is still finishing cancellation. Register before writing Running and
// keep the lease in the spawned future, including before its first poll.
static LIVE_RUNS: std::sync::LazyLock<Mutex<std::collections::HashSet<RunId>>> =
    std::sync::LazyLock::new(Mutex::default);

pub(crate) struct LiveRun(RunId);

impl LiveRun {
    pub(crate) fn register(id: RunId) -> Self {
        LIVE_RUNS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id);
        Self(id)
    }

    fn contains(id: RunId) -> bool {
        LIVE_RUNS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&id)
    }
}

impl Drop for LiveRun {
    fn drop(&mut self) {
        LIVE_RUNS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

pub struct AutomationStore {
    conn: Mutex<Connection>,
    runs_revision: AtomicU64,
}

impl std::fmt::Debug for AutomationStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AutomationStore")
    }
}

fn open_sqlite(path: &Path) -> rusqlite::Result<Connection> {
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
                return Self::init(conn);
            }
            Some(3) => {
                migrate_v3_to_v4(&mut conn)?;
                return Self::init(conn);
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
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        if user_version(&conn)? == 0 {
            conn.execute_batch(SCHEMA)?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            runs_revision: AtomicU64::new(1),
        })
    }

    /// Monotonic counter bumped whenever any run record changes state on disk.
    /// Allows UI pollers to skip idle SQLite reads in O(1).
    #[must_use]
    pub fn runs_revision(&self) -> u64 {
        self.runs_revision.load(Ordering::Acquire)
    }

    fn bump_runs_revision(&self) {
        self.runs_revision.fetch_add(1, Ordering::Release);
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Inserts or replaces the automation. The owning conversation never
    /// changes after creation.
    pub fn save(&self, automation: &Automation) -> Result<(), StoreError> {
        let action = serde_json::to_string(&automation.action)?;
        let trigger = serde_json::to_string(&automation.trigger)?;
        let grant = automation
            .grant
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        self.lock().execute(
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
                automation.next_run_at_ms,
                automation.created_at_ms,
                automation.updated_at_ms,
                automation.context_scope_json,
            ],
        )?;
        Ok(())
    }

    /// Deletes the automation and its runs. Returns whether it existed.
    pub fn delete(&self, id: AutomationId) -> Result<bool, StoreError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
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
            "SELECT {AUTOMATION_COLUMNS} FROM automations {filter}"
        ))?;
        let rows = statement
            .query_map(params, automation_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        drop(conn);
        Ok(rows)
    }

    /// Claims a still-current occurrence and records its run in one
    /// transaction. The run may be a `Running` one or a `Skipped` / `Missed`
    /// record; either way the next occurrence is moved to `next`.
    pub(crate) fn claim(
        &self,
        expected: &Automation,
        next: Option<i64>,
        run: &Run,
    ) -> Result<bool, StoreError> {
        let claimed = Self::claim_in(&mut self.lock(), expected, next, run)?;
        if claimed {
            self.bump_runs_revision();
        }
        Ok(claimed)
    }

    fn claim_in(
        conn: &mut Connection,
        expected: &Automation,
        next: Option<i64>,
        run: &Run,
    ) -> Result<bool, StoreError> {
        let tx = conn.transaction_with_behavior(
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let current = tx.query_row(
            &format!("SELECT {AUTOMATION_COLUMNS} FROM automations WHERE automation_id = ?1"),
            [expected.id.to_string()],
            automation_from_row,
        ).optional()?;
        if current.as_ref() != Some(expected) {
            return Ok(false);
        }
        tx.execute(
            "UPDATE automations SET next_run_at_ms = ?1 WHERE automation_id = ?2",
            params![next, expected.id.to_string()],
        )?;
        Self::write_run(&tx, run)?;
        tx.commit()?;
        Ok(true)
    }

    /// Inserts or replaces the run. A run whose automation was deleted is
    /// not written back. A delivery time already stored is never cleared.
    pub fn save_run(&self, run: &Run) -> Result<(), StoreError> {
        Self::write_run(&self.lock(), run)?;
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

    /// Records that the run's result was written back to the conversation.
    /// Returns false if it was already delivered or no longer exists.
    pub fn mark_delivered(
        &self,
        id: RunId,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let updated = self.lock().execute(
            "UPDATE runs SET delivered_at_ms = ?1 \
             WHERE run_id = ?2 AND delivered_at_ms IS NULL",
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
            conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs {filter}"))?;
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
        let mut pending = tx
            .prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM runs WHERE status = 'running' \
             OR (status = 'interrupted' AND delivered_at_ms IS NULL)"
            ))?
            .query_map([], run_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        pending.retain(|run| !LiveRun::contains(run.id));
        let mut changed = false;
        for run in &mut pending {
            // A previous account switch may have rejected the delivery.
            // Retry only the message, preserving the first interruption.
            if run.status == RunStatus::Running {
                tx.execute(
                    "UPDATE runs SET status = 'interrupted', finished_at_ms = ?1 \
                     WHERE run_id = ?2 AND status = 'running'",
                    params![now_ms, run.id.to_string()],
                )?;
                run.status = RunStatus::Interrupted;
                run.finished_at_ms = Some(now_ms);
                changed = true;
            }
        }
        tx.commit()?;
        drop(conn);
        if changed {
            self.bump_runs_revision();
        }
        Ok(pending)
    }

    /// Keeps the newest `keep` runs of each automation; running runs are
    /// never removed.
    pub fn prune(&self, keep: usize) -> Result<usize, StoreError> {
        let pruned = self.lock().execute(
            "DELETE FROM runs WHERE status != 'running' \
             AND id NOT IN (SELECT id FROM (SELECT id, ROW_NUMBER() OVER ( \
             PARTITION BY automation_id ORDER BY created_at_ms DESC, id DESC \
             ) AS position FROM runs) WHERE position <= ?1)",
            [i64::try_from(keep).unwrap_or(i64::MAX)],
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
        grant: decode_optional(row, 8, |text| Ok(serde_json::from_str(text)?))?,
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
    })
}

#[cfg(test)]
mod tests;

mod legacy;
pub use legacy::migrate_legacy_store;
