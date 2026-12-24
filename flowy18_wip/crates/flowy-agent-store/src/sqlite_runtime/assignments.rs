//! Versioned responsibilities. All cross-store work stays outside SQL transactions.
mod activation;
pub(super) use activation::{check_claim, record_claim};
mod decision;
pub(super) use decision::insert as insert_assignment;
mod progress;

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::router_tasks::{SELECT_TASKS, read_task, validate_key};
use super::{RouterTask, RouterTaskScope, RuntimeStore};
use crate::{
    AssignmentId, BoardTaskId, ContentDigest, StoreError, StoreResult,
    WorkSlotId,
};

/// One slot in a complete declaration on a goal revision.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AssignmentDraft {
    pub slot_key: String,
    pub required: bool,
    pub operation_key: String,
    pub grant_id: String,
    pub origin_id: String,
    pub fingerprint: ContentDigest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignmentPhase {
    Prepared,
    Reserved,
    Bound,
    Superseded,
    Cancelled,
}

/// Evidence from the exact submission, independent of delivery to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignmentOutcome {
    Verified,
    Missing,
    Failed,
    Cancelled,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssignmentAttempt {
    pub attempt_id: String,
    pub submission_id: String,
    pub slot: WorkSlotId,
    pub now_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterAssignment {
    pub assignment_id: AssignmentId,
    pub task_id: BoardTaskId,
    pub goal_rev: u64,
    pub slot_key: String,
    pub required: bool,
    pub grant_id: String,
    pub origin_id: String,
    pub replaces_id: Option<AssignmentId>,
    pub phase: AssignmentPhase,
    pub row_rev: u64,
    pub work_id: Option<String>,
    pub contract_rev: Option<u64>,
    pub receipt_id: Option<String>,
    pub requirements: Option<String>,
    pub ready: bool,
    pub attempt_id: Option<String>,
    pub submission_id: Option<String>,
    pub outcome: Option<AssignmentOutcome>,
    operation_key: String,
    request_digest: String,
    inputs: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssignmentProgress {
    pub required_verified: bool,
    pub all_settled: bool,
}

const SELECT: &str="SELECT a.assignment_id,a.task_id,a.goal_rev,a.slot_key,a.required,a.grant_id,
    a.origin_id,a.replaces_id,a.phase,a.row_rev,a.work_id,a.contract_rev,a.receipt_id,a.ready,
    a.attempt_id,a.submission_id,a.outcome,a.operation_key,a.request_digest,a.inputs,a.requirements
    FROM task_assignments a JOIN router_tasks t USING(task_id)
    WHERE t.root_session_id=?1 AND t.scope_key=?2";

fn read(row: &Row<'_>) -> StoreResult<RouterAssignment> {
    let phase = match row.get::<_, String>(8)?.as_str() {
        "prepared" => AssignmentPhase::Prepared,
        "reserved" => AssignmentPhase::Reserved,
        "bound" => AssignmentPhase::Bound,
        "cancelled" => AssignmentPhase::Cancelled,
        "superseded" => AssignmentPhase::Superseded,
        _ => return Err(StoreError::InvalidRouterTask("unknown phase")),
    };
    let outcome = match row.get::<_, Option<String>>(16)?.as_deref() {
        None => None,
        Some("verified") => Some(AssignmentOutcome::Verified),
        Some("missing") => Some(AssignmentOutcome::Missing),
        Some("failed") => Some(AssignmentOutcome::Failed),
        Some("uncertain") => Some(AssignmentOutcome::Uncertain),
        Some("cancelled") => Some(AssignmentOutcome::Cancelled),
        _ => return Err(StoreError::InvalidRouterTask("unknown outcome")),
    };
    Ok(RouterAssignment {
        assignment_id: AssignmentId::new(row.get::<_, String>(0)?)?,
        task_id: BoardTaskId::new(row.get::<_, String>(1)?)?,
        goal_rev: row.get(2)?,
        slot_key: row.get(3)?,
        required: row.get(4)?,
        grant_id: row.get(5)?,
        origin_id: row.get(6)?,
        replaces_id: row
            .get::<_, Option<String>>(7)?
            .map(AssignmentId::new)
            .transpose()?,
        phase,
        row_rev: row.get(9)?,
        work_id: row.get(10)?,
        contract_rev: row.get(11)?,
        receipt_id: row.get(12)?,
        requirements: row.get(20)?,
        ready: row.get(13)?,
        attempt_id: row.get(14)?,
        submission_id: row.get(15)?,
        outcome,
        operation_key: row.get(17)?,
        request_digest: row.get(18)?,
        inputs: row.get(19)?,
    })
}

fn get(
    conn: &Connection,
    scope: &RouterTaskScope,
    id: &AssignmentId,
) -> StoreResult<RouterAssignment> {
    conn.query_row(
        &format!("{SELECT} AND a.assignment_id=?3"),
        params![scope.root_session_id, scope.scope_key, id.as_str()],
        |row| Ok(read(row)),
    )
    .optional()?
    .ok_or(StoreError::RouterTaskNotFound)?
}

fn current(
    conn: &Connection,
    scope: &RouterTaskScope,
    id: &BoardTaskId,
    goal_rev: u64,
) -> StoreResult<RouterTask> {
    let task = conn
        .query_row(
            &format!("{SELECT_TASKS} AND task_id=?3 AND state='open'"),
            params![scope.root_session_id, scope.scope_key, id.as_str()],
            |row| Ok(read_task(row)),
        )
        .optional()?
        .ok_or(StoreError::RouterTaskNotFound)??;
    require(task.goal_rev == goal_rev)?;
    Ok(task)
}
const fn require(ok: bool) -> StoreResult<()> {
    if !ok {
        return Err(StoreError::RouterTaskConflict);
    }
    Ok(())
}

fn checked(
    conn: &Connection,
    scope: &RouterTaskScope,
    a: &RouterAssignment,
) -> StoreResult<RouterTask> {
    require(get(conn, scope, &a.assignment_id)? == *a)?;
    current(conn, scope, &a.task_id, a.goal_rev)
}

impl RuntimeStore {
    fn assignment_snapshot<T>(
        &self,
        query: impl FnOnce(&Connection) -> StoreResult<T>,
    ) -> StoreResult<T> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let value = query(&tx)?;
        tx.commit()?;
        drop(conn);
        Ok(value)
    }
    /// Fetch a historical row within its original scope, including replacements.
    pub fn assignment(
        &self,
        scope: &RouterTaskScope,
        id: &AssignmentId,
    ) -> StoreResult<RouterAssignment> {
        let conn = self.lock_conn()?;
        get(&conn, scope, id)
    }
    /// Resolve a business identity directly, without traversing a paging cursor.
    pub fn assignment_goal(
        &self,
        scope: &RouterTaskScope,
        id: &BoardTaskId,
        goal_rev: u64,
    ) -> StoreResult<RouterTask> {
        let conn = self.lock_conn()?;
        current(&conn, scope, id, goal_rev)
    }
}
