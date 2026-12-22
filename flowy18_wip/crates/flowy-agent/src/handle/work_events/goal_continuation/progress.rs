//! A local command never creates a user turn. The returned wake can run on
//! a background executor after the host has displayed the snapshot.
use crate::handle::{AgentHandle, AgentUpdate, ChatLine, HostState, lock};
use flowy_agent_core::{GoalPhase, SessionOrigin, SessionRole, TurnScope};

use super::{drive_selected_goal, goal_scope};

const CHECK: &str = "notice.goal_check";
const NONE: &str = "notice.goal_none";

pub(super) struct ProgressTarget {
    pub(super) goal: flowy_agent_core::OpenGoal,
    pub(super) scope: String,
    pub(super) generation: u64,
    pub(super) permission_epoch: u64,
}

impl AgentHandle {
    /// Read the latest goal in the active space. Run the optional callback
    /// off the UI thread. A stale callback cannot select another goal.
    pub fn goal_progress(
        &self,
    ) -> (&'static str, Option<impl FnOnce() + Send + 'static + use<>>) {
        let generation = self.context_generation();
        let Some(router) = self.active_session_id() else {
            return (NONE, None);
        };
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return (CHECK, None);
        };
        let Some(record) = engine.session(&router) else {
            return (CHECK, None);
        };
        if record.role != SessionRole::Router || record.archived {
            return (CHECK, None);
        }
        if record.open_goals.is_empty() {
            return (NONE, None);
        }
        // The primary Router stays Home while Studio binds a project
        // directory without a legacy project id. Match submission scope,
        // including that root-only case, rather than a presentation filter.
        let draft = lock(&self.inner.state.workspace_for_new_sessions).clone();
        let workspace = draft.or_else(|| self.active_workspace());
        let key = match (&record.origin, workspace) {
            (SessionOrigin::Home, Some(ws)) => {
                crate::turn_context_scope_key(&TurnScope::project(
                    (!ws.project_id.trim().is_empty()).then_some(ws.project_id),
                    ws.root,
                ))
            }
            _ => self.active_context_scope_key(),
        };
        let Some(scope) = key else {
            return (CHECK, None);
        };
        let Some(goal) = record.open_goals.iter().rev().find(|goal| {
            record
                .submission_scopes
                .get(&goal.origin_message_id)
                .and_then(crate::turn_context_scope_key)
                .as_deref()
                == Some(&scope)
        }) else {
            return (NONE, None);
        };
        if generation != self.context_generation()
            || !record.pending_router_followups.is_empty()
            || goal_scope(&self.inner.state.root, &record, goal).is_none()
        {
            return (CHECK, None);
        }
        match goal.phase {
            GoalPhase::Blocked => return (CHECK, None),
            GoalPhase::Done => return ("notice.goal_done", None),
            GoalPhase::Active => {}
        }
        let notice = if goal.continuations_used >= goal.budget {
            CHECK
        } else {
            "notice.goal_active"
        };
        let target = ProgressTarget {
            goal: goal.clone(),
            scope,
            generation,
            permission_epoch: self.session_permission_epoch(&router),
        };
        let harness = self.inner.clone();
        (
            notice,
            Some(move || {
                drive_selected_goal(
                    &harness,
                    &router,
                    Some(&target),
                    #[cfg(test)]
                    None,
                );
            }),
        )
    }
}

pub(super) fn notify_blocked(state: &HostState, router_id: &str) {
    if let Some(live) = lock(&state.live).get_mut(router_id) {
        if matches!(live.projection.lines.last(), Some(ChatLine::Status { text }) if text == CHECK)
        {
            return;
        }
        live.projection
            .lines
            .push(ChatLine::Status { text: CHECK.into() });
    }
    state.push_update(AgentUpdate::Session {
        id: router_id.to_owned(),
    });
}
