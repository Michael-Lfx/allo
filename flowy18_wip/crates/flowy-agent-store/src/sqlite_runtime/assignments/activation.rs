//! The durable execution gate. Each transition checks the exact previous row.
use super::{
    AssignmentAttempt, AssignmentOutcome, AssignmentPhase, Connection,
    RouterAssignment, RouterTaskScope, RuntimeStore, StoreError, StoreResult,
    checked, get, params, progress, require, validate_key,
};
use crate::{TaskScopeRecord, WorkQueueItem};

const SCHEDULED_SLOT: &str = "scheduled-read-v1";

fn recheck(
    conn: &Connection,
    scope: &RouterTaskScope,
    a: &RouterAssignment,
) -> StoreResult<()> {
    let task = checked(conn, scope, a)?;
    let snapshot = progress::inputs(conn, scope, &task)?;
    require(a.inputs.as_ref() == Some(&snapshot))
}
fn available(conn: &Connection, a: &RouterAssignment) -> StoreResult<()> {
    let blocked: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_assignments
        WHERE task_id=?1 AND goal_rev<>?2 AND attempt_id IS NOT NULL
        AND (outcome IS NULL OR outcome='uncertain'))",
        params![a.task_id.as_str(), a.goal_rev],
        |row| row.get(0),
    )?;
    require(!blocked)
}
fn eligible(
    conn: &Connection,
    scope: &RouterTaskScope,
    a: &RouterAssignment,
) -> StoreResult<()> {
    require(
        a.phase == AssignmentPhase::Bound
            && a.ready
            && (a.attempt_id.is_none()
                || a.outcome == Some(AssignmentOutcome::Failed)),
    )?;
    recheck(conn, scope, a)?;
    available(conn, a)?;
    let queued:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM work_queue WHERE task_id=?1 AND session_id=?2
        AND (status='queued' OR (status='failed' AND ?3)))",
        params![a.receipt_id,a.work_id,a.outcome==Some(AssignmentOutcome::Failed)],|row|row.get(0))?;
    require(queued)
}

fn updated(
    conn: &Connection,
    scope: &RouterTaskScope,
    a: &RouterAssignment,
    affected: usize,
) -> StoreResult<RouterAssignment> {
    require(affected == 1)?;
    get(conn, scope, &a.assignment_id)
}

impl RuntimeStore {
    /// Skip scheduler paging when this scope has no live unsettled reads.
    pub fn has_scheduled_tasks(
        &self,
        scope: &RouterTaskScope,
    ) -> StoreResult<bool> {
        let conn = self.lock_conn()?;
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM router_tasks t JOIN task_assignments a USING(task_id)
             WHERE t.root_session_id=?1 AND t.scope_key=?2 AND a.slot_key=?3
               AND t.state='open' AND t.goal_rev=a.goal_rev
               AND a.phase IN ('prepared','reserved','bound')
               AND (a.outcome IS NULL OR a.outcome='uncertain'))",
            params![scope.root_session_id, scope.scope_key, SCHEDULED_SLOT],
            |row| row.get(0),
        )?)
    }

    /// Limit startup repair to receipts that crossed the durable start gate.
    pub fn assignment_is_settled(&self, receipt: &str) -> StoreResult<bool> {
        let conn = self.lock_conn()?;
        Ok(conn.query_row(
          "SELECT EXISTS(SELECT 1 FROM task_assignments WHERE receipt_id=?1
           AND attempt_id IS NOT NULL AND outcome IS NOT NULL AND outcome<>'uncertain')",
          [receipt],|row|row.get(0))?)
    }

    /// Mark a revoked attempt as accounted for only after the host verifies its
    /// exact terminal submission and there are no unsettled external effects.
    /// This never grants credit to either version.
    pub fn account_superseded_attempt(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
    ) -> StoreResult<()> {
        require(a.unresolved())?;
        self.with_short_write_tx(|tx|{
            let conn=&tx.tx;
            require(get(conn,scope,&a.assignment_id)?==*a)?;
            if a.phase!=AssignmentPhase::Cancelled {
                require(a.phase==AssignmentPhase::Bound)?;
                let live=super::current(conn,scope,&a.task_id,a.goal_rev)?;
                match progress::inputs(conn,scope,&live){
                    Ok(inputs)=>require(a.inputs.as_ref()!=Some(&inputs))?,
                    Err(StoreError::RouterTaskNotFound|StoreError::RouterTaskConflict)=>{},
                    Err(err)=>return Err(err),
                }
            }
            require(conn.execute("UPDATE task_assignments SET phase='cancelled',ready=0,outcome='cancelled',row_rev=row_rev+1
                WHERE assignment_id=?1 AND row_rev=?2 AND attempt_id=?3 AND submission_id=?4",
                params![a.assignment_id.as_str(),a.row_rev,a.attempt_id,a.submission_id])?==1)?;
            require(conn.execute("UPDATE work_queue SET status='cancelled' WHERE task_id=?1 AND session_id=?2",
                params![a.receipt_id,a.work_id])?==1)
        })
    }
    pub fn reserve_assignment(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        work: &str,
        contract_rev: u64,
    ) -> StoreResult<RouterAssignment> {
        validate_key(work)?;
        require(contract_rev > 0 && a.phase == AssignmentPhase::Prepared)?;
        self.with_short_write_tx(|tx|{
            let conn=&tx.tx;
            let task=checked(conn,scope,a)?;
            available(conn,a)?;
            let snapshot=progress::inputs(conn,scope,&task)?;
            let changed=conn.execute("UPDATE task_assignments SET phase='reserved',work_id=?3,contract_rev=?4,
                inputs=?5,row_rev=row_rev+1 WHERE assignment_id=?1 AND row_rev=?2 AND phase='prepared'",
                params![a.assignment_id.as_str(),a.row_rev,work,contract_rev,snapshot])?;
            updated(conn,scope,a,changed)
        })
    }

    /// Queue and scope become visible with the binding. Publication is a separate decision.
    pub fn bind_assignment(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        item: &WorkQueueItem,
        resource: Option<&TaskScopeRecord>,
        requirements: &str,
    ) -> StoreResult<RouterAssignment> {
        require(
            a.phase == AssignmentPhase::Reserved
                && a.work_id.as_deref() == Some(item.session_id.as_str())
                && item.task_scope_id.as_ref() == resource.map(|s| &s.scope_id)
                && resource.is_none_or(|s| s.task_id == item.task_id),
        )?;
        self.with_short_write_tx(|tx|{
            recheck(&tx.tx,scope,a)?;
            available(&tx.tx,a)?;
            tx.enqueue_work(item)?;
            if let Some(record)=resource{tx.register_task_scope(record)?;}
            let changed=tx.tx.execute("UPDATE task_assignments SET phase='bound',receipt_id=?3,requirements=?4,row_rev=row_rev+1
                WHERE assignment_id=?1 AND row_rev=?2 AND phase='reserved'",params![a.assignment_id.as_str(),a.row_rev,item.task_id.as_str(),requirements])?;
            updated(&tx.tx,scope,a,changed)
        })
    }

    /// Called only after successful registration on the original router.
    pub fn publish_assignment(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
    ) -> StoreResult<RouterAssignment> {
        require(a.phase == AssignmentPhase::Bound && !a.ready)?;
        self.with_short_write_tx(|tx| {
            let conn = &tx.tx;
            recheck(conn, scope, a)?;
            available(conn, a)?;
            let changed = conn.execute(
                "UPDATE task_assignments SET ready=1,row_rev=row_rev+1
                WHERE assignment_id=?1 AND row_rev=?2 AND ready=0",
                params![a.assignment_id.as_str(), a.row_rev],
            )?;
            updated(conn, scope, a, changed)
        })
    }

    /// Shared by wakeup and take. Read failures never mean an empty queue.
    pub fn assignment_eligible(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
    ) -> StoreResult<bool> {
        match self.assignment_snapshot(|conn| eligible(conn, scope, a)) {
            Ok(()) => Ok(true),
            Err(
                StoreError::RouterTaskConflict | StoreError::RouterTaskNotFound,
            ) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Running on an arbitrary slot is never evidence of owning this attempt.
    pub fn claim_assignment(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        attempt: &AssignmentAttempt,
    ) -> StoreResult<RouterAssignment> {
        validate_key(&attempt.attempt_id)?;
        validate_key(&attempt.submission_id)?;
        require(
            a.attempt_id.as_ref() != Some(&attempt.attempt_id)
                && a.submission_id.as_ref() != Some(&attempt.submission_id),
        )?;
        self.with_short_write_tx(|tx|{
            let conn=&tx.tx;
            eligible(conn,scope,a)?;
            require(conn.execute("UPDATE work_queue SET status='running',assigned_slot=?3,updated_at_ms=?4
                WHERE task_id=?1 AND session_id=?2 AND status IN ('queued','failed')
                AND NOT EXISTS (SELECT 1 FROM work_queue WHERE status='running' AND assigned_slot=?3)",
                params![a.receipt_id,a.work_id,attempt.slot.as_u8(),attempt.now_ms])?==1)?;
            let changed=conn.execute("UPDATE task_assignments SET attempt_id=?3,submission_id=?4,outcome=NULL,row_rev=row_rev+1
                WHERE assignment_id=?1 AND row_rev=?2 AND phase='bound' AND ready=1",
                params![a.assignment_id.as_str(),a.row_rev,attempt.attempt_id,attempt.submission_id])?;
            updated(conn,scope,a,changed)
        })
    }

    /// Engine startup failed synchronously. Never clear a different attempt.
    pub fn rollback_unstarted_assignment(
        &self,
        receipt: &str,
        attempt: &str,
    ) -> StoreResult<()> {
        self.with_short_write_tx(|tx| {
            let changed = tx.tx.execute("UPDATE task_assignments SET attempt_id=NULL,submission_id=NULL,row_rev=row_rev+1
                WHERE receipt_id=?1 AND attempt_id=?2 AND outcome IS NULL AND phase='bound'",
                params![receipt,attempt])?;
            if changed == 1 {
                require(tx.tx.execute("UPDATE work_queue SET status='queued',assigned_slot=NULL WHERE task_id=?1 AND status IN ('queued','running','failed')",[receipt])? == 1)?;
            }
            Ok(())
        })
    }

    pub fn settle_assignment(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        outcome: AssignmentOutcome,
    ) -> StoreResult<RouterAssignment> {
        require(
            a.phase == AssignmentPhase::Bound && a.ready && a.unresolved(),
        )?;
        let (value, status) = match outcome {
            AssignmentOutcome::Verified => ("verified", "completed"),
            AssignmentOutcome::Missing => ("missing", "completed"),
            AssignmentOutcome::Failed => ("failed", "failed"),
            AssignmentOutcome::Cancelled => ("cancelled", "cancelled"),
            AssignmentOutcome::Uncertain => ("uncertain", "failed"),
        };
        self.with_short_write_tx(|tx|{
            let conn=&tx.tx;
            recheck(conn,scope,a)?;
            let changed=conn.execute("UPDATE task_assignments SET outcome=?5,row_rev=row_rev+1
                WHERE assignment_id=?1 AND row_rev=?2 AND attempt_id=?3 AND submission_id=?4 AND phase='bound'",
                params![a.assignment_id.as_str(),a.row_rev,a.attempt_id,a.submission_id,value])?;
            require(conn.execute("UPDATE work_queue SET status=?3 WHERE task_id=?1 AND session_id=?2",params![a.receipt_id,a.work_id,status])?==1)?;
            updated(conn,scope,a,changed)
        })
    }
}
