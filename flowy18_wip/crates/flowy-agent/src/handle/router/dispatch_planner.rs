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
    if req.requires_existing_project {
        base = crate::delivery::hash_bytes(
            format!("{base}\nrequires_existing_project").as_bytes(),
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
        .map(|path| {
            crate::handle::workspace_lock::normalize_target_file_key(path)
                .unwrap_or_else(|| path.trim().replace('\\', "/"))
        })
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum DispatchStage {
    Single,
    Prerequisite,
    Final,
}

pub(super) fn stamped_fingerprint(
    payload: &str,
    goal_key: &str,
    completes_request: bool,
    tracks_goal: bool,
) -> String {
    let kind = match (completes_request, tracks_goal) {
        (false, _) => "step",
        (true, true) => "final",
        (true, false) => "single",
    };
    format!("dispatch-v2:{kind}:{goal_key}:{payload}")
}

/// Goal membership is fixed at acceptance. Older prerequisites may later
/// leave the journal, and a standalone request can predate a new goal.
fn dispatch_stamp(
    receipt: &flowy_agent_core::AcceptedMessage,
) -> Option<(DispatchStage, &str)> {
    let stamp = receipt
        .dispatch_fingerprint
        .as_deref()?
        .strip_prefix("dispatch-v2:")?;
    let (kind, rest) = stamp.split_once(':')?;
    let (key, payload) = rest.split_once(':')?;
    let stage = match kind {
        "step" => DispatchStage::Prerequisite,
        "final" => DispatchStage::Final,
        "single" => DispatchStage::Single,
        _ => return None,
    };
    (key.len() == 64 && payload.len() == 64).then_some((stage, key))
}

/// Use the goal accepted for this receipt. A later dispatch can already
/// have changed the Worker's current capability without claiming a turn.
pub(in crate::handle) fn receipt_has_tool_goal(
    worker: &SessionRecord,
    receipt: &flowy_agent_core::AcceptedMessage,
    capability: &str,
) -> bool {
    let Some((_, key)) = dispatch_stamp(receipt) else {
        return false;
    };
    let scope = super::ownership_guard::EffectiveDispatchScope {
        origin: worker.origin.clone(),
        workspace: worker
            .workspace
            .as_ref()
            .map(|ws| crate::AgentWorkspace::for_root(ws.root.clone())),
        confirmed_scope: true,
    };
    let goal = DispatchWorkRequest {
        goal_capability: Some(capability.to_owned()),
        ..Default::default()
    };
    dispatch_goal_key(&goal, &scope).is_ok_and(|candidate| candidate == key)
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
    if !out.is_empty() || crate::verify::forbids_file_outputs(&req.brief) {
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

fn register_dispatch(
    record: &mut SessionRecord,
    receipt: &flowy_agent_core::AcceptedMessage,
    worker_id: &str,
    completes_request: bool,
    reopen_missing: bool,
) -> bool {
    let Some(origin) = receipt.origin_message_id.as_ref() else {
        return false;
    };
    let goal = record
        .open_goals
        .iter_mut()
        .find(|goal| goal.origin_message_id == *origin);
    let step = || flowy_agent_core::GoalStep {
        work_id: worker_id.to_owned(),
        receipt_id: Some(receipt.id.clone()),
        revision_receipt_id: None,
        task_version: receipt.expected_task_version,
        completes_request,
        brief_hash: brief_fingerprint(&receipt.text),
        brief_preview: receipt.text.trim().chars().take(180).collect(),
        failure_sig: None,
        displaced_result: None,
    };
    if let Some(goal) = goal {
        if goal.phase != GoalPhase::Active
            || goal
                .steps
                .iter()
                .any(|s| s.receipt_id.as_ref() == Some(&receipt.id))
        {
            return false;
        }
        goal.continuations_used = goal.continuations_used.saturating_add(1);
        goal.steps.push(step());
        return true;
    }
    if completes_request && !reopen_missing {
        return false;
    }
    let objective = record
        .messages
        .iter()
        .find(|msg| &msg.id == origin)
        .map_or_default(flowy_agent_core::Message::text);
    record.open_goals.push(OpenGoal {
        origin_message_id: origin.clone(),
        objective: objective.chars().take(2_000).collect(),
        phase: GoalPhase::Active,
        continuations_used: 0,
        budget: flowy_agent_core::GOAL_CONTINUATION_BUDGET,
        steps: vec![step()],
        continued_through_work_id: None,
        continued_through_receipt_id: None,
    });
    true
}

/// Old active goals predate per-step receipt ids. Upgrade only a unique
/// journal entry with matching ownership and worker-side attribution.
fn bind_legacy_steps(
    record: &mut SessionRecord,
    receipts: &[flowy_agent_core::AcceptedMessage],
    workers: &[SessionRecord],
) -> bool {
    let mut changed = false;
    for goal in &mut record.open_goals {
        if goal.phase != GoalPhase::Active {
            continue;
        }
        for step in &mut goal.steps {
            if step.receipt_id.is_some() {
                continue;
            }
            changed = true;
            let mut matches = receipts.iter().filter(|r| {
                r.strict_target
                    && !r.cancelled
                    && dispatch_stamp(r).is_none()
                    && r.router_session_id.as_ref() == Some(&record.id)
                    && r.origin_message_id.as_ref()
                        == Some(&goal.origin_message_id)
                    && r.target_session_id.as_ref().or(r.session_hint.as_ref())
                        == Some(&step.work_id)
                    && brief_fingerprint(&r.text) == step.brief_hash
                    && workers.iter().any(|worker| {
                        worker.id == step.work_id
                            && worker
                                .receipt_attributions
                                .get(&r.id)
                                .is_some_and(|a| {
                                    a.receipt_id.as_ref() == Some(&r.id)
                                        && a.origin_message_id
                                            == r.origin_message_id
                                        && a.router_session_id
                                            == r.router_session_id
                                })
                    })
            });
            let (Some(receipt), None) = (matches.next(), matches.next()) else {
                goal.phase = GoalPhase::Blocked;
                break;
            };
            step.receipt_id = Some(receipt.id.clone());
            step.failure_sig = None;
            step.task_version = receipt.expected_task_version;
            if goal.continued_through_work_id.as_ref() == Some(&step.work_id) {
                goal.continued_through_receipt_id = Some(receipt.id.clone());
                goal.continued_through_work_id = None;
            }
        }
    }
    changed
}

/// Settlement includes both informational caveats copied from the body and
/// missing deliverables in the displayed result. A verified file can carry
/// the former without reopening its task. Actual shortages persist as
/// Partial on the submission, even if other files have been delivered.
pub(in crate::handle) fn single_step_gap(
    worker: &SessionRecord,
    result: &flowy_agent_core::QuestionResultRecord,
) -> bool {
    if result.missing_items.is_empty() {
        return false;
    }
    let delivered = !result.is_error
        && !result.artifact_ids.is_empty()
        && result.submission_id.as_ref().is_some_and(|sub| {
            worker.submission_revisions.get(sub)
                == Some(&result.contract_revision)
                && matches!(
                    worker.submission_outcomes.get(sub),
                    Some(flowy_agent_core::SubmissionOutcome::Completed)
                )
        });
    !delivered
}

/// Resume interrupted registration from accepted work in journal order.
/// This is also the only place a single final dispatch opens a goal: once
/// the host has committed a concrete gap on that exact submission.
pub(in crate::handle) fn recover_goal_steps(
    record: &mut SessionRecord,
    receipts: &[flowy_agent_core::AcceptedMessage],
    workers: &[SessionRecord],
) -> bool {
    let mut changed = bind_legacy_steps(record, receipts, workers);
    for receipt in receipts {
        if receipt.router_session_id.as_ref() != Some(&record.id)
            || receipt.cancelled
            || !receipt.strict_target
        {
            continue;
        }
        let (Some(origin), Some(id), Some((stage, _))) = (
            receipt.origin_message_id.as_ref(),
            receipt
                .target_session_id
                .as_ref()
                .or(receipt.session_hint.as_ref()),
            dispatch_stamp(receipt),
        ) else {
            continue;
        };
        let Some(worker) = workers.iter().find(|w| {
            w.id == *id
                && w.worker_provenance
                    == flowy_agent_core::WorkerProvenance::Interactive
                && !w.xlsx_preflight
        }) else {
            continue;
        };
        let missing = record.question_results.iter().any(|result| {
            result.worker_id == *id
                && result.origin_message_id.as_ref() == Some(origin)
                && result.receipt_id.as_ref() == Some(&receipt.id)
                && result.submission_id.is_some()
                && result.submission_id == receipt.submission_id
                && single_step_gap(worker, result)
        });
        if stage != DispatchStage::Single || missing {
            changed |= register_dispatch(
                record,
                receipt,
                id,
                stage != DispatchStage::Prerequisite,
                missing,
            );
        }
    }
    changed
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
        (receipt.attempts == 1
            || receipt.submission_id.is_some()
            || attr.attempt_id.is_some())
            && attr.receipt_id.as_ref() == Some(&receipt.id)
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
    let receipts = queue
        .non_cancelled_work_receipts(Some(&parent.id))
        .map_err(|_| "STORAGE_ERROR")?;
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

    #[test]
    fn production_goal_gate_and_open_goal_recovery_keep_completed_work_and_isolate_routers()
     {
        use super::{
            DispatchWorkRequest, dispatch_goal_key, gate_same_production_goal,
        };
        use crate::config::LlmConfig;
        use crate::handle::{AgentHandle, lock, now_ms};
        use flowy_agent_core::{
            AcceptanceQueue, ContentBlock, Message, MessageSource, Role,
            SessionOrigin, SubmissionOutcome, WorkAccessMode,
        };

        let dir = tempfile::tempdir().unwrap();
        let handle = AgentHandle::with_config(
            dir.path().to_path_buf(),
            LlmConfig::default(),
        );
        handle.set_autonomous_drain(false);
        let r1 = handle.create_router_session().unwrap();
        let r2 = handle.create_router_session().unwrap();
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let origin = "submission-origin-prod-goal";
        for router in [&r1, &r2] {
            assert!(
                engine
                    .append_message(
                        router,
                        Message {
                            id: origin.to_owned(),
                            role: Role::User,
                            source: MessageSource::User,
                            content: vec![ContentBlock::text("assemble video")],
                            display_text: None,
                            dispatch_receipt_id: None,
                            turn_id: None,
                            submission: None,
                        },
                    )
                    .unwrap()
            );
        }

        let queue = AcceptanceQueue::new(dir.path().to_path_buf());
        for i in 0..30_u64 {
            let noise = queue.accept(None, "cancelled noise", 1 + i).unwrap();
            assert!(queue.cancel(&noise.id, 1 + i).unwrap());
        }

        for (idx, (req_id, brief)) in [
            ("fail-1", "first assemble attempt"),
            ("fail-2", "second assemble attempt"),
        ]
        .into_iter()
        .enumerate()
        {
            let sent = handle
                .inner
                .dispatch_work_from_router(
                    &r1,
                    DispatchWorkRequest {
                        brief: brief.to_owned(),
                        requested_mode: Some(WorkAccessMode::ReadOnly),
                        goal_capability: Some("assemble_run".to_owned()),
                        request_id: Some(req_id.to_owned()),
                        caller_submission_id: Some(origin.to_owned()),
                        completes_request: false,
                        ..Default::default()
                    },
                )
                .unwrap();
            let attempt = format!("att-fail-{idx}");
            let sub = format!("submission-fail-{idx}");
            queue
                .take(&sent.receipt_id, &attempt, now_ms(), 60_000)
                .unwrap()
                .unwrap();
            assert!(
                queue
                    .bind(
                        &sent.receipt_id,
                        &attempt,
                        &sent.work_id,
                        &sub,
                        now_ms()
                    )
                    .unwrap()
            );
            assert!(
                queue
                    .complete(&sent.receipt_id, &attempt, now_ms())
                    .unwrap()
            );
            let mut worker = engine.session(&sent.work_id).unwrap();
            let mut attr =
                worker.receipt_attributions[&sent.receipt_id].clone();
            attr.attempt_id = Some(attempt);
            worker.submission_attributions.insert(sub.clone(), attr);
            worker.submission_outcomes.insert(
                sub,
                SubmissionOutcome::Failed {
                    message: "tool failed".to_owned(),
                },
            );
            engine.insert_session(worker).unwrap();
        }

        let req = DispatchWorkRequest {
            brief: "third assemble attempt".to_owned(),
            requested_mode: Some(WorkAccessMode::ReadOnly),
            goal_capability: Some("assemble_run".to_owned()),
            caller_submission_id: Some(origin.to_owned()),
            ..Default::default()
        };
        let scope = super::super::ownership_guard::EffectiveDispatchScope {
            origin: SessionOrigin::Home,
            workspace: None,
            confirmed_scope: true,
        };
        let goal_key = dispatch_goal_key(&req, &scope).unwrap();

        let parent_r1 = engine.session(&r1).unwrap();
        let blocked = gate_same_production_goal(
            &engine,
            &parent_r1,
            &queue,
            Some(origin),
            &req,
            &goal_key,
        );
        assert!(
            blocked
                .err()
                .is_some_and(|reason| reason.contains("GOAL_RETRY_EXHAUSTED"))
        );

        // Cross-router isolation: `r2` is unaffected by `r1`'s completed failures.
        let parent_r2 = engine.session(&r2).unwrap();
        assert_eq!(
            gate_same_production_goal(
                &engine,
                &parent_r2,
                &queue,
                Some(origin),
                &req,
                &goal_key,
            ),
            Ok(())
        );

        // `recover_open_goals` rebuilds completed non-cancelled work steps despite cancelled noise.
        engine
            .update_open_goals(&r1, |record| {
                record.open_goals.clear();
                true
            })
            .unwrap();
        assert_eq!(engine.session(&r1).unwrap().open_goals.len(), 0);
        handle.inner.recover_open_goals(&engine);
        let recovered_r1 = engine.session(&r1).unwrap();
        assert_eq!(recovered_r1.open_goals.len(), 1);
        assert_eq!(recovered_r1.open_goals[0].steps.len(), 2);
        assert_eq!(engine.session(&r2).unwrap().open_goals.len(), 0);
    }
}
