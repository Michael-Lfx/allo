//! Versioned edits and checks of the resulting live plan inside the write transaction.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use super::{
    RouterTask, RouterTaskChange, RouterTaskScope, RuntimeStore, SELECT_TASKS,
    read_task, validate_goal,
};
use crate::ids::BoardTaskId;
use crate::store_error::{StoreError, StoreResult};

impl RuntimeStore {
    /// Edit an open goal, delete it or explicitly restore its last contents.
    /// The expected revision and previous state must both match at update.
    pub fn change_router_task(
        &self,
        scope: &RouterTaskScope,
        id: &BoardTaskId,
        expected_row_rev: u64,
        change: RouterTaskChange,
    ) -> StoreResult<RouterTask> {
        self.with_short_write_tx(|tx| {
            let conn = &tx.tx;
            let revision = scope.revision(conn)?;
            let mut task = conn
                .query_row(
                    &format!("{SELECT_TASKS} AND task_id = ?3"),
                    params![
                        scope.root_session_id,
                        scope.scope_key,
                        id.as_str()
                    ],
                    |row| Ok(read_task(row)),
                )
                .optional()
                .map_err(StoreError::from_sqlite)?
                .ok_or(StoreError::RouterTaskNotFound)??;
            let restore = matches!(change, RouterTaskChange::Restore);
            if task.row_rev != expected_row_rev || task.deleted != restore {
                return Err(StoreError::RouterTaskConflict);
            }
            let prior_goal=task.goal_rev;
            let graph_changed = task.apply(change)?;
            if task.deleted || task.goal_rev != prior_goal {
                let now=self.intake_now_ms(0);
                let receipts=conn.prepare("SELECT receipt_id FROM unified_intake WHERE board_task_id=?1 AND goal_rev=?2 AND status IN ('prepared','queued','claimed','running')")?
                    .query_map(params![id.as_str(),prior_goal],|row|row.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
                for receipt in receipts{
                    crate::sqlite_runtime::unified_intake::cancel_receipt(conn,&receipt,now)?;
                }
                crate::sqlite_runtime::unified_intake::bump_visible_revision_in_tx(conn,now)?;
                conn.execute("UPDATE task_assignments SET phase='cancelled',ready=0,row_rev=row_rev+1
                    WHERE task_id=?1 AND goal_rev=?2 AND phase IN ('prepared','reserved','bound')",params![id.as_str(),prior_goal])?;
            }
            let affected = conn
                .execute(
                    "UPDATE router_tasks SET title = ?4, acceptance = ?5,
                    depends_on = ?6, position = ?7, state = ?8,
                    row_rev = ?9, goal_rev = ?10, change_rev = ?11
                 WHERE root_session_id = ?1 AND scope_key = ?2 AND task_id = ?3
                    AND row_rev = ?12 AND state = ?13",
                    params![
                        scope.root_session_id,
                        scope.scope_key,
                        id.as_str(),
                        task.title,
                        task.acceptance,
                        serde_json::to_string(&task.depends_on)?,
                        task.position,
                        if task.deleted { "deleted" } else { "open" },
                        task.row_rev,
                        task.goal_rev,
                        revision + 1,
                        expected_row_rev,
                        if restore { "deleted" } else { "open" },
                    ],
                )
                .map_err(StoreError::from_sqlite)?;
            if affected != 1 {
                return Err(StoreError::RouterTaskConflict);
            }
            if graph_changed {
                check_dependencies(conn, scope, &task.plan_key)?;
            }
            Ok(task)
        })
    }
}

impl RouterTask {
    fn apply(&mut self, change: RouterTaskChange) -> StoreResult<bool> {
        self.row_rev += 1;
        match change {
            RouterTaskChange::Edit {
                title,
                acceptance,
                mut depends_on,
                position,
            } => {
                validate_goal(&title, &acceptance)?;
                // Keep headroom for automatic appends in SQLite's signed
                // position column, even after an extreme manual reorder.
                if position > i64::MAX.unsigned_abs() / 2 {
                    return Err(StoreError::InvalidRouterTask(
                        "invalid position",
                    ));
                }
                depends_on.sort_unstable();
                depends_on.dedup();
                let changed = self.depends_on != depends_on;
                if changed || self.acceptance != acceptance {
                    self.goal_rev += 1;
                }
                self.title = title;
                self.acceptance = acceptance;
                self.depends_on = depends_on;
                self.position = position;
                Ok(changed)
            }
            RouterTaskChange::Delete => {
                self.deleted = true;
                Ok(true)
            }
            RouterTaskChange::Restore => {
                self.deleted = false;
                self.goal_rev += 1;
                Ok(true)
            }
        }
    }
}

// Iterative topological traversal avoids a recursion bound on long plans.
// Missing, deleted or out-of-plan predecessors can never release an edge.
pub(super) fn check_dependencies(
    conn: &Connection,
    scope: &RouterTaskScope,
    plan_key: &str,
) -> StoreResult<()> {
    let mut stmt = conn.prepare(
        "SELECT task_id, depends_on FROM router_tasks
         WHERE root_session_id = ?1 AND scope_key = ?2 AND plan_key = ?3 AND state = 'open'"
    ).map_err(StoreError::from_sqlite)?;
    let mut rows = stmt
        .query(params![scope.root_session_id, scope.scope_key, plan_key])
        .map_err(StoreError::from_sqlite)?;
    let mut pending = HashMap::new();
    let mut successors = HashMap::<BoardTaskId, Vec<BoardTaskId>>::new();
    let mut ready = Vec::new();
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        let id = BoardTaskId::new(row.get::<_, String>(0)?)?;
        let dependencies: Vec<BoardTaskId> =
            serde_json::from_str(&row.get::<_, String>(1)?)?;
        if dependencies.is_empty() {
            ready.push(id);
        } else {
            pending.insert(id.clone(), dependencies.len());
            for predecessor in dependencies {
                successors.entry(predecessor).or_default().push(id.clone());
            }
        }
    }
    while let Some(id) = ready.pop() {
        if let Some(children) = successors.remove(&id) {
            for child in children {
                if let Some(count) = pending.get_mut(&child) {
                    *count -= 1;
                    if *count == 0 {
                        pending.remove(&child);
                        ready.push(child);
                    }
                }
            }
        }
    }
    if !pending.is_empty() {
        return Err(StoreError::InvalidRouterTask(
            "missing or cyclic predecessor",
        ));
    }
    Ok(())
}
