//! Dispatch fingerprinting, expected deliverable resolution, open-goal gating, and argument parsing.

use flowy_agent_core::{
    Engine, GoalPhase, OpenGoal, SessionRecord, TurnState, WorkAccessMode,
    WorkDependencySpec, brief_fingerprint,
};
use serde_json::{Value, json};

use super::DispatchWorkRequest;
use crate::handle::RouterTurnSubmissionContext;

/// Compute a canonical SHA-256 fingerprint for idempotent dispatch / revise
/// requests (AWS idempotency-key semantics).
pub(in crate::handle) fn dispatch_fingerprint(
    action: &str,
    target_work_id: Option<&str>,
    mode: Option<WorkAccessMode>,
    brief: &str,
    target_object_ids: &[String],
) -> String {
    let mut sorted_oids: Vec<&str> =
        target_object_ids.iter().map(String::as_str).collect();
    sorted_oids.sort_unstable();
    sorted_oids.dedup();
    let mode_str = match mode {
        Some(WorkAccessMode::ReadOnly) => "read_only",
        Some(WorkAccessMode::ReadWrite) => "read_write",
        None => "inherit_or_default",
    };
    let payload = json!({
        "action": action,
        "brief": brief.trim(),
        "mode": mode_str,
        "target_object_ids": sorted_oids,
        "target_work_id": target_work_id.unwrap_or(""),
    });
    let encoded = serde_json::to_string(&payload).unwrap_or_default();
    crate::delivery::hash_bytes(encoded.as_bytes())
}

fn dispatch_fingerprint_with_dependency(
    action: &str,
    target_work_id: Option<&str>,
    mode: Option<WorkAccessMode>,
    brief: &str,
    target_object_ids: &[String],
    dependency: Option<&WorkDependencySpec>,
    expected_deliverables: &[flowy_agent_core::RequiredDeliverable],
) -> String {
    let Some(dep) = dependency else {
        if expected_deliverables.is_empty() {
            return dispatch_fingerprint(
                action,
                target_work_id,
                mode,
                brief,
                target_object_ids,
            );
        }
        let mut sorted_oids: Vec<&str> =
            target_object_ids.iter().map(String::as_str).collect();
        sorted_oids.sort_unstable();
        sorted_oids.dedup();
        let mode_str = match mode {
            Some(WorkAccessMode::ReadOnly) => "read_only",
            Some(WorkAccessMode::ReadWrite) => "read_write",
            None => "inherit_or_default",
        };
        let payload = json!({
            "action": action,
            "brief": brief.trim(),
            "expected_deliverables": expected_deliverables,
            "mode": mode_str,
            "target_object_ids": sorted_oids,
            "target_work_id": target_work_id.unwrap_or(""),
        });
        let encoded = serde_json::to_string(&payload).unwrap_or_default();
        return crate::delivery::hash_bytes(encoded.as_bytes());
    };
    let mut sorted_oids: Vec<&str> =
        target_object_ids.iter().map(String::as_str).collect();
    sorted_oids.sort_unstable();
    sorted_oids.dedup();
    let mode_str = match mode {
        Some(WorkAccessMode::ReadOnly) => "read_only",
        Some(WorkAccessMode::ReadWrite) => "read_write",
        None => "inherit_or_default",
    };
    let payload = json!({
        "action": action,
        "brief": brief.trim(),
        "dependency": dep,
        "expected_deliverables": expected_deliverables,
        "mode": mode_str,
        "target_object_ids": sorted_oids,
        "target_work_id": target_work_id.unwrap_or(""),
    });
    let encoded = serde_json::to_string(&payload).unwrap_or_default();
    crate::delivery::hash_bytes(encoded.as_bytes())
}

pub(super) fn dispatch_fingerprint_for_request(
    req: &DispatchWorkRequest,
    brief: &str,
    expected_deliverables: &[flowy_agent_core::RequiredDeliverable],
    propagated: &RouterTurnSubmissionContext,
) -> String {
    let mut base = dispatch_fingerprint_with_dependency(
        "dispatch",
        req.target_work_id.as_deref(),
        req.requested_mode,
        brief,
        &req.target_object_ids,
        req.dependency.as_ref(),
        expected_deliverables,
    );
    if let Some(capability) = req.goal_capability.as_deref() {
        base = crate::delivery::hash_bytes(
            format!("{base}\n{capability}").as_bytes(),
        );
    }
    if propagated.is_empty() {
        return base;
    }
    let payload = json!({
        "base": base,
        "inherited_skills": propagated.inherited_skills,
        "context_references": propagated.context_references,
        "authorized_attachments": propagated.authorized_attachments,
    });
    let encoded = serde_json::to_string(&payload).unwrap_or_default();
    crate::delivery::hash_bytes(encoded.as_bytes())
}

pub(super) fn resolve_dispatch_expected_deliverables(
    req: &DispatchWorkRequest,
) -> Vec<flowy_agent_core::RequiredDeliverable> {
    let out = crate::verify::parse_deliverable_specs(&req.expected_files);
    if crate::handle::gate_trace::enabled() {
        for item in &out {
            crate::handle::gate_trace::dispatch(
                req.caller_submission_id.as_deref(),
                req.call_id.as_deref(),
                "explicit",
                item,
            );
        }
    }
    out
}

pub(super) fn gate_open_goal_dispatch(
    engine: &Engine,
    router_id: &str,
    parent: &SessionRecord,
    origin_message_id: &str,
    brief: &str,
) -> Result<(), &'static str> {
    let Some(goal) = parent
        .open_goals
        .iter()
        .find(|goal| goal.origin_message_id == origin_message_id)
    else {
        return Ok(());
    };
    if goal.phase == GoalPhase::Blocked {
        return Err("GOAL_BUDGET_EXHAUSTED");
    }
    if goal.phase != GoalPhase::Active {
        return Ok(());
    }
    let hash = brief_fingerprint(brief);
    if goal.steps.iter().any(|step| step.brief_hash == hash) {
        return Err("GOAL_SAME_PATH");
    }
    if goal.steps.is_empty() || goal.continuations_used < goal.budget {
        return Ok(());
    }
    let origin = origin_message_id.to_owned();
    let _ = engine.update_open_goals(router_id, |record| {
        let Some(goal) = record
            .open_goals
            .iter_mut()
            .find(|goal| goal.origin_message_id == origin)
        else {
            return false;
        };
        if goal.phase != GoalPhase::Active {
            return false;
        }
        goal.phase = GoalPhase::Blocked;
        true
    });
    Err("GOAL_BUDGET_EXHAUSTED")
}

pub(super) fn record_goal_step(
    engine: &Engine,
    router_id: &str,
    origin_message_id: &str,
    objective: &str,
    work_id: &str,
    brief: &str,
    completes_request: bool,
) -> std::io::Result<()> {
    let origin = origin_message_id.to_owned();
    let objective: String = objective.chars().take(2_000).collect();
    let work_id = work_id.to_owned();
    let preview: String = brief.trim().chars().take(180).collect();
    let hash = brief_fingerprint(brief);
    engine
        .update_open_goals(router_id, |record| {
            let phase = if completes_request {
                GoalPhase::Done
            } else {
                GoalPhase::Active
            };
            if let Some(goal) = record
                .open_goals
                .iter_mut()
                .find(|goal| goal.origin_message_id == origin)
            {
                if goal.phase == GoalPhase::Blocked
                    || goal.steps.iter().any(|step| step.work_id == work_id)
                {
                    return false;
                }
                if !goal.steps.is_empty() {
                    goal.continuations_used =
                        goal.continuations_used.saturating_add(1);
                }
                goal.steps.push(flowy_agent_core::GoalStep {
                    work_id,
                    brief_hash: hash,
                    brief_preview: preview,
                    failure_sig: None,
                });
                if completes_request || goal.phase == GoalPhase::Active {
                    goal.phase = phase;
                }
                return true;
            }
            if completes_request {
                return false;
            }
            record.open_goals.push(OpenGoal {
                origin_message_id: origin,
                objective,
                phase,
                continuations_used: 0,
                budget: flowy_agent_core::GOAL_CONTINUATION_BUDGET,
                steps: vec![flowy_agent_core::GoalStep {
                    work_id,
                    brief_hash: hash,
                    brief_preview: preview,
                    failure_sig: None,
                }],
                continued_through_work_id: None,
            });
            true
        })
        .map(|_| ())
}

#[derive(Clone, Copy)]
pub(super) struct StepWatch<'a> {
    pub(super) goal: Option<&'a str>,
    pub(super) busy: bool,
    pub(super) failed: bool,
    pub(super) on_this_request: bool,
}

/// Block a second worker for a step that is already running, and a third try
/// after two failures of that same goal on this user request.
#[must_use]
pub(super) fn production_goal_block(
    requested: &str,
    steps: &[StepWatch<'_>],
) -> Option<&'static str> {
    let same = |step: &StepWatch<'_>| step.goal == Some(requested);
    if steps.iter().any(|step| same(step) && step.busy) {
        return Some(
            "GOAL_IN_FLIGHT: this step is already running; wait for it",
        );
    }
    let failed = steps
        .iter()
        .filter(|step| same(step) && step.failed && step.on_this_request)
        .count();
    if failed >= 2 {
        return Some(
            "GOAL_RETRY_EXHAUSTED: this step failed twice; ask the user and do not dispatch it again",
        );
    }
    None
}

pub(super) fn gate_same_production_goal(
    engine: &Engine,
    router_id: &str,
    origin_message_id: Option<&str>,
    goal_capability: Option<&str>,
) -> Result<(), &'static str> {
    let Some(goal) = goal_capability
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Ok(());
    };
    let Some(parent) = engine.session(router_id) else {
        return Ok(());
    };
    let on_request: Vec<String> = parent
        .dispatch_requests
        .values()
        .filter(|record| {
            origin_message_id.is_some_and(|origin| {
                record.origin_message_id.as_deref() == Some(origin)
            })
        })
        .map(|record| record.worker_id.clone())
        .collect();
    let children = engine.child_sessions(router_id);
    let watches: Vec<StepWatch<'_>> = children
        .iter()
        .map(|child| StepWatch {
            goal: child
                .work_contract
                .as_ref()
                .and_then(|contract| contract.goal_capability.as_deref()),
            busy: child.status.is_busy()
                || matches!(child.status, TurnState::WaitingForUser),
            failed: matches!(child.status, TurnState::Error { .. }),
            on_this_request: on_request.iter().any(|id| id == &child.id),
        })
        .collect();
    match production_goal_block(goal, &watches) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

pub(super) fn parse_work_access_mode(
    raw: Option<&str>,
) -> Result<Option<WorkAccessMode>, &'static str> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some("read_only" | "readonly" | "read") => {
            Ok(Some(WorkAccessMode::ReadOnly))
        }
        Some("read_write" | "readwrite" | "write") => {
            Ok(Some(WorkAccessMode::ReadWrite))
        }
        Some(_) => Err("INVALID_ACCESS_MODE"),
    }
}

pub(super) fn arg_str<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).map_or("", str::trim)
}

pub(super) fn arg_opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::{StepWatch, production_goal_block};

    #[test]
    fn a_running_step_blocks_only_that_goal() {
        let steps = [StepWatch {
            goal: Some("clip_add"),
            busy: true,
            failed: false,
            on_this_request: true,
        }];
        let blocked = production_goal_block("clip_add", &steps);
        assert!(
            blocked.is_some_and(|reason| reason.contains("GOAL_IN_FLIGHT"))
        );
        assert_eq!(production_goal_block("plan_open", &steps), None);
    }

    #[test]
    fn one_failure_can_be_retried_and_a_second_goes_to_the_user() {
        let once = [StepWatch {
            goal: Some("assemble_run"),
            busy: false,
            failed: true,
            on_this_request: true,
        }];
        assert_eq!(production_goal_block("assemble_run", &once), None);
        let twice = [
            once[0],
            StepWatch {
                goal: Some("assemble_run"),
                busy: false,
                failed: true,
                on_this_request: true,
            },
        ];
        let blocked = production_goal_block("assemble_run", &twice);
        assert!(
            blocked
                .is_some_and(|reason| reason.contains("GOAL_RETRY_EXHAUSTED"))
        );
    }

    #[test]
    fn an_older_request_does_not_spend_this_retry() {
        let steps = [
            StepWatch {
                goal: Some("plan_open"),
                busy: false,
                failed: true,
                on_this_request: false,
            },
            StepWatch {
                goal: Some("plan_open"),
                busy: false,
                failed: true,
                on_this_request: false,
            },
        ];
        assert_eq!(production_goal_block("plan_open", &steps), None);
    }
}
