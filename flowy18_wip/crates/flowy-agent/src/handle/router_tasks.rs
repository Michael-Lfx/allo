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
    AgentHandle, MessageSource, Role, SessionOrigin, SessionRecord,
    SessionRole, lock, router::space_state, sessions::validate_turn_scope,
};
use crate::turn_context_scope_key;

mod assignment;
mod history;
mod planned_dispatch;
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

impl AgentHandle {
    /// Save the one initial batch for a durable user submission, or append
    /// another submission's batch to an existing plan in the same space.
    pub fn save_router_tasks(
        &self,
        router_id: &str,
        submission_id: &str,
        append_to: Option<&str>,
        items: &[RouterTaskDraft],
    ) -> Result<Vec<RouterTask>, &'static str> {
        self.with_router_tasks(
            router_id,
            Some(submission_id),
            append_to,
            |store, scope, _| {
                store.save_router_tasks(scope, submission_id, append_to, items)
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
        self.with_router_tasks(router_id, None, None, |store, scope, _| {
            store.change_router_task(scope, id, expected_row_rev, change)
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
        let state = &self.inner.state;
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
        let engine = lock(&self.inner.engine).clone().ok_or(STORAGE_FAILED)?;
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
        let state = &self.inner.state;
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
