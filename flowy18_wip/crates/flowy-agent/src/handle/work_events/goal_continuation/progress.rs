//! A local command never creates a user turn. The returned wake can run on
//! a background executor after the host has displayed the snapshot.
#[cfg(test)]
use crate::handle::{AgentHandle, AgentWorkspace};
use crate::handle::{AgentUpdate, ChatLine, HostState, lock};
#[cfg(test)]
use flowy_agent_core::{GoalPhase, SessionOrigin, SessionRole, TurnScope};

#[cfg(test)]
use super::{drive_selected_goal, goal_scope, interrupted};

const CHECK: &str = "notice.goal_check";
#[cfg(test)]
const NONE: &str = "notice.goal_none";

pub(super) struct ProgressTarget {
    pub(super) goal: flowy_agent_core::OpenGoal,
    pub(super) scope: String,
    pub(super) generation: u64,
    pub(super) permission_epoch: u64,
}

#[cfg(test)]
impl AgentHandle {
    /// Read the latest goal for the same workspace as an ordinary submission.
    /// Run both the query and its optional wake on a background executor.
    pub fn goal_progress(
        &self,
        workspace: Option<&AgentWorkspace>,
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
        let turn = workspace.map_or_else(TurnScope::home, |ws| {
            TurnScope::project(
                (!ws.project_id.trim().is_empty())
                    .then(|| ws.project_id.clone()),
                ws.root.clone(),
            )
        });
        let Some(scope) = crate::turn_context_scope_key(&turn) else {
            return (CHECK, None);
        };
        // A project-bound Router cannot speak for another project even
        // while Studio keeps the same active root across draft changes.
        if record.origin != SessionOrigin::Home
            && self.active_context_scope_key().as_ref() != Some(&scope)
        {
            return (NONE, None);
        }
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
            || goal_scope(&self.inner.state.root, &record, goal).is_none()
        {
            return (CHECK, None);
        }
        match goal.phase {
            GoalPhase::Blocked => return (CHECK, None),
            GoalPhase::Done => return ("notice.goal_done", None),
            GoalPhase::Active => {}
        }
        let queue = flowy_agent_core::AcceptanceQueue::new(
            self.inner.state.root.clone(),
        );
        let Ok(receipts) = super::load_goal_receipts(
            &queue,
            &router,
            &[],
            std::slice::from_ref(goal),
        ) else {
            return (CHECK, None);
        };
        if interrupted(&record, goal, &receipts) {
            return (CHECK, None);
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
