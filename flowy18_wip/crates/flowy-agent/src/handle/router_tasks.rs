//! Structured plans are local data. No submission, queue or execution path
//! runs while saving, revising or paging a plan.

use std::sync::atomic::Ordering;

use flowy_agent_core::TurnScope;
use flowy_agent_store::{
    BoardTaskId, RouterTask, RouterTaskChange, RouterTaskCursor,
    RouterTaskDraft, RouterTaskPage, RouterTaskScope, RuntimeStore, StoreError,
    StoreResult,
};

use super::{
    AgentHandle, AgentRuntime, MessageSource, Role, SessionOrigin,
    SessionRecord, SessionRole, lock, router::space_state,
    sessions::validate_turn_scope,
};
use crate::turn_context_scope_key;

mod assignment;
mod history;
mod planned_dispatch;
mod scheduler;
impl PlannedDispatch {
    pub(in crate::handle) fn scheduled_read(&self) -> bool {
        self.row.slot_key == scheduler::SLOT
    }
}
pub(super) mod settlement;
pub use assignment::{RouterAssignmentAttempt, RouterTaskRole};
pub(super) use planned_dispatch::PlannedDispatch;

#[cfg(test)]
mod tests;

const UNAVAILABLE: &str = "project.folder_unavailable";
const STORAGE_FAILED: &str = "notice.session_storage_failed";

/// Snapshot for projection outside the render loop.
///
/// Retain the original request's router ID with the returned scope and revision.
/// Check all three before publication. Never relabel a delayed page with a
/// newly focused router, even if both scopes and revisions are equal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedRouterTaskPage {
    pub root_session_id: String,
    pub turn_scope: TurnScope,
    pub page: RouterTaskPage,
}

/// Scoped publication evidence; never log the bodies.
#[derive(PartialEq, Eq)]
pub struct RouterTaskEvidence {
    pub results: Vec<crate::QuestionResultRecord>,
    pub attributions:
        std::collections::BTreeMap<String, crate::SubmissionAttribution>,
}

impl std::fmt::Debug for RouterTaskEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouterTaskEvidence")
            .field("result_count", &self.results.len())
            .finish_non_exhaustive()
    }
}

impl AgentHandle {
    #[must_use]
    pub fn router_task_revision(&self) -> u64 {
        self.inner
            .state
            .router_task_revision
            .load(Ordering::Acquire)
    }

    pub fn router_task_evidence(
        &self,
        page: &ScopedRouterTaskPage,
        rows: &[crate::RouterAssignment],
    ) -> Result<RouterTaskEvidence, &'static str> {
        let root = &page.root_session_id;
        let mut evidence =
            self.with_router_tasks(root, None, None, |db, scope, turn| {
                if turn != page.turn_scope
                    || db.page_assignments(scope, &page.page, &[])? != rows
                {
                    return Err(StoreError::RouterTaskConflict);
                }
                let engine = lock(&self.inner.engine)
                    .clone()
                    .ok_or(StoreError::RouterTaskNotFound)?;
                let parent = engine
                    .session(root)
                    .ok_or(StoreError::RouterTaskNotFound)?;
                let grants = rows
                    .iter()
                    .filter(|row| {
                        row.ready && row.phase == crate::AssignmentPhase::Bound
                    })
                    .map(|row| row.grant_id.as_str())
                    .collect::<std::collections::HashSet<_>>();
                for grant in grants {
                    check_submission(
                        &self.inner.state.root,
                        &parent,
                        grant,
                        &scope.scope_key,
                    )
                    .map_err(|_| StoreError::RouterTaskNotFound)?;
                }
                let receipts = rows
                    .iter()
                    .filter(|row| {
                        row.ready && row.phase == crate::AssignmentPhase::Bound
                    })
                    .filter_map(|row| row.receipt_id.as_deref())
                    .collect::<std::collections::HashSet<_>>();
                let results = parent
                    .question_results
                    .iter()
                    .filter(|r| {
                        r.receipt_id
                            .as_deref()
                            .is_some_and(|id| receipts.contains(id))
                    })
                    .filter(|r| {
                        if r.artifact_ids.is_empty() {
                            return true;
                        }
                        let Some(row) = rows.iter().find(|row| {
                            row.receipt_id == r.receipt_id
                                && row.work_id.as_ref() == Some(&r.worker_id)
                                && row.attempt_id == r.attempt_id
                                && row.submission_id == r.submission_id
                                && row.outcome
                                    == Some(crate::AssignmentOutcome::Verified)
                        }) else {
                            return false;
                        };
                        let Some(worker) = engine.session(&r.worker_id) else {
                            return false;
                        };
                        history::matches_delivery(scope, row, &worker, r)
                    })
                    .cloned()
                    .collect();
                let origins = rows
                    .iter()
                    .map(|r| r.origin_id.as_str())
                    .collect::<std::collections::HashSet<_>>();
                let attributions = parent
                    .submission_attributions
                    .iter()
                    .filter(|(_, a)| {
                        a.origin_message_id
                            .as_deref()
                            .is_some_and(|id| origins.contains(id))
                    })
                    .map(|(id, a)| (id.clone(), a.clone()))
                    .collect();
                Ok(RouterTaskEvidence {
                    results,
                    attributions,
                })
            })?;
        // Manifest I/O must not hold the dispatch lock. Resolve only the files
        // named by a matching result and the exact submission's delivery.
        let wanted = evidence
            .results
            .iter()
            .flat_map(|r| r.artifact_ids.iter().cloned())
            .collect::<std::collections::BTreeSet<_>>();
        if !wanted.is_empty() {
            let (_, records) = self
                .artifact_store()?
                .snapshot_committed_records_for(Some(&wanted))
                .map_err(|_| STORAGE_FAILED)?;
            for result in &mut evidence.results {
                if result.artifact_ids.is_empty() {
                    continue;
                }
                result.artifact_ids.retain(|id| {
                    records.get(id).is_some_and(|record| {
                        let receipt = &record.manifest.receipt;
                        receipt.artifact_id == *id
                            && receipt.session_id == result.worker_id
                            && Some(&receipt.submission_id)
                                == result.submission_id.as_ref()
                            && super::work_events::available_delivery(record)
                            && super::work_events::formal_delivery_pair(record)
                                .is_some()
                    })
                });
                if result.artifact_ids.is_empty() {
                    // Never turn a withdrawn file into a fileless answer.
                    result.delivered_to_chat = false;
                }
            }
        }
        Ok(evidence)
    }

    /// Save the one initial batch for a durable user submission, or append
    /// another submission's batch to an existing plan in the same space.
    pub fn save_router_tasks(
        &self,
        router_id: &str,
        submission_id: &str,
        append_to: Option<&str>,
        items: &[RouterTaskDraft],
    ) -> Result<Vec<RouterTask>, &'static str> {
        self.inner.state.work_pool.ensure_execution_authority()?;
        self.with_router_tasks(
            router_id,
            Some(submission_id),
            append_to,
            |store, scope, _| {
                store
                    .save_router_tasks(scope, submission_id, append_to, items)
                    .inspect(|_| self.inner.state.router_tasks_changed())
            },
        )
    }

    /// Edit, delete or explicitly restore a task at its observed row revision.
    pub fn change_router_task(
        &self,
        router_id: &str,
        id: &BoardTaskId,
        expected_row_rev: u64,
        change: RouterTaskChange,
    ) -> Result<RouterTask, &'static str> {
        self.inner.state.work_pool.ensure_execution_authority()?;
        self.with_router_tasks(router_id, None, None, |store, scope, _| {
            store
                .change_router_task(scope, id, expected_row_rev, change)
                .inspect(|_| self.inner.state.router_tasks_changed())
        })
    }

    /// Fetch one page on a background executor. A stale cursor requires a
    /// fresh first page; neither an old cursor nor a task ID grants access.
    pub fn router_task_page(
        &self,
        router_id: &str,
        cursor: Option<&RouterTaskCursor>,
        limit: usize,
    ) -> Result<ScopedRouterTaskPage, &'static str> {
        self.with_router_tasks(
            router_id,
            None,
            None,
            |store, scope, turn_scope| {
                let page = store.router_task_page(scope, cursor, limit)?;
                Ok(ScopedRouterTaskPage {
                    root_session_id: router_id.to_owned(),
                    turn_scope,
                    page,
                })
            },
        )
    }

    fn with_router_tasks<T>(
        &self,
        router_id: &str,
        source: Option<&str>,
        append_to: Option<&str>,
        operation: impl FnOnce(
            &RuntimeStore,
            &RouterTaskScope,
            TurnScope,
        ) -> StoreResult<T>,
    ) -> Result<T, &'static str> {
        self.inner
            .with_router_tasks(router_id, source, append_to, operation)
    }
}

impl AgentRuntime {
    fn with_router_tasks<T>(
        &self,
        router_id: &str,
        source: Option<&str>,
        append_to: Option<&str>,
        operation: impl FnOnce(
            &RuntimeStore,
            &RouterTaskScope,
            TurnScope,
        ) -> StoreResult<T>,
    ) -> Result<T, &'static str> {
        let state = &self.state;
        let _dispatch = lock(&state.dispatch);
        if self.is_initializing() {
            return Err("library.loading");
        }
        if *lock(&state.load_failed)
            || state.shutdown_requested.load(Ordering::Acquire)
        {
            return Err(STORAGE_FAILED);
        }
        if self.active_session_id().as_deref() != Some(router_id) {
            return Err(UNAVAILABLE);
        }
        let generation = self.context_generation();
        let engine = lock(&self.engine).clone().ok_or(STORAGE_FAILED)?;
        let record = engine.session(router_id).ok_or(UNAVAILABLE)?;
        if record.role != SessionRole::Router
            || record.root_session_id.is_some()
            || record.archived
        {
            return Err(UNAVAILABLE);
        }
        let turn_scope = self.router_task_space(&record)?;
        let scope_key =
            turn_context_scope_key(&turn_scope).ok_or(UNAVAILABLE)?;
        for id in source.into_iter().chain(append_to) {
            check_submission(&state.root, &record, id, &scope_key)?;
        }
        // A second host can archive or delete this root while this host's
        // active session and in-memory engine record still look valid.
        // Make the runtime visible to deletion before the final disk check.
        // A concurrent deletion then either wins this check or retires the
        // root in the same database that serializes the first task write.
        let store = state.work_pool.runtime_store()?;
        let artifacts = self.artifact_store()?;
        if artifacts
            .source_deleted(router_id)
            .map_err(|_| STORAGE_FAILED)?
            || artifacts.has_active_deletion_plan(router_id)
            || !space_state::active_router_exists_on_disk(
                &state.root,
                router_id,
            )
        {
            return Err(UNAVAILABLE);
        }
        if self.active_context_scope_key().as_ref() != Some(&scope_key)
            || generation != self.context_generation()
        {
            return Err(UNAVAILABLE);
        }
        let scope = RouterTaskScope {
            root_session_id: router_id.to_owned(),
            scope_key,
        };
        operation(&store, &scope, turn_scope).map_err(|error| match error {
            StoreError::RouterTaskConflict => "notice.target_changed_reselect",
            StoreError::RouterTaskNotFound => UNAVAILABLE,
            StoreError::InvalidRouterTask(_) => "notice.agent_failed",
            StoreError::BusyTimeout => "notice.agent_busy",
            _ => STORAGE_FAILED,
        })
    }

    fn router_task_space(
        &self,
        record: &SessionRecord,
    ) -> Result<TurnScope, &'static str> {
        let state = &self.state;
        let workspace = {
            let live = lock(&state.live);
            let session = live.get(&record.id).ok_or(UNAVAILABLE)?;
            if session.archived
                || session.role != SessionRole::Router
                || session.origin != record.origin
            {
                return Err(UNAVAILABLE);
            }
            let workspace = session.workspace.clone();
            drop(live);
            workspace
        };
        let scope = match &record.origin {
            SessionOrigin::Unknown => return Err(UNAVAILABLE),
            SessionOrigin::Project { project_id } => {
                let ws = workspace.ok_or(UNAVAILABLE)?;
                if record
                    .workspace
                    .as_ref()
                    .is_none_or(|bound| bound.root != ws.root)
                {
                    return Err(UNAVAILABLE);
                }
                TurnScope::project(project_id.clone(), ws.root)
            }
            SessionOrigin::Home => {
                // Home may own a managed sandbox. Only an explicit project
                // binding changes the space of a shared primary Router.
                let project = workspace
                    .filter(|ws| !ws.project_id.trim().is_empty())
                    .or_else(|| {
                        lock(&state.workspace_for_new_sessions).clone()
                    });
                match project {
                    Some(ws) if !ws.project_id.trim().is_empty() => {
                        TurnScope::project(Some(ws.project_id), ws.root)
                    }
                    Some(ws)
                        if record
                            .workspace
                            .as_ref()
                            .is_none_or(|bound| bound.root != ws.root) =>
                    {
                        return Err(UNAVAILABLE);
                    }
                    _ => TurnScope::home(),
                }
            }
        };
        validate_turn_scope(&scope)
            .map_err(super::FollowupScopeBlockReason::notice_key)
    }
}

fn check_submission(
    root: &std::path::Path,
    record: &SessionRecord,
    id: &str,
    scope_key: &str,
) -> Result<(), &'static str> {
    let user = record
        .messages
        .iter()
        .find(|m| {
            m.id == id
                && m.role == Role::User
                && m.source == MessageSource::User
        })
        .ok_or(UNAVAILABLE)?;
    let attribution =
        record.submission_attributions.get(id).ok_or(UNAVAILABLE)?;
    if attribution.router_session_id.as_deref() != Some(record.id.as_str())
        || attribution.origin_message_id.as_deref() != Some(id)
        || !record.submission_scopes.contains_key(id)
        || user
            .turn_id
            .as_ref()
            .and_then(|turn| record.turn_context_scopes.get(turn))
            .is_some_and(|key| key != scope_key)
    {
        return Err(UNAVAILABLE);
    }
    // Require the durable entry above even when the process-local mirror
    // still contains a scope for a failed or uncommitted submission.
    let scope =
        space_state::recover_card_resume_turn_scope(root, record, Some(id))?
            .ok_or(UNAVAILABLE)?;
    if turn_context_scope_key(&scope).as_deref() != Some(scope_key) {
        return Err(UNAVAILABLE);
    }
    Ok(())
}
