//! Collect an entire ordered plan. Combining pages before the join keeps
//! reused workers and off-page roles out of the ungrouped list.
use flowy_agent::{
    AgentHandle, AssignmentOutcome, AssignmentPhase, BoardSnapshotInputs,
    ChildWorkState, RouterAssignment,
};
use flowy_studio_ports::task_projection::{
    BoardAssignmentInput, BoardAttempt, BoardOriginAlias, BoardTaskInput,
    TaskBoard, TaskBoardScope, TaskKey, project_task_board,
};

const fn state(
    outcome: Option<AssignmentOutcome>,
    started: bool,
) -> ChildWorkState {
    match outcome {
        Some(AssignmentOutcome::Verified) => ChildWorkState::Completed,
        Some(AssignmentOutcome::Missing) => ChildWorkState::Partial,
        Some(AssignmentOutcome::Failed) => ChildWorkState::Failed,
        Some(AssignmentOutcome::Cancelled) => ChildWorkState::Stopped,
        Some(AssignmentOutcome::Uncertain) => ChildWorkState::NeedsVerification,
        None if started => ChildWorkState::Running,
        None => ChildWorkState::Queued,
    }
}
fn preparing(row: &RouterAssignment) -> bool {
    matches!(
        row.phase,
        AssignmentPhase::Prepared | AssignmentPhase::Reserved
    ) || (row.phase == AssignmentPhase::Bound && !row.ready)
}

pub(super) fn collect(
    agent: &AgentHandle,
    inputs: &BoardSnapshotInputs,
) -> Option<TaskBoard> {
    if !inputs.engine_ready {
        return None;
    }
    let root = inputs.active_session_id.as_deref()?;
    let epoch = agent.context_generation();
    let task_revision = agent.router_task_revision();
    let mut page = agent.router_task_page(root, None, 256).ok()?;
    let scope = TaskBoardScope::from_page(root, &page)?;
    while let Some(cursor) = page.page.next.take() {
        let next = agent.router_task_page(root, Some(&cursor), 256).ok()?;
        if TaskBoardScope::from_page(root, &next).as_ref() != Some(&scope) {
            return None;
        }
        page.page.tasks.extend(next.page.tasks);
        page.page.next = next.page.next;
    }
    let rows = agent.router_page_assignments(&page, &[]).ok()?;
    let evidence = if rows.is_empty() {
        None
    } else {
        Some(agent.router_task_evidence(&page, &rows).ok()?)
    };
    let tasks = page
        .page
        .tasks
        .iter()
        .map(|t| BoardTaskInput {
            key: TaskKey {
                root_session_id: root,
                scope_key: scope.scope_key(),
                task_id: t.task_id.as_str(),
                goal_rev: t.goal_rev,
            },
            title: &t.title,
        })
        .collect::<Vec<_>>();
    let mut bindings = Vec::new();
    for row in rows
        .iter()
        .filter(|r| r.phase == AssignmentPhase::Bound && r.ready)
    {
        let receipt = row.receipt_id.as_deref()?;
        let evidence = evidence.as_ref()?;
        let attempt = match (&row.attempt_id, &row.submission_id) {
            (Some(attempt_id), Some(submission_id)) => {
                let mut matches = evidence.results.iter().filter(|r| {
                    r.receipt_id.as_deref() == Some(receipt)
                        && r.attempt_id.as_ref() == Some(attempt_id)
                });
                let result = matches.next();
                if matches.next().is_some() {
                    return None;
                }
                let origin_alias = evidence
                    .attributions
                    .iter()
                    .find(|(_, a)| {
                        a.origin_message_id.as_ref() == Some(&row.origin_id)
                    })
                    .and_then(|(id, _)| {
                        BoardOriginAlias::from_attributions(
                            &scope,
                            id,
                            &evidence.attributions,
                        )
                    });
                Some(BoardAttempt {
                    attempt_id,
                    submission_id,
                    origin_message_id: &row.origin_id,
                    origin_alias,
                    contract_revision: u32::try_from(row.contract_rev?).ok()?,
                    result,
                })
            }
            _ => None,
        };
        bindings.push(BoardAssignmentInput {
            key: TaskKey {
                root_session_id: root,
                scope_key: scope.scope_key(),
                task_id: row.task_id.as_str(),
                goal_rev: row.goal_rev,
            },
            assignment_id: row.assignment_id.as_str(),
            work_id: row.work_id.as_deref()?,
            receipt_id: receipt,
            receipt_state: state(row.outcome, attempt.is_some()),
            attempt,
        });
    }
    let pending = project_task_board(inputs, &scope, &tasks, &bindings)?;
    if let Some(original) = evidence {
        if agent.router_task_evidence(&page, &rows).ok()? != original {
            return None;
        }
    } else if agent.router_page_assignments(&page, &[]).ok()? != rows {
        return None;
    }
    if agent.context_generation() != epoch
        || agent.router_task_revision() != task_revision
    {
        return None;
    }
    let mut board = pending
        .into_current(TaskBoardScope::from_page(root, &page).as_ref())?;
    board.access_epoch = epoch;
    board.task_revision = task_revision;
    for task in &mut board.tasks {
        for row in rows.iter().filter(|r| {
            r.task_id.as_str() == task.task_id && r.goal_rev == task.goal_rev
        }) {
            // A reservation without a published receipt is not safe to
            // redispatch. Expose it until the original receipt reconciles.
            if row.phase == AssignmentPhase::Reserved {
                task.unavailable += 1;
            } else if preparing(row) {
                task.preparing.push(row.assignment_id.as_str().to_owned());
            } else if row.phase == AssignmentPhase::Bound
                && !task
                    .assignments
                    .iter()
                    .any(|a| a.assignment_id == row.assignment_id.as_str())
            {
                task.unavailable += 1;
            }
        }
    }
    Some(board)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn task_projection_uses_receipt_outcome_instead_of_reused_worker_status() {
        assert_eq!(state(None, false), ChildWorkState::Queued);
        assert_eq!(state(None, true), ChildWorkState::Running);
        assert_eq!(
            state(Some(AssignmentOutcome::Missing), true),
            ChildWorkState::Partial
        );
        assert_eq!(
            state(Some(AssignmentOutcome::Uncertain), true),
            ChildWorkState::NeedsVerification
        );
        assert_eq!(
            state(Some(AssignmentOutcome::Cancelled), true),
            ChildWorkState::Stopped
        );
    }
}
