use super::{
    AUTOMATION_COLUMNS, Automation, AutomationId, AutomationStore, Run, RunId,
    StoreError, automation_from_row, decode,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

// Side tables let v4 databases remain readable. No due time or permission
// can be inferred for historical, manual, trial or retried runs.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS run_occurrences (
    run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
    scheduled_at_ms INTEGER,
    last_scheduled_at_ms INTEGER,
    occurrence_count INTEGER NOT NULL CHECK (occurrence_count > 0),
    previous_run_id TEXT,
    scheduled_trigger TEXT
);
CREATE TABLE IF NOT EXISTS due_progress (
    automation_id TEXT PRIMARY KEY NOT NULL REFERENCES automations(automation_id) ON DELETE CASCADE,
    claimed_through_ms INTEGER,
    waiting_since_ms INTEGER
);";

pub(super) const EXTRAS: &str = "scheduled_at_ms, last_scheduled_at_ms, COALESCE(occurrence_count, 1), previous_run_id, scheduled_trigger";

pub(super) fn current(
    db: &Connection,
    id: AutomationId,
) -> rusqlite::Result<Option<Automation>> {
    db.query_row(
        &format!("SELECT {AUTOMATION_COLUMNS} FROM local_automations WHERE automation_id = ?1"),
        [id.to_string()],
        automation_from_row,
    ).optional()
}

// Invalidate the actual claim in the edit transaction. Even if a second
// process restores identical permissions before the worker next polls,
// that run id can never make the running -> started transition again.
fn revoke_unstarted(
    db: &Connection,
    id: AutomationId,
    now: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE runs SET status='missed', finished_at_ms=?2
         WHERE automation_id=?1 AND status='running' AND started_at_ms IS NULL
         AND run_id IN (SELECT run_id FROM run_occurrences WHERE scheduled_at_ms IS NOT NULL)",
        params![id.to_string(), now],
    )?;
    Ok(())
}

pub(super) fn prepare_edit(
    db: &Connection,
    prior: Option<&Automation>,
    replacement: &Automation,
) -> rusqlite::Result<Option<i64>> {
    let next = replacement.next_run_at_ms;
    let Some(old) = prior else {
        return Ok(next);
    };
    if !old.same_authority(replacement) {
        revoke_unstarted(db, old.id, super::now_ms())?;
    }
    let id = old.id.to_string();
    if old.action != replacement.action
        || old.access != replacement.access
        || old.trigger != replacement.trigger
        || old.grant != replacement.grant
    {
        db.execute("DELETE FROM due_progress WHERE automation_id = ?1", [id])?;
        return Ok(next);
    }
    if old.enabled != replacement.enabled || !replacement.enabled {
        db.execute("UPDATE due_progress SET waiting_since_ms = NULL WHERE automation_id = ?1", [id])?;
        return Ok(next);
    }
    let protected: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM due_progress WHERE automation_id = ?1
         AND (waiting_since_ms IS NOT NULL OR ?2 <= claimed_through_ms))",
        params![id, next],
        |row| row.get(0),
    )?;
    Ok(if protected { old.next_run_at_ms } else { next })
}

pub(super) fn write_snapshot(
    db: &Connection,
    run: &Run,
    trigger: Option<crate::schedule::TriggerSpec>,
) -> Result<(), StoreError> {
    if run.scheduled_at_ms.is_none() && run.previous_run_id.is_none() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO run_occurrences(run_id, scheduled_at_ms, last_scheduled_at_ms, occurrence_count, previous_run_id, scheduled_trigger)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6 FROM runs WHERE run_id = ?1 AND automation_id = ?7
         ON CONFLICT(run_id) DO NOTHING",
        params![run.id.to_string(), run.scheduled_at_ms, run.last_scheduled_at_ms,
            run.occurrence_count, run.previous_run_id.map(|id| id.to_string()),
            trigger.map(|rule| serde_json::to_string(&rule)).transpose()?, run.automation_id.to_string()],
    )?;
    Ok(())
}

impl AutomationStore {
    /// Only a still-running trial may invalidate the pending definition.
    /// A stale cancel must never affect a later approval.
    pub(crate) fn cancel_trial(&self, run: RunId) -> Result<bool, StoreError> {
        let changed=self.lock().execute("UPDATE automations SET updated_at_ms=max(updated_at_ms+1, ?2)
          WHERE paused_reason='unconfirmed' AND automation_id IN
          (SELECT r.automation_id FROM local_runs r WHERE run_id=?1 AND status='running' AND r.id=(SELECT MAX(id) FROM runs WHERE automation_id=r.automation_id))",
          params![run.to_string(),super::now_ms()])?==1;
        if changed {
            self.bump_runs_revision();
        }
        Ok(changed)
    }
    /// Invalidate grants and in-flight host reviews in one write transaction.
    pub(crate) fn revoke_account(&self, now: i64) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx =
            conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ids = tx
            .prepare("SELECT automation_id FROM local_automations")?
            .query_map([], |row| {
                decode(row, 0, |text| Ok(AutomationId::parse(text)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for id in ids {
            revoke_unstarted(&tx, id, now)?;
        }
        tx.execute("UPDATE automations SET enabled=0,paused_reason='unconfirmed',next_run_at_ms=NULL,
           updated_at_ms=max(updated_at_ms+1,?1),grant_json=CASE WHEN NOT json_valid(grant_json) THEN NULL WHEN json_extract(grant_json,'$.owner_key') IS NOT NULL
           THEN json_set(grant_json,'$.grant',NULL) END
           WHERE automation_id IN (SELECT automation_id FROM local_automations)",[now])?;
        tx.execute("DELETE FROM due_progress WHERE automation_id IN (SELECT automation_id FROM local_automations)",[])?;
        tx.commit()?;
        drop(conn);
        self.bump_runs_revision();
        Ok(())
    }
    /// Archive the current eligible set in a single writer transaction.
    /// A worker cannot advance the first task between listing and updating
    /// the others. User-paused and unconfirmed definitions remain untouched.
    pub(crate) fn set_archived(
        &self,
        conversation_id: &str,
        archived: bool,
        now_ms: i64,
    ) -> Result<usize, StoreError> {
        let mut conn = self.lock();
        let tx =
            conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if archived {
            tx.execute("UPDATE automations SET updated_at_ms=max(updated_at_ms+1,?2) WHERE automation_id IN
              (SELECT automation_id FROM local_automations WHERE conversation_id=?1 AND paused_reason='unconfirmed')",params![conversation_id,now_ms])?;
        }
        let tasks = tx.prepare(&format!(
            "SELECT {AUTOMATION_COLUMNS} FROM local_automations WHERE conversation_id = ?1
             AND ((?2 AND enabled = 1) OR (NOT ?2 AND enabled = 0 AND paused_reason = 'archived'))"
        ))?.query_map(params![conversation_id, archived], automation_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        for task in &tasks {
            let next = if archived {
                revoke_unstarted(&tx, task.id, now_ms)?;
                None
            } else {
                task.trigger.next_after(now_ms)?
            };
            tx.execute(
                "UPDATE automations SET enabled = ?2, paused_reason = ?3,
                 next_run_at_ms = ?4, updated_at_ms = max(updated_at_ms+1, ?5),
                 grant_json = CASE WHEN ?2 AND json_type(grant_json, '$.grant')='object'
                    THEN json_set(grant_json,'$.grant.retry_floor',(SELECT COALESCE(MAX(id),0) FROM runs))
                    ELSE grant_json END WHERE automation_id = ?1",
                params![task.id.to_string(), !archived, archived.then_some("archived"), next, now_ms],
            )?;
            tx.execute(
                "UPDATE due_progress SET waiting_since_ms = NULL WHERE automation_id = ?1",
                [task.id.to_string()],
            )?;
        }
        tx.commit()?;
        drop(conn);
        if !tasks.is_empty() {
            self.bump_runs_revision();
        }
        Ok(tasks.len())
    }

    /// Check the grant and its bindings again at dispatch. A display
    /// rename or the claim's own cursor advancement is not a revocation.
    pub(crate) fn start_claimed_run(
        &self,
        expected: &Automation,
        run_id: RunId,
        dispatch_time: impl FnOnce() -> Option<i64>,
    ) -> Result<Option<i64>, StoreError> {
        let mut conn = self.lock();
        let tx =
            conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !current(&tx, expected.id)?.is_some_and(|task| {
            task.enabled
                && task.paused_reason.is_none()
                && task.grant.is_some()
                && task.same_authority(expected)
        }) {
            return Ok(None);
        }
        // SQLite may have waited for another writer past grace or midnight.
        let Some(now_ms) = dispatch_time() else {
            return Ok(None);
        };
        let changed = tx.execute(
            "UPDATE runs SET started_at_ms = ?3 WHERE run_id = ?1 AND automation_id = ?2
             AND status = 'running' AND started_at_ms IS NULL
             AND EXISTS (SELECT 1 FROM run_occurrences WHERE run_id = ?1 AND scheduled_at_ms IS NOT NULL)",
            params![run_id.to_string(), expected.id.to_string(), now_ms])?;
        tx.commit()?;
        drop(conn);
        if changed > 0 {
            self.bump_runs_revision();
        }
        Ok((changed == 1).then_some(now_ms))
    }

    /// Only the lease owner calls this, before entering the executor.
    /// Never upsert a claim that an edit or a deletion already retired.
    pub(crate) fn finish_unstarted(
        &self,
        id: RunId,
        now: i64,
        reason: Option<&str>,
    ) -> Result<(), StoreError> {
        let changed = self.lock().execute(
            "UPDATE runs SET status='missed', started_at_ms=NULL, finished_at_ms=?2, error=?3
             WHERE run_id=?1 AND status='running' AND automation_id IN (SELECT automation_id FROM local_automations) AND run_id IN
             (SELECT run_id FROM run_occurrences WHERE scheduled_at_ms IS NOT NULL)",
            params![id.to_string(), now, reason],
        )?;
        if changed != 0 {
            self.bump_runs_revision();
        }
        Ok(())
    }

    pub fn pending_occurrences(
        &self,
        id: AutomationId,
    ) -> Result<Vec<Run>, StoreError> {
        self.runs(
            "WHERE automation_id = ?1 AND status IN ('missed', 'skipped')
             AND delivered_at_ms IS NULL ORDER BY created_at_ms, id",
            [id.to_string()],
        )
    }

    pub(crate) fn live_run(
        &self,
        id: AutomationId,
    ) -> Result<Option<RunId>, StoreError> {
        // The other process can die while this instance remains open.
        // The lease and the database write transaction must overlap: a
        // concurrent final write must win before we diagnose abandonment.
        let mut conn = self.lock();
        let tx =
            conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let running = tx.query_row(
            "SELECT run_id FROM local_runs WHERE automation_id = ?1 AND status = 'running' ORDER BY id DESC LIMIT 1",
            [id.to_string()], |row| decode(row, 0, |text| Ok(RunId::parse(text)?))
        ).optional()?;
        let Some(run_id) = running else {
            return Ok(None);
        };
        let Some(_lease) = self.try_lock_task(id)? else {
            return Ok(Some(run_id));
        };
        tx.execute(
            "UPDATE runs SET status = 'interrupted', finished_at_ms = ?1 WHERE run_id = ?2 AND status = 'running'",
            params![super::now_ms(), run_id.to_string()])?;
        tx.commit()?;
        drop(conn);
        self.bump_runs_revision();
        Ok(None)
    }

    pub fn waiting_since(
        &self,
        id: AutomationId,
    ) -> Result<Option<i64>, StoreError> {
        Ok(self.lock().query_row(
            "SELECT waiting_since_ms FROM due_progress WHERE automation_id = ?1",
            [id.to_string()], |row| row.get(0)
        ).optional()?.flatten())
    }

    pub(crate) fn record_wait(
        &self,
        expected: &Automation,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        let mut conn = self.lock();
        let tx =
            conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if current(&tx, expected.id)?.as_ref() != Some(expected) {
            return Ok(());
        }
        let changed = tx.execute(
            "INSERT INTO due_progress(automation_id, waiting_since_ms) VALUES (?1, ?2)
             ON CONFLICT(automation_id) DO UPDATE SET waiting_since_ms = excluded.waiting_since_ms
             WHERE waiting_since_ms IS NULL", params![expected.id.to_string(), now_ms])?;
        tx.commit()?;
        drop(conn);
        if changed > 0 {
            self.bump_runs_revision();
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn claim(
        &self,
        expected: &Automation,
        next: Option<i64>,
        run: &Run,
    ) -> Result<bool, StoreError> {
        self.claim_batch(expected, next, std::slice::from_ref(run))
    }

    /// Account isolation comes from the database. Compare the complete
    /// definition and cursor inside the transaction, then atomically move
    /// the cursor and persist the missed range and today's decision.
    pub(crate) fn claim_batch(
        &self,
        expected: &Automation,
        next: Option<i64>,
        runs: &[Run],
    ) -> Result<bool, StoreError> {
        let Some(due) = expected.next_run_at_ms else {
            return Ok(false);
        };
        if runs.is_empty()
            || runs.iter().any(|run| run.automation_id != expected.id)
        {
            return Ok(false);
        }
        let mut conn = self.lock();
        let tx =
            conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if current(&tx, expected.id)?.as_ref() != Some(expected) {
            return Ok(false);
        }
        let through = runs
            .iter()
            .filter_map(|r| r.last_scheduled_at_ms.or(r.scheduled_at_ms))
            .max()
            .unwrap_or(due);
        let changed = tx.execute(
            "INSERT INTO due_progress(automation_id, claimed_through_ms) VALUES (?1, ?2)
             ON CONFLICT(automation_id) DO UPDATE SET claimed_through_ms = excluded.claimed_through_ms, waiting_since_ms = NULL
             WHERE claimed_through_ms IS NULL OR claimed_through_ms < ?3",
            params![expected.id.to_string(), through, due])?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute("UPDATE automations SET next_run_at_ms = ?1 WHERE automation_id = ?2", params![next, expected.id.to_string()])?;
        for run in runs {
            Self::write_run(&tx, run)?;
            write_snapshot(&tx, run, Some(expected.trigger))?;
        }
        tx.commit()?;
        drop(conn);
        self.bump_runs_revision();
        Ok(true)
    }
}
