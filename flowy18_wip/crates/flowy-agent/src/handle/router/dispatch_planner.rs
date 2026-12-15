//! Dispatch fingerprinting, expected deliverable resolution, open-goal gating, and argument parsing.

use flowy_agent_core::{
    Engine, GoalPhase, OpenGoal, SessionRecord, WorkAccessMode,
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
    let base = dispatch_fingerprint_with_dependency(
        "dispatch",
        req.target_work_id.as_deref(),
        req.requested_mode,
        brief,
        &req.target_object_ids,
        req.dependency.as_ref(),
        expected_deliverables,
    );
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
    parent: &SessionRecord,
    live_assistant_texts: &[String],
    req: &DispatchWorkRequest,
) -> Vec<flowy_agent_core::RequiredDeliverable> {
    let mut out = crate::verify::parse_deliverable_specs(&req.expected_files);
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
    if !out.is_empty() {
        if trace {
            for item in &out {
                record("explicit", item);
            }
        }
        return out;
    }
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

fn text_promises_file(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "生成", "保存", "导出", "写入", "交付", "output", "save", "write",
        "create", "export", "deliver",
    ]
    .iter()
    .any(|key| lower.contains(key))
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
