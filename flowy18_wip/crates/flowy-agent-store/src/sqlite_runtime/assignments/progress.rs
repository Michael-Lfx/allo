//! Scope-bound batch reads and exact witnesses for the required upstream slots.
use super::{
    AssignmentOutcome, AssignmentPhase, AssignmentProgress, Connection,
    OptionalExtension, RouterAssignment, RouterTask, RouterTaskScope,
    RuntimeStore, SELECT, SELECT_TASKS, StoreError, StoreResult, current,
    params, read, read_task, require,
};
use std::collections::{HashMap, HashSet};

fn rows(
    conn: &Connection,
    scope: &RouterTaskScope,
    tasks: &[RouterTask],
) -> StoreResult<Vec<RouterAssignment>> {
    select_rows(conn, scope, tasks, &[])
}

fn select_rows(
    conn: &Connection,
    scope: &RouterTaskScope,
    tasks: &[RouterTask],
    visible_workers: &[String],
) -> StoreResult<Vec<RouterAssignment>> {
    let ids = serde_json::to_string(
        &tasks.iter().map(|t| &t.task_id).collect::<Vec<_>>(),
    )?;
    let mut stmt = conn.prepare(&format!(
        "{SELECT} AND t.state='open' AND t.goal_rev=a.goal_rev AND
        (a.task_id IN (SELECT value FROM json_each(?3)) OR
          (a.work_id IN (SELECT value FROM json_each(?4)) AND a.phase='bound' AND a.ready=1))
        AND a.phase<>'superseded'
        ORDER BY a.task_id,a.slot_key"
    ))?;
    let mut matches = stmt.query(params![
        scope.root_session_id,
        scope.scope_key,
        ids,
        serde_json::to_string(visible_workers)?
    ])?;
    let mut result = Vec::new();
    while let Some(row) = matches.next()? {
        result.push(read(row)?);
    }
    Ok(result)
}

fn verified(a: &RouterAssignment) -> bool {
    a.phase == AssignmentPhase::Bound
        && a.outcome == Some(AssignmentOutcome::Verified)
}

// Capture direct edges only. Validate the frozen edges of each predecessor, once per
// goal, so that replacing a grandparent cannot silently release a grandchild.
pub(super) fn inputs(
    conn: &Connection,
    scope: &RouterTaskScope,
    task: &RouterTask,
) -> StoreResult<String> {
    walk_inputs(conn, scope, task, |_| {})
}

fn walk_inputs(
    conn: &Connection,
    scope: &RouterTaskScope,
    task: &RouterTask,
    mut visit: impl FnMut(&RouterAssignment),
) -> StoreResult<String> {
    let mut seen = HashSet::new();
    let mut pending = vec![task.clone()];
    let mut root = None;
    while let Some(goal) = pending.pop() {
        if !seen.insert(goal.task_id.clone()) {
            continue;
        }
        let mut refs = Vec::new();
        for id in &goal.depends_on {
            let query = format!(
                "{SELECT_TASKS} AND task_id=?3 AND state='open' AND plan_key=?4"
            );
            let dep = conn
                .query_row(
                    &query,
                    params![
                        scope.root_session_id,
                        scope.scope_key,
                        id.as_str(),
                        task.plan_key
                    ],
                    |row| Ok(read_task(row)),
                )
                .optional()?
                .ok_or(StoreError::RouterTaskNotFound)??;
            let required = rows(conn, scope, std::slice::from_ref(&dep))?
                .into_iter()
                .filter(|r| r.required)
                .collect::<Vec<_>>();
            require(!required.is_empty() && required.iter().all(verified))?;
            for predecessor in &required {
                visit(predecessor);
            }
            refs.extend(
                required.into_iter().map(|r| (r.assignment_id, r.row_rev)),
            );
            pending.push(dep);
        }
        refs.sort_unstable();
        let frozen = serde_json::to_string(&refs)?;
        if goal.task_id == task.task_id {
            root = Some(frozen);
        } else {
            for a in rows(conn, scope, &[goal])?.iter().filter(|a| a.required) {
                require(a.inputs.as_ref() == Some(&frozen))?;
            }
        }
    }
    root.ok_or(StoreError::RouterTaskConflict)
}

impl RuntimeStore {
    /// Return the frozen predecessors for live artifact verification outside
    /// the transaction. Claim and settlement compare their revisions again.
    pub fn assignment_predecessors(
        &self,
        scope: &RouterTaskScope,
        row: &RouterAssignment,
    ) -> StoreResult<Vec<RouterAssignment>> {
        self.assignment_snapshot(|conn| {
            let goal = super::checked(conn, scope, row)?;
            let mut predecessors = std::collections::BTreeMap::new();
            let snapshot = walk_inputs(conn, scope, &goal, |a| {
                predecessors
                    .entry(a.assignment_id.clone())
                    .or_insert_with(|| a.clone());
            })?;
            require(row.inputs.as_ref() == Some(&snapshot))?;
            Ok(predecessors.into_values().collect())
        })
    }

    /// Load the associations of a page in one read snapshot. Reject stale pages.
    pub fn task_assignments(
        &self,
        scope: &RouterTaskScope,
        tasks: &[RouterTask],
    ) -> StoreResult<Vec<RouterAssignment>> {
        self.read_associations(scope, tasks, None, &[])
    }

    /// Resolve current ownership for visible members even outside the task page.
    /// A page revision covers task changes, while each returned row has its own revision.
    pub fn page_assignments(
        &self,
        scope: &RouterTaskScope,
        page: &crate::RouterTaskPage,
        visible_workers: &[String],
    ) -> StoreResult<Vec<RouterAssignment>> {
        self.read_associations(
            scope,
            &page.tasks,
            Some(page.revision),
            visible_workers,
        )
    }

    fn read_associations(
        &self,
        scope: &RouterTaskScope,
        tasks: &[RouterTask],
        revision: Option<u64>,
        visible_workers: &[String],
    ) -> StoreResult<Vec<RouterAssignment>> {
        let ids = serde_json::to_string(
            &tasks.iter().map(|t| &t.task_id).collect::<Vec<_>>(),
        )?;
        let mut expected = tasks
            .iter()
            .map(|t| (&t.task_id, t))
            .collect::<HashMap<_, _>>();
        require(expected.len() == tasks.len())?;
        let query = format!(
            "{SELECT_TASKS} AND state='open' AND task_id IN (SELECT value FROM json_each(?3))"
        );
        self.assignment_snapshot(|tx| {
            let current = scope.revision(tx)?;
            require(revision.is_none_or(|r| r == current))?;
            let mut stmt = tx.prepare(&query)?;
            let mut found = stmt.query(params![
                scope.root_session_id,
                scope.scope_key,
                ids
            ])?;
            while let Some(row) = found.next()? {
                let task = read_task(row)?;
                require(expected.remove(&task.task_id) == Some(&task))?;
            }
            require(expected.is_empty())?;
            select_rows(tx, scope, tasks, visible_workers)
        })
    }

    pub fn assignment_progress(
        &self,
        scope: &RouterTaskScope,
        task: &RouterTask,
    ) -> StoreResult<AssignmentProgress> {
        self.assignment_snapshot(|tx| {
            let live = current(tx, scope, &task.task_id, task.goal_rev)?;
            let active = rows(tx, scope, std::slice::from_ref(&live))?;
            let mut required_verified = active.iter().any(|a| a.required)
                && active.iter().filter(|a| a.required).all(verified);
            if required_verified {
                match inputs(tx, scope, &live) {
                    Ok(snapshot) => {
                        required_verified = active
                            .iter()
                            .filter(|a| a.required)
                            .all(|a| a.inputs.as_ref() == Some(&snapshot));
                    }
                    Err(
                        StoreError::RouterTaskConflict
                        | StoreError::RouterTaskNotFound,
                    ) => required_verified = false,
                    Err(err) => return Err(err),
                }
            }
            let all_settled = !active.is_empty()
                && active.iter().all(|a| {
                    !a.unresolved()
                        && (a.phase == AssignmentPhase::Cancelled
                            || a.outcome.is_some())
                });
            Ok(AssignmentProgress {
                required_verified,
                all_settled,
            })
        })
    }
}
