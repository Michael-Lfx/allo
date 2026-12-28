//! A fresh reservation may append once. Recovery only observes the original
//! acceptance and can finish its exact binding and registration.
use super::{
    RouterTaskScope, STORAGE_FAILED, SessionRecord, SessionRole, UNAVAILABLE,
    check_submission, lock, space_state, validate_turn_scope,
};
use crate::handle::{AgentRuntime, router::DispatchWorkResult};
use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, DispatchOrigin, DispatchRecord, Engine,
    PromptSubmission, SubmissionAttribution,
};
use flowy_agent_store::{AssignmentPhase, RouterAssignment};
use std::sync::Arc;

pub(in crate::handle) struct PlannedDispatch {
    pub scope: RouterTaskScope,
    pub row: RouterAssignment,
}

impl PlannedDispatch {
    pub(in crate::handle) fn worker_in_scope(
        scope: &RouterTaskScope,
        worker: &SessionRecord,
    ) -> bool {
        worker.role == SessionRole::Worker
            && !worker.archived
            && worker.root_session_id.as_ref() == Some(&scope.root_session_id)
            && space_state::canonical_context_scope_key(
                &worker.origin,
                worker.workspace.as_ref().map(|ws| ws.root.as_path()),
            )
            .as_ref()
                == Some(&scope.scope_key)
    }

    pub(in crate::handle) fn validate(
        &self,
        runtime: &AgentRuntime,
        parent: &SessionRecord,
    ) -> Result<(), &'static str> {
        let state = &runtime.state;
        self.check_origin(state, parent)?;
        let db = state.work_pool.runtime_store()?;
        if db
            .assignment(&self.scope, &self.row.assignment_id)
            .map_err(|_| STORAGE_FAILED)?
            != self.row
        {
            return Err(UNAVAILABLE);
        }
        db.assignment_goal(&self.scope, &self.row.task_id, self.row.goal_rev)
            .map_err(|_| UNAVAILABLE)?;
        Ok(())
    }
    pub(super) fn check_origin(
        &self,
        state: &crate::handle::HostState,
        parent: &SessionRecord,
    ) -> Result<(), &'static str> {
        let root = &self.scope.root_session_id;
        if &parent.id != root
            || parent.archived
            || parent.root_session_id.is_some()
            || parent.role != SessionRole::Router
            || !space_state::active_router_exists_on_disk(&state.root, root)
            || state.artifact_store.get().is_none_or(|s| {
                s.has_active_deletion_plan(root)
                    || s.source_deleted(root).unwrap_or(true)
            })
        {
            return Err(UNAVAILABLE);
        }
        check_submission(
            &state.root,
            parent,
            &self.row.grant_id,
            &self.scope.scope_key,
        )?;
        let scope = space_state::recover_card_resume_turn_scope(
            &state.root,
            parent,
            Some(&self.row.grant_id),
        )?
        .ok_or(UNAVAILABLE)?;
        validate_turn_scope(&scope).map_err(|_| UNAVAILABLE)?;

        Ok(())
    }

    pub(in crate::handle) fn reserve(
        &mut self,
        runtime: &AgentRuntime,
        worker: &str,
        rev: u32,
    ) -> Result<(), &'static str> {
        self.row = runtime
            .state
            .work_pool
            .runtime_store()?
            .reserve_assignment(&self.scope, &self.row, worker, u64::from(rev))
            .map_err(|_| "ASSIGNMENT_CONFLICT")?;
        runtime.state.router_tasks_changed();
        Ok(())
    }

    pub(in crate::handle) fn accept(
        &self,
        queue: &AcceptanceQueue,
        worker: &str,
        prompt: PromptSubmission,
        origin: DispatchOrigin,
        now: u64,
    ) -> std::io::Result<AcceptedMessage> {
        queue.accept_assignment(
            self.row.assignment_id.as_str(),
            worker,
            prompt,
            origin,
            now,
        )
    }

    pub(in crate::handle) fn bind(
        &mut self,
        runtime: &AgentRuntime,
        receipt: &AcceptedMessage,
        workspace: Option<&std::path::Path>,
        payload: String,
    ) -> Result<(), &'static str> {
        self.row = runtime
            .state
            .work_pool
            .bind_assignment(
                &self.scope,
                &self.row,
                &receipt.id,
                workspace,
                payload,
                &serde_json::to_string(&receipt.expected_deliverables)
                    .map_err(|_| STORAGE_FAILED)?,
            )
            .map_err(|e| {
                if matches!(e, flowy_agent_store::StoreError::QueueFull { .. })
                {
                    "WORK_QUEUE_FULL"
                } else {
                    "STORAGE_ERROR"
                }
            })?;
        runtime.state.router_tasks_changed();
        Ok(())
    }

    pub(in crate::handle) fn publish(
        &self,
        runtime: &AgentRuntime,
    ) -> Result<(), &'static str> {
        runtime
            .state
            .work_pool
            .runtime_store()?
            .publish_assignment(&self.scope, &self.row)
            .map_err(|_| "ASSIGNMENT_CONFLICT")?;
        runtime.state.router_tasks_changed();
        Ok(())
    }

    pub(in crate::handle) fn recover(
        &mut self,
        runtime: &Arc<AgentRuntime>,
        engine: &Engine,
        queue: &AcceptanceQueue,
        fingerprint: &str,
        tracks_goal: bool,
    ) -> Result<DispatchWorkResult, &'static str> {
        let state = &runtime.state;
        let root = &self.scope.root_session_id;
        let key = self.row.assignment_id.to_string();
        let receipt = queue
            .find_assignment(&key)
            .map_err(|_| STORAGE_FAILED)?
            .ok_or("ASSIGNMENT_RECONCILIATION_REQUIRED")?;
        let worker = self.row.work_id.clone().ok_or(UNAVAILABLE)?;
        let record = engine.session(&worker).ok_or(UNAVAILABLE)?;
        let mode = record.access_mode;
        if receipt.session_hint.as_ref() != Some(&worker)
            || !Self::worker_in_scope(&self.scope, &record)
            || receipt.router_session_id.as_ref() != Some(root)
            || receipt.origin_message_id.as_ref() != Some(&self.row.origin_id)
            || receipt.dispatch_fingerprint.as_deref() != Some(fingerprint)
            || receipt.expected_task_version.map(u64::from)
                != self.row.contract_rev
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.attempts != 0
            || receipt.completed_at_ms.is_some()
            || receipt.needs_verification
        {
            return Err("ASSIGNMENT_RECONCILIATION_REQUIRED");
        }
        runtime.validate_session_workspace_by_record(&worker, &record)?;
        if self.row.phase == AssignmentPhase::Reserved {
            let workspace = lock(&state.live)
                .get(&worker)
                .ok_or(UNAVAILABLE)?
                .session_workspace
                .as_ref()
                .map(|s| s.root.clone());
            let payload=serde_json::json!({"kind":"dispatch_work","router_id":root,"worker_id":worker,"access_mode":mode}).to_string();
            self.bind(runtime, &receipt, workspace.as_deref(), payload)?;
        }
        if self.row.receipt_id.as_ref() != Some(&receipt.id)
            || self.row.phase != AssignmentPhase::Bound
        {
            return Err("ASSIGNMENT_CONFLICT");
        }
        let root = &self.scope.root_session_id;
        let index = DispatchRecord {
            request_id: key.clone(),
            fingerprint: fingerprint.into(),
            worker_id: worker.clone(),
            receipt_id: receipt.id.clone(),
            origin_message_id: receipt.origin_message_id.clone(),
            dispatch_identity: receipt.dispatch_identity.clone(),
            created_at_ms: receipt.created_at_ms,
        };
        if let Some(saved) = engine
            .session(root)
            .ok_or(UNAVAILABLE)?
            .dispatch_requests
            .get(&key)
        {
            if saved.receipt_id != receipt.id
                || saved.worker_id != worker
                || saved.fingerprint != fingerprint
            {
                return Err("IDEMPOTENCY_CONFLICT");
            }
        } else {
            engine
                .record_dispatch_request(root, index)
                .map_err(|_| STORAGE_FAILED)?;
        }
        if tracks_goal {
            runtime.reconcile_dispatch_steps(engine, root, queue, true)?;
        }
        engine
            .record_worker_receipt_attribution(
                &worker,
                &receipt.id,
                SubmissionAttribution {
                    router_session_id: Some(root.clone()),
                    origin_message_id: receipt.origin_message_id,
                    dispatch_identity: receipt.dispatch_identity,
                    receipt_id: Some(receipt.id.clone()),
                    attempt_id: None,
                },
            )
            .map_err(|_| STORAGE_FAILED)?;
        self.publish(runtime)?;
        runtime.kick_autonomous_drain();
        Ok(DispatchWorkResult {
            work_id: worker,
            receipt_id: receipt.id,
            status: "queued".into(),
            access_mode: mode,
            deduplicated: true,
        })
    }
}

impl AgentRuntime {
    /// One last check under the existing dispatch lock, with the actual slot
    /// and directory lease in hand. No SQL transaction spans a journal read.
    pub(in crate::handle) fn activate_plan_claim(
        &self,
        claim: &crate::handle::AcceptedClaim,
        slot: Option<&mut crate::handle::work::WorkSlotLease>,
        worker: &str,
        revision: Option<u32>,
    ) -> Result<(), &'static str> {
        let queue = AcceptanceQueue::new(self.state.root.clone());
        let receipt = queue
            .get(&claim.receipt_id)
            .map_err(|_| STORAGE_FAILED)?
            .ok_or(UNAVAILABLE)?;
        if !receipt.is_assignment() {
            return Ok(());
        }
        let plan = self.receipt_plan(&receipt)?;
        let exact = queue
            .find_assignment(plan.row.assignment_id.as_str())
            .map_err(|_| STORAGE_FAILED)?
            .ok_or(UNAVAILABLE)?;
        if exact != receipt
            || receipt.dead
            || receipt.cancelled
            || receipt.quarantined
            || receipt.needs_verification
            || receipt.completed_at_ms.is_some()
            || !receipt.pending_effects.is_empty()
            || receipt.target_session_id.as_deref() != Some(worker)
            || receipt.submission_id.as_ref() != Some(&claim.submission_id)
            || receipt.expected_task_version != revision
            || receipt.lease.as_ref().is_none_or(|l| {
                l.attempt_id != claim.attempt_id
                    || l.expires_at_ms <= crate::handle::now_ms()
            })
        {
            return Err("notice.target_changed_reselect");
        }
        let engine = lock(&self.engine).clone().ok_or(STORAGE_FAILED)?;
        let record = engine.session(worker).ok_or(UNAVAILABLE)?;
        if !PlannedDispatch::worker_in_scope(&plan.scope, &record) {
            return Err(UNAVAILABLE);
        }
        crate::handle::queue::ensure_work_effects_settled(
            &self.state.root,
            worker,
        )?;
        plan.check_inputs(&self.state, &engine)?;
        slot.ok_or("notice.agent_busy")?.activate_assignment(
            &plan.scope,
            &plan.row,
            &claim.attempt_id,
            &claim.submission_id,
        )?;
        self.state.router_tasks_changed();
        Ok(())
    }
    pub(in crate::handle) fn receipt_plan(
        &self,
        receipt: &AcceptedMessage,
    ) -> Result<PlannedDispatch, &'static str> {
        let engine = lock(&self.engine).clone().ok_or(STORAGE_FAILED)?;
        PlannedDispatch::from_receipt(&self.state, &engine, receipt)
    }

    pub(in crate::handle) fn receipt_ready_for_assignment(
        &self,
        receipt: &AcceptedMessage,
    ) -> bool {
        if !self.can_execute_target(
            receipt
                .target_session_id
                .as_deref()
                .or(receipt.session_hint.as_deref()),
        ) {
            return false;
        }
        if !receipt.is_assignment() {
            return true;
        }
        if receipt.needs_verification || !receipt.pending_effects.is_empty() {
            return false;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return false;
        };
        PlannedDispatch::from_receipt(&self.state, &engine, receipt).is_ok_and(
            |plan| {
                if !receipt
                    .session_hint
                    .as_deref()
                    .and_then(|id| engine.session(id))
                    .is_some_and(|worker| {
                        PlannedDispatch::worker_in_scope(&plan.scope, &worker)
                    })
                {
                    return false;
                }
                let eligible = match self.state.work_pool.runtime_store() {
                    Ok(store) => match store.assignment_eligible(
                        &plan.scope,
                        &plan.row,
                    ) {
                        Ok(flag) => flag,
                        Err(err) => {
                            tracing::error!(
                                target: "flowy.storage",
                                assignment_id = %plan.row.assignment_id,
                                error = %err,
                                "failed to evaluate assignment eligibility"
                            );
                            self.state.report_storage_error();
                            false
                        }
                    },
                    Err(err) => {
                        tracing::error!(
                            target: "flowy.storage",
                            assignment_id = %plan.row.assignment_id,
                            error = err,
                            "runtime store unavailable while checking assignment eligibility"
                        );
                        self.state.report_storage_error();
                        false
                    }
                };
                eligible && plan.check_inputs(&self.state, &engine).is_ok()
            },
        )
    }
}
