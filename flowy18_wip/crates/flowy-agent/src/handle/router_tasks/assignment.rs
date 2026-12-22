//! Explicit, structured delegation. Saving a plan never invokes this path.
use std::sync::Arc;

use super::{
    AgentHandle, AgentRuntime, BoardTaskId, RouterTask, StoreError,
    StoreResult, check_submission, history, lock,
};

use flowy_agent_core::WorkAccessMode;
use flowy_agent_store::{
    AssignmentDraft, AssignmentId, ContentDigest, RouterAssignment,
};

/// One responsibility declared by the authorized Router turn. The operation key
/// belongs to the decision, independent of transient transport call identities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterTaskRole {
    pub slot_key: String,
    pub required: bool,
    pub operation_key: String,
    pub brief: String,
    pub access_mode: WorkAccessMode,
    pub target_work_id: Option<String>,
    pub expected_files: Vec<String>,
}

impl RouterTaskRole {
    pub(super) fn draft(&self, grant: &str) -> StoreResult<AssignmentDraft> {
        if self.brief.trim().is_empty()
            || self
                .target_work_id
                .as_deref()
                .is_some_and(|s| s.trim().is_empty())
        {
            return Err(StoreError::InvalidRouterTask("incomplete assignment"));
        }
        let payload = serde_json::to_vec(&(
            &self.brief,
            self.access_mode,
            &self.target_work_id,
            &self.expected_files,
        ))?;
        Ok(AssignmentDraft {
            slot_key: self.slot_key.clone(),
            required: self.required,
            operation_key: self.operation_key.clone(),
            grant_id: grant.to_owned(),
            origin_id: grant.to_owned(),
            fingerprint: ContentDigest::from_bytes(&payload),
        })
    }
}

/// A reference to the precise execution. Delivery text and paths remain in the
/// original session and are subject to its ordinary disclosure checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterAssignmentAttempt {
    pub attempt_id: String,
    pub submission_id: String,
    pub revision: u32,
    pub has_terminal_outcome: bool,
    pub recorded_delivery: bool,
}

impl AgentHandle {
    /// Save all declared roles atomically. No Worker is created here.
    pub fn prepare_router_assignments(
        &self,
        root: &str,
        grant: &str,
        id: &BoardTaskId,
        goal_rev: u64,
        roles: &[RouterTaskRole],
    ) -> Result<Vec<RouterAssignment>, &'static str> {
        self.with_router_tasks(root, Some(grant), None, |db, scope, _| {
            let drafts = roles
                .iter()
                .map(|r| r.draft(grant))
                .collect::<StoreResult<Vec<_>>>()?;
            db.prepare_assignments(scope, id, goal_rev, &drafts)
                .inspect(|_| self.inner.state.router_tasks_changed())
        })
    }

    pub fn replace_router_assignment(
        &self,
        root: &str,
        grant: &str,
        row: &RouterAssignment,
        role: &RouterTaskRole,
    ) -> Result<RouterAssignment, &'static str> {
        self.with_router_tasks(root, Some(grant), None, |db, scope, _| {
            db.replace_assignment(scope, row, &role.draft(grant)?)
                .inspect(|_| self.inner.state.router_tasks_changed())
        })
    }

    pub fn revoke_router_assignment(
        &self,
        root: &str,
        row: &RouterAssignment,
    ) -> Result<RouterAssignment, &'static str> {
        self.with_router_tasks(root, None, None, |db, scope, _| {
            db.cancel_assignment(scope, row)
                .inspect(|_| self.inner.state.router_tasks_changed())
        })
    }

    /// Refresh the page's associations without changing the task paging cursor.
    pub fn router_assignments(
        &self,
        root: &str,
        tasks: &[RouterTask],
    ) -> Result<Vec<RouterAssignment>, &'static str> {
        self.with_router_tasks(root, None, None, |db, scope, _| {
            db.task_assignments(scope, tasks)
        })
    }

    /// Re-read on a background executor before applying a delayed batch.
    /// Compare the full ordered set, including IDs and independent row revisions.
    pub fn router_page_assignments(
        &self,
        snapshot: &super::ScopedRouterTaskPage,
        visible_workers: &[String],
    ) -> Result<Vec<RouterAssignment>, &'static str> {
        self.with_router_tasks(
            &snapshot.root_session_id,
            None,
            None,
            |db, scope, turn| {
                if turn != snapshot.turn_scope {
                    return Err(StoreError::RouterTaskConflict);
                }
                db.page_assignments(scope, &snapshot.page, visible_workers)
            },
        )
    }

    pub fn router_assignment_history(
        &self,
        root: &str,
        id: &AssignmentId,
    ) -> Result<Vec<RouterAssignmentAttempt>, &'static str> {
        self.with_router_tasks(root, None, None, |db, scope, _| {
            let row = db.assignment(scope, id)?;
            let engine = lock(&self.inner.engine)
                .clone()
                .ok_or(StoreError::RouterTaskNotFound)?;
            let parent =
                engine.session(root).ok_or(StoreError::RouterTaskNotFound)?;
            check_submission(
                &self.inner.state.root,
                &parent,
                &row.grant_id,
                &scope.scope_key,
            )
            .map_err(|_| StoreError::RouterTaskNotFound)?;
            let work = row
                .work_id
                .as_deref()
                .ok_or(StoreError::RouterTaskNotFound)?;
            let worker =
                engine.session(work).ok_or(StoreError::RouterTaskNotFound)?;
            let items = history::assignment_history(scope, &row, &worker)?;
            Ok(items
                .into_iter()
                .map(|e| RouterAssignmentAttempt {
                    attempt_id: e.attempt_id.into(),
                    submission_id: e.submission_id.into(),
                    revision: e.revision,
                    has_terminal_outcome: e.outcome.is_some(),
                    recorded_delivery: e.delivery.is_some(),
                })
                .collect())
        })
    }

    /// Consume one explicit grant. Replaying a completed decision only observes it.
    pub fn dispatch_router_assignment(
        &self,
        root: &str,
        grant: &str,
        id: &AssignmentId,
        role: &RouterTaskRole,
    ) -> Result<RouterAssignment, &'static str> {
        self.inner.dispatch_router_assignment(root, grant, id, role)
    }
}

impl AgentRuntime {
    pub(super) fn dispatch_router_assignment(
        self: &Arc<Self>,
        root: &str,
        grant: &str,
        id: &AssignmentId,
        role: &RouterTaskRole,
    ) -> Result<RouterAssignment, &'static str> {
        let (scope, turn_scope, row) = self.with_router_tasks(
            root,
            Some(grant),
            None,
            |db, scope, turn| {
                let row = db.assignment(scope, id)?;
                db.check_assignment_request(scope, &row, &role.draft(grant)?)?;
                Ok((scope.clone(), turn, row))
            },
        )?;
        if row.ready
            || matches!(
                row.phase,
                flowy_agent_store::AssignmentPhase::Superseded
                    | flowy_agent_store::AssignmentPhase::Cancelled
            )
        {
            return Ok(row);
        }
        let request = crate::handle::router::DispatchWorkRequest {
            brief: role.brief.clone(),
            requested_mode: Some(role.access_mode),
            target_work_id: role.target_work_id.clone(),
            expected_files: role.expected_files.clone(),
            caller_submission_id: Some(grant.to_owned()),
            request_id: Some(id.to_string()),
            explicit_dispatch_turn_scope: Some(turn_scope),
            ..Default::default()
        };
        self.dispatch_plan_role(root, request, scope, row)?;
        self.with_router_tasks(root, Some(grant), None, |db, scope, _| {
            db.assignment(scope, id)
        })
    }
}
