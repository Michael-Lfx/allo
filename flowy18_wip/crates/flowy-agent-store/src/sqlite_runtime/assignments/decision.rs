//! Atomic slot declarations and explicit replacement chains.
use super::{
    AssignmentDraft, AssignmentId, AssignmentOutcome, AssignmentPhase,
    BoardTaskId, Connection, ContentDigest, OptionalExtension,
    RouterAssignment, RouterTaskScope, RuntimeStore, SELECT, StoreResult,
    checked, current, get, params, read, require, validate_key,
};

fn identity(
    scope: &RouterTaskScope,
    task: &BoardTaskId,
    rev: u64,
    d: &AssignmentDraft,
    previous: Option<&AssignmentId>,
) -> StoreResult<(String, String)> {
    for key in [&d.slot_key, &d.operation_key, &d.grant_id, &d.origin_id] {
        validate_key(key)?;
    }
    let op = serde_json::to_vec(&(
        &scope.root_session_id,
        &scope.scope_key,
        &d.operation_key,
    ))?;
    let request = serde_json::to_vec(&(
        task,
        rev,
        &d.slot_key,
        d.required,
        &d.grant_id,
        &d.origin_id,
        d.fingerprint.to_hex(),
        previous,
    ))?;
    Ok((
        ContentDigest::from_bytes(&op).to_hex(),
        ContentDigest::from_bytes(&request).to_hex(),
    ))
}

pub(in crate::sqlite_runtime) fn insert(
    conn: &Connection,
    scope: &RouterTaskScope,
    task: &BoardTaskId,
    rev: u64,
    d: &AssignmentDraft,
    previous: Option<&AssignmentId>,
) -> StoreResult<RouterAssignment> {
    let (op, request) = identity(scope, task, rev, d, previous)?;
    let id = AssignmentId::generate();
    let count=conn.execute("INSERT INTO task_assignments(assignment_id,task_id,goal_rev,slot_key,required,
        operation_key,grant_id,origin_id,request_digest,replaces_id)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT DO NOTHING",
        params![id.as_str(),task.as_str(),rev,d.slot_key,d.required,op,d.grant_id,d.origin_id,request,previous.map(AssignmentId::as_str)])?;
    require(count == 1)?;
    get(conn, scope, &id)
}

fn stop(
    conn: &Connection,
    a: &RouterAssignment,
    phase: &str,
) -> StoreResult<()> {
    require(a.phase != AssignmentPhase::Superseded && !a.unresolved())?;
    require(
        conn.execute(
            "UPDATE task_assignments SET phase=?1,ready=0,row_rev=row_rev+1
        WHERE assignment_id=?2 AND row_rev=?3",
            params![phase, a.assignment_id.as_str(), a.row_rev],
        )? == 1,
    )?;
    if let Some(id) = &a.receipt_id {
        conn.execute("UPDATE unified_intake SET status='cancelled' WHERE receipt_id=?1 AND status IN ('prepared','queued')",[id])?;
    }
    Ok(())
}

impl RouterAssignment {
    pub(super) const fn unresolved(&self) -> bool {
        self.attempt_id.is_some()
            && matches!(self.outcome, None | Some(AssignmentOutcome::Uncertain))
    }
}

impl RuntimeStore {
    /// Reconstruct the decision digest from the explicit request, never the current Worker title.
    pub fn check_assignment_request(
        &self,
        scope: &RouterTaskScope,
        row: &RouterAssignment,
        draft: &AssignmentDraft,
    ) -> StoreResult<()> {
        let (op, digest) = identity(
            scope,
            &row.task_id,
            row.goal_rev,
            draft,
            row.replaces_id.as_ref(),
        )?;
        require(op == row.operation_key && digest == row.request_digest)?;
        self.assignment_snapshot(|conn| checked(conn, scope, row).map(|_| ()))
    }
    /// Declare the whole denominator once. A retransmission observes the original decision.
    pub fn prepare_assignments(
        &self,
        scope: &RouterTaskScope,
        id: &BoardTaskId,
        goal_rev: u64,
        roles: &[AssignmentDraft],
    ) -> StoreResult<Vec<RouterAssignment>> {
        require(!roles.is_empty())?;
        let mut roles = roles.iter().collect::<Vec<_>>();
        roles.sort_unstable_by_key(|d| &d.slot_key);
        require(roles.windows(2).all(|p| p[0].slot_key != p[1].slot_key))?;
        self.with_short_write_tx(|tx|{
            let conn=&tx.tx;
            current(conn,scope,id,goal_rev)?;
            let prior={
                let mut stmt=conn.prepare(&format!("{SELECT} AND a.task_id=?3 AND a.goal_rev=?4 AND a.replaces_id IS NULL ORDER BY a.slot_key"))?;
                let mut rows=stmt.query(params![scope.root_session_id,scope.scope_key,id.as_str(),goal_rev])?;
                let mut all=Vec::new();
                while let Some(row)=rows.next()? {all.push(read(row)?);}
                all
            };
            if !prior.is_empty(){
                require(prior.len()==roles.len())?;
                for (row,role) in prior.iter().zip(roles){
                    let (op,request)=identity(scope,id,goal_rev,role,None)?;
                    require(row.operation_key==op && row.request_digest==request)?;
                }
                return Ok(prior);
            }
            roles.into_iter().map(|role|insert(conn,scope,id,goal_rev,role,None)).collect()
        })
    }

    /// Revoke an unstarted or accounted-for member without dropping its role.
    pub fn cancel_assignment(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
    ) -> StoreResult<RouterAssignment> {
        self.with_short_write_tx(|tx| {
            checked(&tx.tx, scope, a)?;
            if a.phase != AssignmentPhase::Cancelled {
                stop(&tx.tx, a, "cancelled")?;
            }
            get(&tx.tx, scope, &a.assignment_id)
        })
    }

    /// A new receipt is a new decision. Retain the old row for provenance.
    pub fn replace_assignment(
        &self,
        scope: &RouterTaskScope,
        a: &RouterAssignment,
        d: &AssignmentDraft,
    ) -> StoreResult<RouterAssignment> {
        self.with_short_write_tx(|tx| {
            let conn = &tx.tx;
            current(conn, scope, &a.task_id, a.goal_rev)?;
            require(d.required == a.required && d.slot_key == a.slot_key)?;
            let previous = Some(&a.assignment_id);
            let (op, request) =
                identity(scope, &a.task_id, a.goal_rev, d, previous)?;
            if let Some(row) = conn
                .query_row(
                    &format!("{SELECT} AND a.operation_key=?3"),
                    params![scope.root_session_id, scope.scope_key, op],
                    |row| Ok(read(row)),
                )
                .optional()?
            {
                let found = row?;
                require(found.request_digest == request)?;
                return Ok(found);
            }
            checked(conn, scope, a)?;
            stop(conn, a, "superseded")?;
            insert(conn, scope, &a.task_id, a.goal_rev, d, previous)
        })
    }
}
