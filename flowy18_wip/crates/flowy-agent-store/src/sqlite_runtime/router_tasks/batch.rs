//! Commit a complete initial submission or explicit append exactly once.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use super::{
    RouterTask, RouterTaskDraft, RouterTaskScope, RuntimeStore, SELECT_TASKS,
    read_task, revision::check_dependencies, validate_goal, validate_key,
};
use crate::ids::{BoardTaskId, ContentDigest};
use crate::sqlite_runtime::{AssignmentDraft, assignments::insert_assignment};
use crate::store_error::{StoreError, StoreResult};

impl RuntimeStore {
    /// The initial submission owns the plan key. Each append requires its own
    /// durable submission. Replays return current rows, including tombstones.
    pub fn save_router_tasks(
        &self,
        scope: &RouterTaskScope,
        source_key: &str,
        append_to: Option<&str>,
        items: &[RouterTaskDraft],
    ) -> StoreResult<Vec<RouterTask>> {
        self.save_batch(scope, source_key, append_to, items, None)
    }

    /// Commit one prepared assignment per item in input order. Replays
    /// observe current tasks without reopening any assignment.
    pub fn save_scheduled_tasks(
        &self,
        scope: &RouterTaskScope,
        source_key: &str,
        items: &[RouterTaskDraft],
        roles: &[AssignmentDraft],
    ) -> StoreResult<Vec<RouterTask>> {
        if items.len() != roles.len() {
            return Err(StoreError::InvalidRouterTask(
                "assignment count mismatch",
            ));
        }
        self.save_batch(scope, source_key, None, items, Some(roles))
    }

    fn save_batch(
        &self,
        scope: &RouterTaskScope,
        source_key: &str,
        append_to: Option<&str>,
        items: &[RouterTaskDraft],
        roles: Option<&[AssignmentDraft]>,
    ) -> StoreResult<Vec<RouterTask>> {
        validate_key(source_key)?;
        if let Some(plan_key) = append_to {
            validate_key(plan_key)?;
            if source_key == plan_key {
                return Err(StoreError::RouterTaskConflict);
            }
        }
        let digest = batch_digest(append_to, items)?;
        // Preserve the plan-only digest. Bind scheduled replays to the
        // original role requests even after replacement or goal revision.
        let digest = if let Some(roles) = roles {
            ContentDigest::from_bytes(&serde_json::to_vec(&(digest, roles))?)
                .to_hex()
        } else {
            digest
        };
        let plan_key = append_to.unwrap_or(source_key);
        self.with_short_write_tx(|tx| {
            let conn = &tx.tx;
            let revision = scope.revision(conn)?;
            if let Some(tasks) = replay(conn, scope, source_key, plan_key, &digest, items)? {
                return Ok(tasks);
            }
            let tasks = resolve_batch(conn, scope, plan_key, append_to.is_some(), items)?;
            let mut insert = conn.prepare(
                "INSERT INTO router_tasks(
                    task_id, root_session_id, scope_key, plan_key, item_key,
                    source_key, create_digest, title, acceptance, depends_on,
                    position, row_rev, goal_rev, change_rev
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1, 1, ?12)"
            ).map_err(StoreError::from_sqlite)?;
            for task in &tasks {
                let changed = insert.execute(params![
                    task.task_id.as_str(), scope.root_session_id, scope.scope_key,
                    plan_key, task.item_key, source_key, digest, task.title,
                    task.acceptance, serde_json::to_string(&task.depends_on)?,
                    task.position, revision + 1,
                ]).map_err(StoreError::from_sqlite)?;
                if changed != 1 {
                    return Err(StoreError::RouterTaskConflict);
                }
            }
            if tasks.iter().any(|task| !task.depends_on.is_empty()) {
                check_dependencies(conn, scope, plan_key)?;
            }
            if let Some(roles) = roles {
                for (task, role) in tasks.iter().zip(roles) {
                    insert_assignment(conn, scope, &task.task_id, task.goal_rev, role, None)?;
                }
            }
            Ok(tasks)
        })
    }
}

// Order assigns initial positions. Only the predecessor set is order-independent.
// Never recompute this digest from editable fields in persisted rows.
fn batch_digest(
    append_to: Option<&str>,
    items: &[RouterTaskDraft],
) -> StoreResult<String> {
    if items.is_empty() {
        return Err(StoreError::InvalidRouterTask("empty batch"));
    }
    let mut keys = HashSet::with_capacity(items.len());
    let mut normalized = Vec::with_capacity(items.len());
    for draft in items {
        if draft.item_key.len() > 256 {
            return Err(StoreError::InvalidRouterTask("item key too long"));
        }
        validate_key(&draft.item_key)?;
        validate_goal(&draft.title, &draft.acceptance)?;
        if !keys.insert(&draft.item_key) {
            return Err(StoreError::InvalidRouterTask("duplicate item key"));
        }
        let mut dependencies: Vec<_> = draft.depends_on.iter().collect();
        dependencies.sort_unstable();
        dependencies.dedup();
        normalized.push((
            &draft.item_key,
            &draft.title,
            &draft.acceptance,
            dependencies,
        ));
    }
    let bytes = serde_json::to_vec(&(append_to, normalized))?;
    Ok(ContentDigest::from_bytes(&bytes).to_hex())
}

fn replay(
    conn: &Connection,
    scope: &RouterTaskScope,
    source_key: &str,
    plan_key: &str,
    digest: &str,
    items: &[RouterTaskDraft],
) -> StoreResult<Option<Vec<RouterTask>>> {
    let mut stmt = conn
        .prepare(&format!("{SELECT_TASKS} AND source_key = ?3"))
        .map_err(StoreError::from_sqlite)?;
    let mut rows = stmt
        .query(params![scope.root_session_id, scope.scope_key, source_key])
        .map_err(StoreError::from_sqlite)?;
    let mut found = HashMap::new();
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        let task = read_task(row)?;
        if task.plan_key != plan_key || row.get::<_, String>(10)? != digest {
            return Err(StoreError::RouterTaskConflict);
        }
        found.insert(task.item_key.clone(), task);
    }
    if found.is_empty() {
        return Ok(None);
    }
    if found.len() != items.len() {
        return Err(StoreError::RouterTaskConflict);
    }
    items
        .iter()
        .map(|draft| {
            found
                .remove(&draft.item_key)
                .ok_or(StoreError::RouterTaskConflict)
        })
        .collect::<StoreResult<_>>()
        .map(Some)
}

fn resolve_batch(
    conn: &Connection,
    scope: &RouterTaskScope,
    plan_key: &str,
    append: bool,
    items: &[RouterTaskDraft],
) -> StoreResult<Vec<RouterTask>> {
    // Only live members of this plan can be named as predecessors. A deleted
    // member still owns its local key and initial submission identity.
    let mut ids = HashMap::new();
    let mut has_initial = false;
    let mut stmt = conn
        .prepare(
            "SELECT item_key, task_id, state = 'open', source_key = ?3
         FROM router_tasks WHERE root_session_id = ?1 AND scope_key = ?2
                             AND plan_key = ?3",
        )
        .map_err(StoreError::from_sqlite)?;
    let mut rows = stmt
        .query(params![scope.root_session_id, scope.scope_key, plan_key])
        .map_err(StoreError::from_sqlite)?;
    while let Some(row) = rows.next().map_err(StoreError::from_sqlite)? {
        if !append {
            return Err(StoreError::RouterTaskConflict);
        }
        let live: bool = row.get(2)?;
        let id = if live {
            Some(BoardTaskId::new(row.get::<_, String>(1)?)?)
        } else {
            None
        };
        ids.insert(row.get::<_, String>(0)?, id);
        has_initial |= row.get::<_, bool>(3)?;
    }
    if append && !has_initial {
        return Err(StoreError::RouterTaskNotFound);
    }
    for draft in items {
        if ids
            .insert(draft.item_key.clone(), Some(BoardTaskId::generate()))
            .is_some()
        {
            return Err(StoreError::RouterTaskConflict);
        }
    }
    let last: Option<u64> = conn.query_row(
        "SELECT MAX(position) FROM router_tasks
         WHERE root_session_id = ?1 AND scope_key = ?2 AND state IN ('open','deleted')",
        params![scope.root_session_id, scope.scope_key],
        |row| row.get(0),
    ).map_err(StoreError::from_sqlite)?;
    let first_position = last.map_or(0, |value| value + 1);
    let mut tasks = Vec::with_capacity(items.len());
    for (position, draft) in (first_position..).zip(items) {
        let mut depends_on = draft
            .depends_on
            .iter()
            .map(|key| {
                ids.get(key)
                    .and_then(Option::as_ref)
                    .cloned()
                    .ok_or(StoreError::InvalidRouterTask("unknown predecessor"))
            })
            .collect::<StoreResult<Vec<_>>>()?;
        depends_on.sort_unstable();
        depends_on.dedup();
        let task_id = ids
            .get(&draft.item_key)
            .and_then(Option::as_ref)
            .ok_or(StoreError::RouterTaskConflict)?
            .clone();
        tasks.push(RouterTask {
            task_id,
            plan_key: plan_key.to_owned(),
            item_key: draft.item_key.clone(),
            title: draft.title.clone(),
            acceptance: draft.acceptance.clone(),
            depends_on,
            position,
            row_rev: 1,
            goal_rev: 1,
            deleted: false,
        });
    }
    Ok(tasks)
}
