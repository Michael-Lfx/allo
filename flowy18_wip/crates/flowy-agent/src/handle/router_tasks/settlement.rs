//! Join a Worker submission to its original authorization. Results from another
//! revision or a later job on this Worker are never evidence for this slot.
use super::{
    PlannedDispatch, RouterTaskScope, STORAGE_FAILED, UNAVAILABLE,
    check_submission, history, space_state, turn_context_scope_key,
};
use crate::handle::HostState;
use flowy_agent_core::{AcceptanceQueue, AcceptedMessage, Engine};
use flowy_agent_store::{AssignmentId, AssignmentOutcome, AssignmentPhase};

impl PlannedDispatch {
    pub(super) fn from_receipt(
        state: &HostState,
        engine: &Engine,
        receipt: &AcceptedMessage,
    ) -> Result<Self, &'static str> {
        let root = receipt.router_session_id.as_deref().ok_or(UNAVAILABLE)?;
        let grant = receipt.origin_message_id.as_deref().ok_or(UNAVAILABLE)?;
        let id = AssignmentId::new(
            receipt.assignment_id.as_deref().ok_or(UNAVAILABLE)?,
        )
        .map_err(|_| UNAVAILABLE)?;
        let parent = engine.session(root).ok_or(UNAVAILABLE)?;
        let turn = space_state::recover_card_resume_turn_scope(
            &state.root,
            &parent,
            Some(grant),
        )?
        .ok_or(UNAVAILABLE)?;

        let scope = RouterTaskScope {
            root_session_id: root.into(),
            scope_key: turn_context_scope_key(&turn).ok_or(UNAVAILABLE)?,
        };
        let db = state.work_pool.runtime_store()?;
        let row = db.assignment(&scope, &id).map_err(|_| STORAGE_FAILED)?;
        if row.receipt_id.as_ref() != Some(&receipt.id)
            || row.work_id != receipt.session_hint
            || row.contract_rev != receipt.expected_task_version.map(u64::from)
            || row.origin_id != grant
            || row.grant_id != grant
            || receipt
                .dispatch_identity
                .as_deref()
                .and_then(|s| s.strip_prefix("req:"))
                != Some(id.as_str())
        {
            return Err(UNAVAILABLE);
        }
        let plan = Self { scope, row };
        plan.check_origin(state, &parent)?;
        Ok(plan)
    }

    pub(in crate::handle) fn check_inputs(
        &self,
        state: &HostState,
        engine: &Engine,
    ) -> Result<(), &'static str> {
        let db = state.work_pool.runtime_store()?;
        let inputs = db
            .assignment_predecessors(&self.scope, &self.row)
            .map_err(|_| UNAVAILABLE)?;
        for input in inputs {
            let worker = engine
                .session(input.work_id.as_deref().ok_or(UNAVAILABLE)?)
                .ok_or(UNAVAILABLE)?;
            let parent = engine
                .session(&self.scope.root_session_id)
                .ok_or(UNAVAILABLE)?;
            check_submission(
                &state.root,
                &parent,
                &input.grant_id,
                &self.scope.scope_key,
            )?;
            let files: Vec<flowy_agent_core::RequiredDeliverable> =
                serde_json::from_str(
                    input.requirements.as_deref().ok_or(UNAVAILABLE)?,
                )
                .map_err(|_| STORAGE_FAILED)?;
            if history::evidence(
                state.artifact_store.get().ok_or(STORAGE_FAILED)?,
                &self.scope,
                &input,
                worker,
                &files,
            )? != AssignmentOutcome::Verified
            {
                return Err(UNAVAILABLE);
            }
        }
        Ok(())
    }

    fn matches_attempt(
        &self,
        receipt: &AcceptedMessage,
        worker: &str,
        sub: &str,
    ) -> bool {
        let a = &self.row;
        a.attempt_id.is_some()
            && a.attempt_id == receipt.last_attempt_id
            && a.submission_id.as_deref() == Some(sub)
            && receipt.submission_id == a.submission_id
            && a.work_id.as_deref() == Some(worker)
            && receipt.target_session_id == a.work_id
            && receipt.pending_effects.is_empty()
            && !receipt.needs_verification
    }
}

/// Guard new commits and delayed announcements alike. A missing journal entry
/// can still support history, but must never authorize a fresh publication.
pub(in crate::handle) fn may_publish(
    state: &HostState,
    engine: &Engine,
    receipt: &AcceptedMessage,
    worker: &str,
    sub: &str,
    recovered: bool,
) -> bool {
    if !receipt.is_assignment() {
        return true;
    }
    if receipt.cancelled
        || receipt.quarantined
        || receipt.needs_verification
        || receipt.dead
    {
        return false;
    }
    if !recovered
        && receipt
            .lease
            .as_ref()
            .is_some_and(|l| l.expires_at_ms <= crate::handle::now_ms())
    {
        return false;
    }
    let Ok(plan) = PlannedDispatch::from_receipt(state, engine, receipt) else {
        return false;
    };
    if plan.row.phase != AssignmentPhase::Bound
        || !plan.row.ready
        || !plan.matches_attempt(receipt, worker, sub)
        || plan.check_inputs(state, engine).is_err()
    {
        return false;
    }
    let Some(current) = engine.session(worker) else {
        return false;
    };
    history::assignment_history(&plan.scope, &plan.row, &current).is_ok_and(
        |items| {
            items
                .iter()
                .any(|e| e.submission_id == sub && e.outcome.is_some())
        },
    )
}

/// A crash after journal settlement but before the SQLite update is repaired
/// using this same join on reopen. Never turn an error into retry permission.
pub(in crate::handle) fn settle(
    state: &HostState,
    engine: &Engine,
    receipt: &AcceptedMessage,
) -> Result<(), &'static str> {
    if receipt.is_assignment()
        && receipt.cancelled
        && !receipt.assignment_acknowledged
    {
        // The journal binds a submission before the SQL start gate opens.
        let plan = PlannedDispatch::from_receipt(state, engine, receipt)?;
        if plan.row.attempt_id.is_none() {
            state
                .work_pool
                .runtime_store()?
                .cancel_assignment(&plan.scope, &plan.row)
                .map_err(|_| STORAGE_FAILED)?;
            state.router_tasks_changed();
            AcceptanceQueue::new(state.root.clone())
                .acknowledge_assignment(receipt)
                .map_err(|_| STORAGE_FAILED)?;
            return Ok(());
        }
    }
    if !receipt.is_assignment()
        || receipt.assignment_acknowledged
        || receipt.lease.is_some()
        || receipt.submission_id.is_none()
    {
        return Ok(());
    }
    let db = state.work_pool.runtime_store()?;
    let queue = AcceptanceQueue::new(state.root.clone());
    let acknowledge = || {
        if receipt.completed_at_ms.is_some() || receipt.cancelled {
            queue
                .acknowledge_assignment(receipt)
                .map_err(|_| STORAGE_FAILED)?;
        }
        Ok(())
    };
    if db
        .assignment_is_settled(&receipt.id)
        .map_err(|_| STORAGE_FAILED)?
    {
        return acknowledge();
    }
    let checked = queue
        .find_assignment(receipt.assignment_id.as_deref().ok_or(UNAVAILABLE)?)
        .map_err(|_| STORAGE_FAILED)?;
    if checked.as_ref() != Some(receipt) {
        return Err(UNAVAILABLE);
    }
    let plan = PlannedDispatch::from_receipt(state, engine, receipt)?;
    let row = &plan.row;
    if row.attempt_id.is_none()
        || row
            .outcome
            .is_some_and(|o| o != AssignmentOutcome::Uncertain)
    {
        return Ok(());
    }
    let sub = receipt.submission_id.as_deref().ok_or(UNAVAILABLE)?;
    let work = receipt.target_session_id.as_deref().ok_or(UNAVAILABLE)?;
    if !plan.matches_attempt(receipt, work, sub) || receipt.quarantined {
        return Ok(());
    }
    let worker = engine.session(work).ok_or(UNAVAILABLE)?;
    let store = state.artifact_store.get().ok_or(STORAGE_FAILED)?;
    let outcome = history::evidence(
        store,
        &plan.scope,
        row,
        worker,
        &receipt.expected_deliverables,
    )?;
    if row.phase == AssignmentPhase::Cancelled
        || plan.check_inputs(state, engine).is_err()
    {
        db.account_superseded_attempt(&plan.scope, row)
            .map_err(|_| UNAVAILABLE)?;
        state.router_tasks_changed();
        return acknowledge();
    }
    if outcome == AssignmentOutcome::Verified
        && receipt.completed_at_ms.is_none()
    {
        return Ok(());
    }
    let outcome = if receipt.cancelled {
        AssignmentOutcome::Cancelled
    } else {
        outcome
    };
    db.settle_assignment(&plan.scope, row, outcome)
        .map_err(|_| STORAGE_FAILED)?;
    state.router_tasks_changed();
    if outcome == AssignmentOutcome::Uncertain {
        return Ok(());
    }
    acknowledge()
}

/// Match an optional announcement to the original submission, even if the
/// worker has since accepted a different task. Ordinary events are unchanged.
pub(in crate::handle) fn current_update(
    state: &HostState,
    engine: &Engine,
    worker: &str,
    sub: Option<&str>,
    key: Option<&str>,
) -> bool {
    let id = key
        .and_then(|k| k.strip_prefix("receipt:"))
        .filter(|id| id.starts_with("assignment-accepted-"))
        .map(str::to_owned)
        .or_else(|| {
            let sub = sub?;
            engine
                .with_session(worker, |w| {
                    w.submission_attributions
                        .get(sub)
                        .and_then(|a| a.receipt_id.clone())
                })
                .flatten()
        });
    let Some(id) = id.filter(|id| id.starts_with("assignment-accepted-"))
    else {
        return true;
    };
    let Some(sub) = sub else { return false };
    let Ok(Some(receipt)) = AcceptanceQueue::new(state.root.clone()).get(&id)
    else {
        return false;
    };
    receipt.completed_at_ms.is_some()
        && may_publish(state, engine, &receipt, worker, sub, false)
}
