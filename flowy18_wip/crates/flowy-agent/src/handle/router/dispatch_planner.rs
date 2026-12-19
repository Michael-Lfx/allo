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

/// A journal entry must identify both a replay of one call and a retry of
/// the same work. Only the latter survives changes of caller key, worker,
/// or instructions. Keep the original payload digest for legacy lookups.
pub(super) fn dispatch_goal_key(
    req: &DispatchWorkRequest,
    scope: &super::ownership_guard::EffectiveDispatchScope,
) -> Result<String, &'static str> {
    let scope = super::space_state::canonical_context_scope_key(
        &scope.origin,
        scope.workspace.as_ref().map(|ws| ws.root.as_path()),
    )
    .ok_or("WORK_SCOPE_DENIED")?;
    let mut objects = req.target_object_ids.clone();
    objects.sort_unstable();
    objects.dedup();
    let mut paths: Vec<_> = req
        .expected_files
        .iter()
        .map(|path| path.trim().replace('\\', "/"))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    let goal = serde_json::to_vec(&(
        scope,
        req.goal_capability.as_deref().map(str::trim),
        objects,
        paths,
    ))
    .map_err(|_| "INVALID_ARGS")?;
    Ok(crate::delivery::hash_bytes(&goal))
}

pub(super) fn stamped_fingerprint(
    payload: &str,
    goal_key: &str,
    completes_request: bool,
) -> String {
    let kind = if completes_request { "final" } else { "step" };
    format!("dispatch-v2:{kind}:{goal_key}:{payload}")
}

/// Parsed only from host-written dispatch records. In particular revisions,
/// resumes and pre-v2 receipts do not imply permission to finish a request.
pub(in crate::handle) fn dispatch_stamp(
    receipt: &flowy_agent_core::AcceptedMessage,
) -> Option<(bool, &str)> {
    let stamp = receipt
        .dispatch_fingerprint
        .as_deref()?
        .strip_prefix("dispatch-v2:")?;
    let (kind, rest) = stamp.split_once(':')?;
    let (key, payload) = rest.split_once(':')?;
    let completes = match kind {
        "step" => false,
        "final" => true,
        _ => return None,
    };
    (key.len() == 64 && payload.len() == 64).then_some((completes, key))
}

fn push_unique_deliverable(
    out: &mut Vec<flowy_agent_core::RequiredDeliverable>,
    item: flowy_agent_core::RequiredDeliverable,
) {
    if item.filename.as_deref().is_some_and(|name| {
        flowy_agent_core::is_scratch_deliverable_name(name, "")
    }) {
        return;
    }
    let dup = out.iter().any(|existing| {
        existing.extension.eq_ignore_ascii_case(&item.extension)
            && match (&existing.filename, &item.filename) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                (None | Some(_), None) => true,
                (None, Some(_)) => false,
            }
    });
    if dup {
        return;
    }
    if let Some(name) = &item.filename
        && let Some(slot) = out.iter_mut().find(|e| {
            e.filename.is_none()
                && e.extension.eq_ignore_ascii_case(&item.extension)
        })
    {
        slot.filename = Some(name.clone());
        return;
    }
    out.push(item);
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

/// General-Agent deliverable resolution: prefers explicit `expected_files`,
/// falling back to filenames promised in `req.brief` and the active router turn
/// when the dispatch is outside Creation Desk opus context.
pub(super) fn resolve_dispatch_expected_deliverables_with_fallback(
    parent: &SessionRecord,
    live_assistant_texts: &[String],
    req: &DispatchWorkRequest,
) -> Vec<flowy_agent_core::RequiredDeliverable> {
    let mut out = resolve_dispatch_expected_deliverables(req);
    if !out.is_empty() {
        return out;
    }
    let trace = crate::handle::gate_trace::enabled();
    let record = |source, item: &flowy_agent_core::RequiredDeliverable| {
        if trace {
            crate::handle::gate_trace::dispatch(
                req.caller_submission_id.as_deref(),
                req.call_id.as_deref(),
                source,
                item,
            );
        }
    };
    let brief = req.brief.trim();
    if text_promises_file(brief) {
        for item in
            crate::verify::BriefContract::from_brief(brief).required_items
        {
            record("brief", &item);
            push_unique_deliverable(&mut out, item);
        }
    }
    let mut assistant_prose: Vec<String> = live_assistant_texts.to_vec();
    if let Some(sub) = req.caller_submission_id.as_deref().map(str::trim)
        && !sub.is_empty()
        && let Some(start) = parent
            .messages
            .iter()
            .position(|m| m.role == flowy_agent_core::Role::User && m.id == sub)
    {
        for msg in parent.messages[start + 1..]
            .iter()
            .take_while(|m| m.role != flowy_agent_core::Role::User)
        {
            if msg.role == flowy_agent_core::Role::Assistant {
                assistant_prose.push(msg.text());
            }
        }
    }
    for text in assistant_prose {
        if !text_promises_file(&text) {
            continue;
        }
        for fname in crate::verify::extract_explicit_filenames(&text) {
            let Some(ext) = std::path::Path::new(&fname)
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
            else {
                continue;
            };
            let item = flowy_agent_core::RequiredDeliverable {
                filename: Some(fname),
                extension: ext,
            };
            record("assistant", &item);
            push_unique_deliverable(&mut out, item);
        }
    }
    out
}

fn text_promises_file(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "生成", "保存", "导出", "写入", "交付", "output", "save", "write",
        "create", "export", "deliver",
    ]
    .iter()
    .any(|key| lower.contains(key))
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

fn receipt_failed(
    receipt: &flowy_agent_core::AcceptedMessage,
    worker: &SessionRecord,
) -> bool {
    if !(receipt.dead || receipt.completed_at_ms.is_some()) {
        return false;
    }
    worker.submission_attributions.iter().any(|(id, attr)| {
        attr.receipt_id.as_ref() == Some(&receipt.id)
            && attr.router_session_id == receipt.router_session_id
            && attr.origin_message_id == receipt.origin_message_id
            && receipt
                .submission_id
                .as_ref()
                .is_none_or(|bound| bound == id)
            && attr.attempt_id.as_ref().is_none_or(|attempt| {
                Some(attempt) == receipt.last_attempt_id.as_ref()
            })
            && matches!(
                worker.submission_outcomes.get(id),
                Some(flowy_agent_core::SubmissionOutcome::Failed { .. })
            )
    })
}

pub(super) fn gate_same_production_goal(
    engine: &Engine,
    parent: &SessionRecord,
    queue: &flowy_agent_core::AcceptanceQueue,
    origin: Option<&str>,
    req: &DispatchWorkRequest,
    goal_key: &str,
) -> Result<(), &'static str> {
    let Some(goal) = req
        .goal_capability
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Ok(());
    };
    let receipts = queue.all().map_err(|_| "STORAGE_ERROR")?;
    let children = engine.child_sessions(&parent.id);
    let by_id: std::collections::BTreeMap<_, _> =
        children.iter().map(|child| (&child.id, child)).collect();
    let mut watches = Vec::new();
    for receipt in &receipts {
        if receipt.router_session_id.as_ref() != Some(&parent.id)
            || receipt.cancelled
            || !receipt.strict_target
        {
            continue;
        }
        let Some(worker_id) = receipt
            .target_session_id
            .as_ref()
            .or(receipt.session_hint.as_ref())
        else {
            continue;
        };
        let Some(worker) = by_id.get(worker_id) else {
            continue;
        };
        if let Some((_, key)) = dispatch_stamp(receipt) {
            if key != goal_key {
                continue;
            }
        } else {
            // A legacy receipt has no capability snapshot. Only use an
            // unambiguous contract, never the latest goal of a reused worker.
            if worker.receipt_attributions.len() != 1
                || !worker.receipt_attributions.contains_key(&receipt.id)
                || worker
                    .work_contract
                    .as_ref()
                    .and_then(|contract| contract.goal_capability.as_deref())
                    != Some(goal)
                || !req.target_object_ids.is_empty()
                || receipt.expected_write_paths != req.expected_files
            {
                continue;
            }
        }
        let on_this_request =
            origin.is_some() && receipt.origin_message_id.as_deref() == origin;
        if on_this_request
            && (receipt.needs_verification || receipt.quarantined)
        {
            return Err("notice.retry_needs_verification");
        }
        let terminal = receipt.dead || receipt.completed_at_ms.is_some();
        watches.push(StepWatch {
            goal: Some(goal),
            busy: !terminal
                && (worker.status.is_busy()
                    || worker.status == TurnState::WaitingForUser
                    || receipt.lease.is_some()),
            failed: on_this_request && receipt_failed(receipt, worker),
            on_this_request,
        });
    }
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
