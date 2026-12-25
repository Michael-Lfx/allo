//! Durable, plan-only Router tasks. The host verifies the root, scope and
//! submission before calling the store. No operation creates execution work.

mod batch;
mod revision;

use rusqlite::{Connection, Row, params};

use super::RuntimeStore;
use crate::ids::BoardTaskId;
use crate::store_error::{StoreError, StoreResult};

/// Canonical namespace obtained from the authorized root's live turn scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterTaskScope {
    pub root_session_id: String,
    pub scope_key: String,
}

/// Dependencies name stable local keys in this plan, including sibling drafts.
///
/// A local key is limited to 256 bytes, a title to 4 KiB and acceptance to
/// 64 KiB of UTF-8. Overlong fields are rejected without truncating any goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterTaskDraft {
    pub item_key: String,
    pub title: String,
    pub acceptance: String,
    pub depends_on: Vec<String>,
}

/// A business goal, independent of any queue receipt, worker or assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterTask {
    pub task_id: BoardTaskId,
    pub plan_key: String,
    pub item_key: String,
    pub title: String,
    pub acceptance: String,
    pub depends_on: Vec<BoardTaskId>,
    pub position: u64,
    pub row_rev: u64,
    pub goal_rev: u64,
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouterTaskChange {
    Edit {
        title: String,
        acceptance: String,
        depends_on: Vec<BoardTaskId>,
        position: u64,
    },
    Delete,
    Restore,
}

/// Bound to one scope and revision. Restart from the first page after a conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterTaskCursor {
    scope: RouterTaskScope,
    revision: u64,
    position: u64,
    task_id: BoardTaskId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterTaskPage {
    pub tasks: Vec<RouterTask>,
    pub next: Option<RouterTaskCursor>,
    pub revision: u64,
}

pub(super) const SELECT_TASKS: &str =
    "SELECT task_id, plan_key, item_key, title, acceptance, depends_on,
            position, row_rev, goal_rev, state, create_digest
     FROM router_tasks WHERE root_session_id = ?1 AND scope_key = ?2";

pub(super) fn read_task(row: &Row<'_>) -> StoreResult<RouterTask> {
    Ok(RouterTask {
        task_id: BoardTaskId::new(row.get::<_, String>(0)?)?,
        plan_key: row.get(1)?,
        item_key: row.get(2)?,
        title: row.get(3)?,
        acceptance: row.get(4)?,
        depends_on: serde_json::from_str(&row.get::<_, String>(5)?)?,
        position: row.get(6)?,
        row_rev: row.get(7)?,
        goal_rev: row.get(8)?,
        deleted: row.get::<_, String>(9)? == "deleted",
    })
}

pub(super) fn validate_key(key: &str) -> StoreResult<()> {
    if key.is_empty() || key.trim() != key || key.chars().any(char::is_control)
    {
        return Err(StoreError::InvalidRouterTask("invalid key"));
    }
    Ok(())
}

fn validate_goal(title: &str, acceptance: &str) -> StoreResult<()> {
    if title.len() > 4096 || acceptance.len() > 65_536 {
        return Err(StoreError::InvalidRouterTask(
            "title or acceptance too long",
        ));
    }
    if title.trim().is_empty() || acceptance.trim().is_empty() {
        return Err(StoreError::InvalidRouterTask("empty title or acceptance"));
    }
    Ok(())
}

impl RouterTaskScope {
    // Every write stamps all affected rows with the next scope revision.
    // Tombstones participate in MAX so a deletion cannot rewind the cursor.
    pub(super) fn revision(&self, conn: &Connection) -> StoreResult<u64> {
        validate_key(&self.root_session_id)?;
        validate_key(&self.scope_key)?;
        let (retired, revision): (bool, u64) = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM router_tasks
                           WHERE root_session_id = ?1 AND state = 'root_deleted'),
                    COALESCE((SELECT MAX(change_rev) FROM router_tasks
                              WHERE root_session_id = ?1 AND scope_key = ?2), 0)",
            params![self.root_session_id, self.scope_key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(StoreError::from_sqlite)?;
        if retired {
            return Err(StoreError::RouterTaskNotFound);
        }
        Ok(revision)
    }
}

impl RuntimeStore {
    /// Reads up to 256 open goals using a keyset and one read snapshot.
    pub fn router_task_page(
        &self,
        scope: &RouterTaskScope,
        cursor: Option<&RouterTaskCursor>,
        limit: usize,
    ) -> StoreResult<RouterTaskPage> {
        if !(1..=256).contains(&limit) {
            return Err(StoreError::InvalidRouterTask("invalid page size"));
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(StoreError::from_sqlite)?;
        let revision = scope.revision(&tx)?;
        if cursor
            .is_some_and(|key| key.scope != *scope || key.revision != revision)
        {
            return Err(StoreError::RouterTaskConflict);
        }
        let (position, task_id) =
            cursor.map_or((0, ""), |key| (key.position, key.task_id.as_str()));
        let mut stmt = tx
            .prepare(&format!(
                "{SELECT_TASKS} AND state = 'open'
             AND (position, task_id) > (?3, ?4)
             ORDER BY position, task_id LIMIT ?5"
            ))
            .map_err(StoreError::from_sqlite)?;
        let mut rows = stmt
            .query(params![
                scope.root_session_id,
                scope.scope_key,
                position,
                task_id,
                limit + 1
            ])
            .map_err(StoreError::from_sqlite)?;
        let mut tasks = Vec::with_capacity(limit);
        let mut next = None;
        while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
            if tasks.len() == limit {
                next = tasks.last().map(|task: &RouterTask| RouterTaskCursor {
                    scope: scope.clone(),
                    revision,
                    position: task.position,
                    task_id: task.task_id.clone(),
                });
                break;
            }
            tasks.push(read_task(row)?);
        }
        drop(rows);
        drop(stmt);
        tx.commit().map_err(StoreError::from_sqlite)?;
        drop(conn);
        Ok(RouterTaskPage {
            tasks,
            next,
            revision,
        })
    }

    /// Permanently scrub all goals of a deleted root. A retired root cannot
    /// be reopened by restoring a session file or replaying an old submission.
    pub fn retire_router_tasks(
        &self,
        root_session_id: &str,
    ) -> StoreResult<()> {
        validate_key(root_session_id)?;
        self.with_short_write_tx(|tx| {
            let (total, pending): (usize, usize) = tx.tx.query_row(
                "SELECT COUNT(*), COUNT(*) FILTER (WHERE state <> 'root_deleted')
                 FROM router_tasks WHERE root_session_id = ?1",
                [root_session_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(StoreError::from_sqlite)?;
            if total == 0 {
                // A peer may have passed host admission but not yet committed
                // the root's first goal. Fence that write under the same lock.
                let id = BoardTaskId::generate();
                let inserted = tx.tx.execute(
                    "INSERT INTO router_tasks (
                        task_id, root_session_id, scope_key, plan_key, item_key,
                        source_key, create_digest, title, acceptance, depends_on,
                        position, row_rev, goal_rev, change_rev, state
                     ) VALUES (?1, ?2, '', ?1, ?1, ?1, lower(hex(zeroblob(32))),
                               '', '', '[]', 0, 1, 1, 1, 'root_deleted')",
                    params![id.as_str(), root_session_id],
                ).map_err(StoreError::from_sqlite)?;
                if inserted != 1 {
                    return Err(StoreError::RouterTaskConflict);
                }
            } else if pending != 0 {
                let now=self.intake_now_ms(0);
                let receipts=tx.tx.prepare("SELECT receipt_id FROM unified_intake WHERE root_session_id=?1 AND status IN ('prepared','queued','claimed','running')")?
                    .query_map([root_session_id],|row|row.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
                for receipt in receipts{
                    super::unified_intake::cancel_receipt(&tx.tx,&receipt,now)?;
                }
                super::unified_intake::bump_visible_revision_in_tx(&tx.tx,now)?;
                // Retain the assignment chain when receipts or operation evidence reference it.
                tx.tx.execute("UPDATE task_assignments SET phase='cancelled',ready=0,row_rev=row_rev+1
                    WHERE task_id IN (SELECT task_id FROM router_tasks WHERE root_session_id=?1)
                    AND phase IN ('prepared','reserved','bound')",[root_session_id])?;
                tx.tx.execute("DELETE FROM task_assignments WHERE task_id IN
                    (SELECT task_id FROM router_tasks WHERE root_session_id=?1)
                    AND NOT EXISTS (SELECT 1 FROM task_assignments a WHERE a.task_id=task_assignments.task_id AND
                       (EXISTS(SELECT 1 FROM unified_intake u WHERE u.assignment_id=a.assignment_id)
                        OR EXISTS(SELECT 1 FROM external_op_intents e WHERE e.assignment_id=a.assignment_id)))",[root_session_id])?;
                // Empty scope keys are never admitted. This avoids transient
                // uniqueness collisions with arbitrary local item keys.
                let changed = tx.tx.execute(
                    "UPDATE router_tasks SET state = 'root_deleted', scope_key = '',
                        plan_key = task_id, item_key = task_id, source_key = task_id,
                        create_digest = lower(hex(zeroblob(32))),
                        title = '', acceptance = '', depends_on = '[]'
                     WHERE root_session_id = ?1 AND state <> 'root_deleted'",
                    [root_session_id],
                ).map_err(StoreError::from_sqlite)?;
                if changed != pending {
                    return Err(StoreError::RouterTaskConflict);
                }
            }
            Ok(())
        })
    }
}
