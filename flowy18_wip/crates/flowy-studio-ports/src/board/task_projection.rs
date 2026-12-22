//! Read-only task projection over the same inputs as the session board.
//! The host resolves permissions, task versions and current bindings before
//! collection. Projection uses only the supplied snapshot.

use std::collections::{BTreeMap, HashMap, HashSet};

use flowy_agent::{
    BoardSnapshotInputs, ChatLine, ChildWorkState, ChildWorkSummary,
    QuestionResultRecord, SessionOrigin, SessionRole, SubmissionAttribution,
    TurnScope,
};

use crate::{clip_label, redact_trace_text};

/// Issued by the host after checking the root and its canonical scope.
///
/// Advance revision for changes to permissions, tasks, bindings or members,
/// even if the number of sessions and the telemetry revision are unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskBoardScope {
    root_session_id: String,
    scope_key: String,
    turn_scope: TurnScope,
    revision: u64,
}

impl TaskBoardScope {
    /// Keep the requested root separate from the delayed page's owner.
    /// Recheck all bindings before publishing; page revision alone cannot detect rebinds.
    #[must_use]
    pub fn from_page(
        root: &str,
        page: &flowy_agent::ScopedRouterTaskPage,
    ) -> Option<Self> {
        if root != page.root_session_id {
            return None;
        }
        Self::new(root, page.turn_scope.clone(), page.page.revision)
    }

    /// Call once at admission with a live-validated turn scope. Deriving the
    /// project's canonical key can touch the filesystem. Rendering cannot.
    #[must_use]
    pub fn new(
        root_session_id: &str,
        turn_scope: TurnScope,
        revision: u64,
    ) -> Option<Self> {
        if root_session_id.trim().is_empty() {
            return None;
        }
        match (&turn_scope.origin, &turn_scope.workspace) {
            (SessionOrigin::Home, None) => {}
            (SessionOrigin::Project { .. }, Some(ws))
                if ws.root.is_absolute() => {}
            _ => return None,
        }
        Some(Self {
            root_session_id: root_session_id.to_owned(),
            scope_key: flowy_agent::turn_context_scope_key(&turn_scope)?,
            turn_scope,
            revision,
        })
    }

    #[must_use]
    pub fn scope_key(&self) -> &str {
        &self.scope_key
    }

    fn includes(&self, key: TaskKey<'_>) -> bool {
        key.root_session_id == self.root_session_id
            && key.scope_key == self.scope_key
            && !key.task_id.trim().is_empty()
    }

    fn includes_member(&self, work: &ChildWorkSummary) -> bool {
        work.root_session_id == self.root_session_id
            && work.origin == self.turn_scope.origin
            // Home workers can own a private sessions/workspaces directory.
            && self.turn_scope.workspace.as_ref().is_none_or(|ws| {
                work.workspace_root.as_ref() == Some(&ws.root)
            })
    }
}

/// Identity of a plan item at the revision being inspected.
#[derive(Clone, Copy, Debug)]
pub struct TaskKey<'a> {
    pub root_session_id: &'a str,
    pub scope_key: &'a str,
    pub task_id: &'a str,
    pub goal_rev: u64,
}

#[derive(Debug)]
pub struct BoardTaskInput<'a> {
    pub key: TaskKey<'a>,
    pub title: &'a str,
}

/// Current host-confirmed bindings only. A receipt can be waiting for its
/// first attempt, and an attempt can exist without a public result.
#[derive(Debug)]
pub struct BoardAssignmentInput<'a> {
    pub key: TaskKey<'a>,
    pub assignment_id: &'a str,
    pub work_id: &'a str,
    pub receipt_id: &'a str,
    /// Host-confirmed state of this exact receipt, never the aggregate Worker state.
    pub receipt_state: ChildWorkState,
    pub attempt: Option<BoardAttempt<'a>>,
}

pub struct BoardAttempt<'a> {
    pub attempt_id: &'a str,
    pub submission_id: &'a str,
    pub origin_message_id: &'a str,
    pub origin_alias: Option<BoardOriginAlias<'a>>,
    pub contract_revision: u32,
    pub result: Option<&'a QuestionResultRecord>,
}

/// A Router user message can have a submission ID distinct from its origin.
/// Only the host's attribution for that exact scoped submission is evidence.
#[derive(Debug)]
pub struct BoardOriginAlias<'a> {
    scope: &'a TaskBoardScope,
    message_id: &'a str,
    origin_id: &'a str,
}

impl std::fmt::Debug for BoardAttempt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoardAttempt")
            .field("attempt_id", &self.attempt_id)
            .field("contract_revision", &self.contract_revision)
            .finish_non_exhaustive()
    }
}

impl<'a> BoardOriginAlias<'a> {
    /// Use the message's verified scope in this batch and the same Router's
    /// `submission_attributions`. No lookup by title, text or Worker submission.
    #[must_use]
    pub fn from_attributions(
        scope: &'a TaskBoardScope,
        message_id: &'a str,
        attributions: &'a BTreeMap<String, SubmissionAttribution>,
    ) -> Option<Self> {
        let attribution = attributions.get(message_id)?;
        if message_id.trim().is_empty()
            || attribution
                .router_session_id
                .as_ref()
                .is_some_and(|id| id != &scope.root_session_id)
        {
            return None;
        }
        Some(Self {
            scope,
            message_id,
            origin_id: attribution.origin_message_id.as_deref()?,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TaskMember {
    pub work_id: String,
    pub title: Option<String>,
    pub state: ChildWorkState,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TaskAssignment {
    pub assignment_id: String,
    pub receipt_id: String,
    pub attempt_id: Option<String>,
    pub submission_id: Option<String>,
    pub origin_message_id: Option<String>,
    pub contract_revision: Option<u32>,
    pub member: TaskMember,
    /// An independently published answer, never a synthetic file or acceptance.
    pub conclusion: Option<String>,
    /// Exact published result IDs. The host must still revalidate access on open.
    pub artifacts: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TaskRow {
    pub task_id: String,
    pub goal_rev: u64,
    pub title: Option<String>,
    /// A confirmed binding can outlive the member's availability in the snapshot.
    pub has_assignment: bool,
    pub preparing: Vec<String>,
    pub unavailable: usize,
    pub assignments: Vec<TaskAssignment>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TaskBoard {
    pub root_session_id: String,
    pub scope_key: String,
    pub access_epoch: u64,
    pub task_revision: u64,
    pub turn_scope: TurnScope,
    pub tasks: Vec<TaskRow>,
    pub ungrouped: Vec<TaskMember>,
}

/// A collected batch must pass a fresh scope check at publication time.
pub struct PendingTaskBoard {
    scope: TaskBoardScope,
    board: TaskBoard,
}

impl std::fmt::Debug for PendingTaskBoard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingTaskBoard")
            .field("revision", &self.scope.revision)
            .finish_non_exhaustive()
    }
}

impl PendingTaskBoard {
    #[must_use]
    pub fn into_current(
        self,
        current: Option<&TaskBoardScope>,
    ) -> Option<TaskBoard> {
        (current == Some(&self.scope)).then_some(self.board)
    }
}

fn public_label(text: &str, limit: usize) -> Option<String> {
    let clean = flowy_agent::sanitize_user_facing_text(text);
    let label = clip_label(&redact_trace_text(&clean), limit);
    (!label.is_empty()).then_some(label)
}

fn public_result<'a>(
    binding: &BoardAssignmentInput<'a>,
    work: &ChildWorkSummary,
    scope: &TaskBoardScope,
    origins: &HashSet<&str>,
) -> Option<&'a QuestionResultRecord> {
    let attempt = binding.attempt.as_ref()?;
    let result = attempt.result?;
    let visible = origins.contains(attempt.origin_message_id)
        || attempt.origin_alias.as_ref().is_some_and(|alias| {
            alias.scope == scope
                && alias.origin_id == attempt.origin_message_id
                && origins.contains(alias.message_id)
        });
    if attempt.attempt_id.trim().is_empty()
        || attempt.submission_id.trim().is_empty()
        || attempt.origin_message_id.trim().is_empty()
        || !visible
        || result.worker_id != binding.work_id
        || result.receipt_id.as_deref() != Some(binding.receipt_id)
        || result.result_key.strip_prefix("receipt:")
            != Some(binding.receipt_id)
        || result.attempt_id.as_deref() != Some(attempt.attempt_id)
        || result.submission_id.as_deref() != Some(attempt.submission_id)
        || result.origin_message_id.as_deref()
            != Some(attempt.origin_message_id)
        || result.contract_revision != attempt.contract_revision
        || binding.receipt_state != ChildWorkState::Completed
        || (result.artifact_ids.is_empty()
            && (work.contract_revision != Some(attempt.contract_revision)
                || work.state != ChildWorkState::Completed
                || !work.missing_items.is_empty()))
        || result.legacy_fallback
        || !result.delivered_to_chat
        || result.delivered_via_router_message
        || result.is_error
        || !result.missing_items.is_empty()
        || (result.artifact_ids.is_empty() && result.body.trim().is_empty())
    {
        return None;
    }
    Some(result)
}

/// Project one authorized Router from an unconsumed snapshot.
///
/// Include bindings for visible workers even when their task is off this page.
/// Missing or contradictory ownership is never inferred from a title or hint.
#[must_use]
pub fn project_task_board(
    inputs: &BoardSnapshotInputs,
    scope: &TaskBoardScope,
    tasks: &[BoardTaskInput<'_>],
    bindings: &[BoardAssignmentInput<'_>],
) -> Option<PendingTaskBoard> {
    if !inputs.engine_ready {
        return None;
    }
    let root = inputs.sessions.iter().find(|session| {
        session.summary.id == scope.root_session_id
            && session.role == SessionRole::Router
            && !session.summary.archived
    })?;
    let mut rows = Vec::new();
    let mut positions = HashMap::new();
    for task in tasks.iter().filter(|task| scope.includes(task.key)) {
        if positions.insert(task.key.task_id, rows.len()).is_some() {
            return None;
        }
        rows.push(TaskRow {
            task_id: task.key.task_id.to_owned(),
            goal_rev: task.key.goal_rev,
            title: public_label(task.title, 80),
            has_assignment: false,
            preparing: Vec::new(),
            unavailable: 0,
            assignments: Vec::new(),
        });
    }

    let mut by_work = HashMap::new();
    let mut receipts = HashSet::new();
    let mut assignment_ids = HashSet::new();
    for binding in bindings.iter().filter(|b| scope.includes(b.key)) {
        if let Some(&index) = positions.get(binding.key.task_id) {
            if rows[index].goal_rev != binding.key.goal_rev {
                continue;
            }
            rows[index].has_assignment = true;
        }
        if binding.assignment_id.trim().is_empty()
            || binding.receipt_id.trim().is_empty()
            || binding.work_id.trim().is_empty()
            || !receipts.insert(binding.receipt_id)
            || !assignment_ids.insert(binding.assignment_id)
        {
            return None;
        }
        by_work
            .entry(binding.work_id)
            .or_insert_with(Vec::new)
            .push(binding);
    }

    let origins = root
        .lines
        .iter()
        .filter_map(|line| match line {
            ChatLine::User { message_id, .. } => message_id.as_deref(),
            _ => None,
        })
        .collect();
    let mut ungrouped = Vec::new();
    let mut seen = HashSet::new();
    for work in &root.child_works {
        if !scope.includes_member(work)
            || work.work_id.trim().is_empty()
            || inputs.worker_root_ids.get(&work.work_id)
                != Some(&scope.root_session_id)
        {
            continue;
        }
        if !seen.insert(&work.work_id) {
            return None;
        }
        let member = TaskMember {
            work_id: work.work_id.clone(),
            title: public_label(&work.title, 80),
            state: work.state,
        };
        let Some(roles) = by_work.get(work.work_id.as_str()) else {
            ungrouped.push(member);
            continue;
        };
        for binding in roles {
            if let Some(&index) = positions.get(binding.key.task_id) {
                let result = public_result(binding, work, scope, &origins);
                rows[index].assignments.push(TaskAssignment {
                    assignment_id: binding.assignment_id.to_owned(),
                    receipt_id: binding.receipt_id.to_owned(),
                    attempt_id: binding
                        .attempt
                        .as_ref()
                        .map(|a| a.attempt_id.to_owned()),
                    submission_id: binding
                        .attempt
                        .as_ref()
                        .map(|a| a.submission_id.to_owned()),
                    origin_message_id: binding
                        .attempt
                        .as_ref()
                        .map(|a| a.origin_message_id.to_owned()),
                    contract_revision: binding
                        .attempt
                        .as_ref()
                        .map(|a| a.contract_revision),
                    member: TaskMember {
                        work_id: member.work_id.clone(),
                        title: member.title.clone(),
                        state: binding.receipt_state,
                    },
                    conclusion: result
                        .filter(|r| r.artifact_ids.is_empty())
                        .and_then(|r| public_label(&r.body, 160)),
                    artifacts: result
                        .map_or_default(|r| r.artifact_ids.clone()),
                });
            }
        }
    }
    Some(PendingTaskBoard {
        scope: scope.clone(),
        board: TaskBoard {
            root_session_id: scope.root_session_id.clone(),
            scope_key: scope.scope_key.clone(),
            access_epoch: 0,
            task_revision: 0,
            turn_scope: scope.turn_scope.clone(),
            tasks: rows,
            ungrouped,
        },
    })
}

#[cfg(test)]
mod tests;
