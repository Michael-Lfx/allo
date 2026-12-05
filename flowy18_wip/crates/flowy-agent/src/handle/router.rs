//! Session-level lightweight Router tools, child Work summaries, ownership
//! validation, idempotent dispatch, and bounded read-only status header.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, AttachmentReference, BranchHeartbeat,
    ContextReference, CorrectionStatus, DependencyMode, DisambiguationOption,
    DispatchOrigin, DispatchRecord, Engine, FactStatus, GoalPhase,
    ObjectVerifyState, OpenGoal, PendingCard, PreToolDecision, PreToolHook,
    PromptSubmission, ReceiptState, SessionOrigin, SessionRecord, SessionRole,
    SessionWorkspace, SkillInvocationRef, StopHandoffManifest,
    SubmissionAttribution, SubmissionOutcome, TrackedObject, TrackedObjectKind,
    TurnState, WorkAccessMode, WorkDependencySpec, brief_fingerprint,
    tools::{ToolDefinition, ToolRegistry},
    types::{CancelToken, ToolCallArgs, ToolExecutionResult, ToolRunContext},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    AgentRuntime, AgentUpdate, ChatLine, ChatProjection, ContentBlock,
    LiveSessionState, MessageSource, Ordering, RouterTurnSubmissionContext,
    ScopedFileEditLock, TurnStatus, WorkspaceTargetCandidate, lock,
    log_storage_io_error, next_stamp, normalize_skill_invocations, now_ms,
    persist_index,
};

/// Hard character budget for the Router read-only child-Work status header.
const MAX_STATUS_HEADER_CHARS: usize = 900;
/// Maximum recent child Works projected into the Router read-only header.
const MAX_HEADER_WORKS: usize = 8;
const MAX_ROUTER_PROVIDER_HINTS: usize = 8;
const MAX_ROUTER_PROVIDER_HINT_CHARS: usize = 160;
const MAX_ROUTER_PROVIDER_TOTAL_CHARS: usize = 600;
const MAX_INLINE_FULL_TEXT_BYTES: usize = 64 * 1024;

/// Structured result returned by `dispatch_work` and `revise_work`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchWorkResult {
    pub work_id: String,
    pub receipt_id: String,
    pub status: String,
    pub access_mode: WorkAccessMode,
    pub deduplicated: bool,
}

/// Structured result returned by `stop_router_reply` and `cancel_work`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopWorkResult {
    pub work_id: String,
    pub outcome: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cancelled_receipt_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub committed_artifact_ids: Vec<String>,
}

/// Lifecycle state of one child Worker (or folded root task) in [`ChildWorkSummary`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChildWorkState {
    Running,
    Verifying,
    Stopping,
    AwaitingApproval,
    NeedsVerification,
    Retrying,
    Queued,
    Failed,
    Stopped,
    Partial,
    Delivered,
    Completed,
    #[default]
    Idle,
}

impl ChildWorkState {
    /// Canonical `snake_case` wire and diagnostic name for this state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::Stopping => "stopping",
            Self::AwaitingApproval => "awaiting_approval",
            Self::NeedsVerification => "needs_verification",
            Self::Retrying => "retrying",
            Self::Queued => "queued",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Partial => "partial",
            Self::Delivered => "delivered",
            Self::Completed => "completed",
            Self::Idle => "idle",
        }
    }
}

/// Authoritative host summary of one Worker child session owned by a Router.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildWorkSummary {
    pub work_id: String,
    pub root_session_id: String,
    pub title: String,
    pub access_mode: WorkAccessMode,
    pub origin: SessionOrigin,
    pub workspace_root: Option<PathBuf>,
    pub state: ChildWorkState,
    pub turn_status: TurnStatus,
    pub contract_revision: Option<u32>,
    pub heartbeat: Option<BranchHeartbeat>,
    pub pending_cards: Vec<PendingCard>,
    pub delivered_artifact_ids: Vec<String>,
    pub verified_passed: bool,
    pub missing_items: Vec<String>,
    pub objects: Vec<TrackedObject>,
    pub last_stop_handoff: Option<StopHandoffManifest>,
    pub updated_at: u64,
}

/// Pending interactive card routed to a root conversation (either owned by the
/// Router itself or surfaced from one of its child Workers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutedPendingCard {
    pub root_session_id: String,
    pub owner_session_id: String,
    pub owner_role: SessionRole,
    pub card: PendingCard,
}

/// Parsed request handed from the `dispatch_work` tool to [`AgentRuntime`].
#[derive(Clone, Debug)]
pub(super) struct DispatchWorkRequest {
    pub(super) brief: String,
    pub(super) requested_mode: Option<WorkAccessMode>,
    pub(super) target_work_id: Option<String>,
    pub(super) target_object_ids: Vec<String>,
    pub(super) expected_files: Vec<String>,
    pub(super) request_id: Option<String>,
    pub(super) call_id: Option<String>,
    pub(super) caller_submission_id: Option<String>,
    pub(super) dependency: Option<WorkDependencySpec>,
    /// False when this worker is only a prerequisite of the user request.
    /// Omitted tool arguments default to true so a single-step dispatch stays one step.
    pub(super) completes_request: bool,
    pub(super) inherited_skills: Vec<SkillInvocationRef>,
    pub(super) context_references: Vec<ContextReference>,
    pub(super) authorized_attachments: Vec<AttachmentReference>,
}

impl Default for DispatchWorkRequest {
    fn default() -> Self {
        Self {
            brief: String::new(),
            requested_mode: None,
            target_work_id: None,
            target_object_ids: Vec::new(),
            expected_files: Vec::new(),
            request_id: None,
            call_id: None,
            caller_submission_id: None,
            dependency: None,
            completes_request: true,
            inherited_skills: Vec::new(),
            context_references: Vec::new(),
            authorized_attachments: Vec::new(),
        }
    }
}

/// Verify that `worker_id` exists, has [`SessionRole::Worker`], and belongs to
/// `router_id` (enforcing strict cross-root isolation).
pub(super) fn verify_child_ownership(
    engine: &Engine,
    router_id: &str,
    worker_id: &str,
) -> Result<SessionRecord, &'static str> {
    let Some(worker) = engine.session(worker_id) else {
        return Err("WORK_NOT_FOUND");
    };
    if worker.role != SessionRole::Worker
        || worker.root_session_id.as_deref() != Some(router_id)
    {
        return Err("WORK_OWNERSHIP_DENIED");
    }
    Ok(worker)
}

/// Map every `object_id` in `object_ids` to its owning child Worker under
/// `router_id`, rejecting unknown or cross-root object IDs fail-closed.
pub(super) fn resolve_owned_objects(
    engine: &Engine,
    router_id: &str,
    object_ids: &[String],
) -> Result<BTreeMap<String, String>, &'static str> {
    if object_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let children = engine.child_sessions(router_id);
    let mut owners = BTreeMap::new();
    for oid in object_ids {
        let owner = children.iter().find_map(|child| {
            child
                .work_contract
                .as_ref()
                .and_then(|wc| wc.find_object(oid))
                .map(|_| child.id.clone())
        });
        let Some(worker_id) = owner else {
            return Err("OBJECT_OWNERSHIP_DENIED");
        };
        owners.insert(oid.clone(), worker_id);
    }
    Ok(owners)
}

/// Locate which `(session_id, effective_root_id)` owns `object_id` anywhere in
/// the engine so `ask_user_choice` can reject foreign-root object references.
fn find_object_owner_globally(
    engine: &Engine,
    object_id: &str,
) -> Option<(String, String)> {
    engine.with_sessions(|records| {
        records.iter().find_map(|rec| {
            rec.work_contract
                .as_ref()
                .and_then(|wc| wc.find_object(object_id))
                .map(|_| {
                    (rec.id.clone(), rec.effective_root_session_id().to_owned())
                })
        })
    })
}

/// Compute a canonical SHA-256 fingerprint for idempotent dispatch / revise
/// requests (AWS idempotency-key semantics).
pub(super) fn dispatch_fingerprint(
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

fn dispatch_fingerprint_for_request(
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

fn resolve_dispatch_expected_deliverables(
    parent: &SessionRecord,
    live_assistant_texts: &[String],
    req: &DispatchWorkRequest,
) -> Vec<flowy_agent_core::RequiredDeliverable> {
    let mut out = crate::verify::parse_deliverable_specs(&req.expected_files);
    let brief = req.brief.trim();
    if text_promises_file(brief) {
        for item in
            crate::verify::BriefContract::from_brief(brief).required_items
        {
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
            push_unique_deliverable(
                &mut out,
                flowy_agent_core::RequiredDeliverable {
                    filename: Some(fname),
                    extension: ext,
                },
            );
        }
    }
    out
}

fn gate_open_goal_dispatch(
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

fn record_goal_step(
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

fn validate_dependency_spec(
    engine: &Engine,
    router_id: &str,
    target_worker_id: Option<&str>,
    dep: &WorkDependencySpec,
) -> Result<(), &'static str> {
    if dep.depends_on_work_id.trim().is_empty() {
        return Err("INVALID_ARGS");
    }
    if dep.mode == DependencyMode::PinnedVersion
        && dep.pinned_version.is_none_or(|v| v == 0)
    {
        return Err("INVALID_ARGS");
    }
    if dep.mode == DependencyMode::CurrentValid && dep.pinned_version.is_some()
    {
        return Err("INVALID_ARGS");
    }
    verify_child_ownership(engine, router_id, &dep.depends_on_work_id)?;
    if let Some(worker_id) = target_worker_id {
        if worker_id == dep.depends_on_work_id {
            return Err("INVALID_ARGS");
        }
        let mut cur = dep.depends_on_work_id.clone();
        for _ in 0..32 {
            let Some(rec) = engine.session(&cur) else {
                break;
            };
            let Some(next_dep) = rec.dependency else {
                break;
            };
            if next_dep.depends_on_work_id == worker_id {
                return Err("INVALID_ARGS");
            }
            cur = next_dep.depends_on_work_id;
        }
    }
    Ok(())
}

fn parse_work_access_mode(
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

fn next_choice_card_id(now: u64) -> String {
    format!("choice-{now}-{}", next_stamp())
}

fn arg_str<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).map_or("", str::trim)
}

fn arg_opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Build the Router's dedicated [`PreToolHook`] intercepting `ask_user_choice`
/// and suspending the turn immediately (`PreToolDecision::SuspendWithCard`).
pub(super) fn build_router_pre_tool_hook(
    harness: Weak<AgentRuntime>,
    router_id: String,
) -> PreToolHook {
    Arc::new(move |_call_id: &str, tool_name: &str, args: &Value| {
        if tool_name != "ask_user_choice" {
            return PreToolDecision::Allow;
        }
        let prompt = arg_str(args, "prompt");
        if prompt.is_empty() {
            return PreToolDecision::Deny {
                reason: "INVALID_ARGS: ask_user_choice requires a non-empty `prompt`".to_owned(),
            };
        }
        let impact_boundary = arg_opt_str(args, "impact_boundary")
            .unwrap_or_else(|| {
                "仅执行你确认的选项，未选对象保持原样".to_owned()
            });
        let allow_multi = args
            .get("allow_multi")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let Some(raw_options) = args.get("options").and_then(Value::as_array)
        else {
            return PreToolDecision::Deny {
                reason: "INVALID_ARGS: ask_user_choice requires a non-empty `options` array".to_owned(),
            };
        };
        if raw_options.is_empty() {
            return PreToolDecision::Deny {
                reason:
                    "INVALID_ARGS: ask_user_choice `options` must not be empty"
                        .to_owned(),
            };
        }
        let engine = harness.upgrade().and_then(|h| lock(&h.engine).clone());
        let mut seen_ids = BTreeSet::new();
        let mut options = Vec::with_capacity(raw_options.len());
        for raw in raw_options {
            let object_id = arg_str(raw, "object_id");
            let label = arg_str(raw, "label");
            if object_id.is_empty() || label.is_empty() {
                return PreToolDecision::Deny {
                    reason: "INVALID_ARGS: each option requires non-empty `object_id` and `label`".to_owned(),
                };
            }
            if !seen_ids.insert(object_id.to_owned()) {
                return PreToolDecision::Deny {
                    reason: format!(
                        "INVALID_ARGS: duplicate option object_id `{object_id}`"
                    ),
                };
            }
            if let Some(eng) = &engine {
                if super::target_scope::is_candidate_id(object_id) {
                    let valid_cand = eng.session(&router_id).and_then(|rec| {
                        let cand = rec.target_candidates.get(object_id)?;
                        let ws_root = rec
                            .workspace
                            .as_ref()
                            .map(|w| w.root.clone())
                            .or_else(|| {
                                eng.child_sessions(&router_id)
                                    .into_iter()
                                    .find_map(|c| {
                                        c.target_candidates
                                            .contains_key(object_id)
                                            .then(|| {
                                                c.workspace
                                                    .as_ref()
                                                    .map(|w| w.root.clone())
                                            })
                                            .flatten()
                                    })
                            })?;
                        let current =
                            super::target_scope::verify_workspace_regular_file(
                                &ws_root,
                                &cand.rel_path,
                                None,
                            )
                            .ok()?;
                        current
                            .sha256
                            .eq_ignore_ascii_case(&cand.sha256)
                            .then_some(cand.clone())
                    });
                    if valid_cand.is_none() {
                        return PreToolDecision::Deny {
                            reason: format!(
                                "INVALID_TARGET_CANDIDATE: candidate `{object_id}` is missing, changed, or outside the current workspace"
                            ),
                        };
                    }
                } else if let Some((_, owner_root)) =
                    find_object_owner_globally(eng, object_id)
                    && owner_root != router_id
                {
                    return PreToolDecision::Deny {
                        reason: format!(
                            "OBJECT_OWNERSHIP_DENIED: option `{object_id}` belongs to another conversation"
                        ),
                    };
                }
            }
            let anchor_summary = raw
                .get("anchor_summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let extension = raw
                .get("extension")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let verified_label = engine
                .as_ref()
                .filter(|_| super::target_scope::is_candidate_id(object_id))
                .and_then(|eng| eng.session(&router_id))
                .and_then(|rec| {
                    rec.target_candidates
                        .get(object_id)
                        .map(|c| c.rel_path.clone())
                })
                .unwrap_or_else(|| label.to_owned());
            options.push(DisambiguationOption {
                object_id: object_id.to_owned(),
                label: verified_label,
                anchor_summary,
                extension,
            });
        }
        let now = now_ms();
        let card = PendingCard::Disambiguation {
            card_id: next_choice_card_id(now),
            created_at_ms: now,
            prompt: prompt.to_owned(),
            impact_boundary,
            options,
            allow_multi,
            dispatch_receipt_id: None,
            submission: None,
        };
        PreToolDecision::SuspendWithCard {
            card,
            reason: "USER_CHOICE_REQUIRED: awaiting explicit user selection"
                .to_owned(),
        }
    })
}

/// Assemble the Router's lightweight tool set.
///
/// - Normal Router turns expose only the 4 control tools (`dispatch_work`,
///   `query_work_status`, `control_work`, `ask_user_choice`).
/// - Automatic `[WorkEventBatch]` announcement turns physically strip
///   `dispatch_work`, `control_work`, and `ask_user_choice`, leaving only
///   read-only `query_work_status` to prevent failure-announcement retry storms.
pub(super) fn router_tool_registry(
    harness: Weak<AgentRuntime>,
    router_id: String,
    is_announcement: bool,
) -> ToolRegistry {
    let registry = ToolRegistry::new();
    registry.register(query_work_status_tool(
        Weak::clone(&harness),
        router_id.clone(),
        is_announcement,
    ));
    if !is_announcement {
        registry.register(dispatch_work_tool(
            Weak::clone(&harness),
            router_id.clone(),
        ));
        registry.register(control_work_tool(Weak::clone(&harness), router_id));
        registry.register(ask_user_choice_tool());
    }
    registry
}

pub(super) fn dispatch_work_tool(
    harness: Weak<AgentRuntime>,
    router_id: String,
) -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "dispatch_work",
        "Delegate a file, shell, verification, or multi-step task to an asynchronous Worker session. Returns immediately with work_id and receipt_id.",
        json!({
            "type": "object",
            "properties": {
                "brief": { "type": "string", "description": "Clear, self-contained task brief for the Worker. For ordinary news, search, and research questions, return findings in the chat reply; do not add file deliverables unless the user explicitly asks to create, save, or export a file. Default to 1-2 targeted web_search calls, synthesize after 5-8 dated sourced items, and use web_fetch only for 1-3 high-value pages unless the user explicitly requests exhaustive coverage. To read an existing .docx, .xlsx, or .pptx file, tell the Worker to call read_file on that path and return its Markdown. Do not prescribe shell, Python, pandoc, or unzip." },
                "mode": { "type": "string", "enum": ["read_only", "read_write"], "description": "Workspace access mode. Both modes include built-in `web_search` and `web_fetch`. `read_only` otherwise ONLY exposes `read_file`/`glob`/`grep` (no shell/curl/extensions) and can run concurrently. Reading an existing .docx, .xlsx, or .pptx file is `read_only` because `read_file` returns Markdown. Tasks needing shell commands, curl, extension/automation providers, file edits, or artifact creation MUST use `read_write` (even for read-only extension queries)." },
                "target_work_id": { "type": "string", "description": "Existing child Worker ID to continue (keeps original origin, workspace, and access_mode)." },
                "target_object_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional object IDs owned by child Workers to locate and target the exact owning Worker." },
                "expected_files": { "type": "array", "items": { "type": "string" }, "description": "Optional file deliverables explicitly requested by the user, including a follow-up export, to bind to this task's contract. Omit for questions, news searches, and research answered in chat; do not invent a file requirement. List only files this worker must create. Do not list files it should only read." },
                "completes_request": { "type": "boolean", "description": "True only when this worker's success finishes the user's request. Set false when this step is a prerequisite. The host then wakes a later turn that can dispatch the next step. Defaults to true when omitted." },
                "request_id": { "type": "string", "description": "Caller-supplied idempotency key preventing duplicate work creation on retries." },
                "depends_on_work_id": { "type": "string", "description": "Optional predecessor child Worker ID that this task depends on." },
                "dependency_mode": { "type": "string", "enum": ["current_valid", "pinned_version"], "description": "Dependency binding mode: `current_valid` (default, re-runs if predecessor revises before commit) or `pinned_version`." },
                "dependency_version": { "type": "integer", "minimum": 1, "description": "Required historical predecessor task version when `dependency_mode` is `pinned_version`." }
            },
            "required": ["brief"]
        }),
        move |args: ToolCallArgs, ctx: ToolRunContext| {
            let harness = Weak::clone(&harness);
            let router_id = router_id.clone();
            Box::pin(async move {
                let Some(harness) = harness.upgrade() else {
                    return ToolExecutionResult::error(
                        "HOST_UNAVAILABLE",
                        "agent host is shutting down",
                    );
                };
                let brief = arg_str(&args.arguments, "brief").to_owned();
                if brief.is_empty() {
                    return ToolExecutionResult::error(
                        "INVALID_ARGS",
                        "`brief` must be a non-empty string",
                    );
                }
                let requested_mode = match parse_work_access_mode(
                    args.arguments.get("mode").and_then(Value::as_str),
                ) {
                    Ok(mode) => mode,
                    Err(code) => {
                        return ToolExecutionResult::error(
                            code,
                            "`mode` must be `read_only` or `read_write`",
                        );
                    }
                };
                let target_work_id =
                    arg_opt_str(&args.arguments, "target_work_id");
                let target_object_ids: Vec<String> = args
                    .arguments
                    .get("target_object_ids")
                    .and_then(Value::as_array)
                    .map_or_default(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    });
                let expected_files: Vec<String> = args
                    .arguments
                    .get("expected_files")
                    .or_else(|| args.arguments.get("required_deliverables"))
                    .and_then(Value::as_array)
                    .map_or_default(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    });
                let completes_request =
                    match args.arguments.get("completes_request") {
                        None | Some(Value::Null) => true,
                        Some(Value::Bool(value)) => *value,
                        Some(_) => {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`completes_request` must be a boolean",
                            );
                        }
                    };
                let request_id = arg_opt_str(&args.arguments, "request_id");
                let depends_on_work_id =
                    arg_opt_str(&args.arguments, "depends_on_work_id");
                let dep_mode_raw =
                    arg_opt_str(&args.arguments, "dependency_mode");
                let dep_ver_val = args.arguments.get("dependency_version");
                let dependency = match depends_on_work_id {
                    None => {
                        if dep_mode_raw.is_some()
                            || dep_ver_val.is_some_and(|v| !v.is_null())
                        {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`dependency_mode` and `dependency_version` require `depends_on_work_id`",
                            );
                        }
                        None
                    }
                    Some(predecessor_id) => {
                        let mode = match dep_mode_raw.as_deref() {
                            None | Some("current_valid") => {
                                DependencyMode::CurrentValid
                            }
                            Some("pinned_version") => {
                                DependencyMode::PinnedVersion
                            }
                            Some(_) => {
                                return ToolExecutionResult::error(
                                    "INVALID_ARGS",
                                    "`dependency_mode` must be `current_valid` or `pinned_version`",
                                );
                            }
                        };
                        let parsed_ver = match dep_ver_val {
                            None | Some(Value::Null) => None,
                            Some(val) => match val
                                .as_u64()
                                .and_then(|n| u32::try_from(n).ok())
                                .filter(|n| *n >= 1)
                            {
                                Some(v) => Some(v),
                                None => {
                                    return ToolExecutionResult::error(
                                        "INVALID_ARGS",
                                        "`dependency_version` must be a positive integer >= 1",
                                    );
                                }
                            },
                        };
                        if mode == DependencyMode::PinnedVersion
                            && parsed_ver.is_none()
                        {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`dependency_version` is required when `dependency_mode` is `pinned_version`",
                            );
                        }
                        if mode == DependencyMode::CurrentValid
                            && parsed_ver.is_some()
                        {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`dependency_version` is only valid when `dependency_mode` is `pinned_version`",
                            );
                        }
                        Some(WorkDependencySpec {
                            depends_on_work_id: predecessor_id,
                            mode,
                            pinned_version: parsed_ver,
                        })
                    }
                };
                let call_id = (!args.call_id.trim().is_empty())
                    .then(|| args.call_id.trim().to_owned());
                let turn_submission =
                    ctx.submission_id.as_deref().map_or_default(|sub| {
                        harness.router_turn_submission_with_fallback(
                            &router_id, sub,
                        )
                    });
                let req = DispatchWorkRequest {
                    brief,
                    requested_mode,
                    target_work_id,
                    target_object_ids,
                    expected_files,
                    request_id,
                    call_id,
                    caller_submission_id: ctx.submission_id,
                    dependency,
                    completes_request,
                    inherited_skills: turn_submission.inherited_skills,
                    context_references: turn_submission.context_references,
                    authorized_attachments: turn_submission
                        .authorized_attachments,
                };
                let caller_sub_for_err = req.caller_submission_id.clone();
                let brief_for_err = req.brief.clone();
                let h = Arc::clone(&harness);
                let rid = router_id.clone();
                let h_err = Arc::clone(&harness);
                let rid_err = router_id.clone();
                match tokio::task::spawn_blocking(move || {
                    h.dispatch_work_from_router(&rid, req)
                })
                .await
                {
                    Ok(Ok(result)) => ToolExecutionResult::success_value(
                        serde_json::to_value(result)
                            .unwrap_or_else(|_| json!({})),
                    ),
                    Ok(Err(code))
                        if code == "AMBIGUOUS_TARGET_REQUIRES_CHOICE" =>
                    {
                        let cands: Vec<Value> = lock(&h_err.engine)
                            .as_ref()
                            .and_then(|eng| {
                                let rec = eng.session(&rid_err)?;
                                let origin_id = caller_sub_for_err
                                    .as_deref()
                                    .and_then(|sub| {
                                        eng.origin_message_id_for_submission(
                                            &rid_err, sub,
                                        )
                                    });
                                let origin_prompt = origin_id
                                    .as_deref()
                                    .and_then(|oid| {
                                        rec.messages.iter().find(|m| m.id == oid)
                                    })
                                    .map_or_default(
                                        flowy_agent_core::Message::text,
                                    );
                                let ws_root = rec
                                    .workspace
                                    .as_ref()
                                    .map(|w| w.root.clone())
                                    .or_else(|| {
                                        eng.child_sessions(&rid_err)
                                            .into_iter()
                                            .find_map(|child| {
                                                child
                                                    .workspace
                                                    .as_ref()
                                                    .map(|w| w.root.clone())
                                            })
                                    });
                                let fresh: Vec<WorkspaceTargetCandidate> = rec
                                    .target_candidates
                                    .values()
                                    .filter(|c| {
                                        origin_id.is_none()
                                            || c.origin_message_id.as_deref()
                                                == origin_id.as_deref()
                                    })
                                    .filter(|c| {
                                        ws_root.as_ref().is_none_or(|ws| {
                                            super::target_scope::verify_workspace_regular_file(
                                                ws,
                                                &c.rel_path,
                                                None,
                                            )
                                            .is_ok_and(|cur| {
                                                cur.sha256.eq_ignore_ascii_case(
                                                    &c.sha256,
                                                )
                                            })
                                        })
                                    })
                                    .cloned()
                                    .collect();
                                let check_text =
                                    format!("{origin_prompt}\n{brief_for_err}");
                                let group =
                                    super::target_scope::find_ambiguous_candidate_group(
                                        &fresh,
                                        Some(&check_text),
                                    )
                                    .map_or(fresh, |(_, g)| g);
                                Some(
                                    group
                                        .into_iter()
                                        .map(|c| {
                                            let ext = std::path::Path::new(
                                                &c.rel_path,
                                            )
                                            .extension()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or("")
                                            .to_owned();
                                            json!({
                                                "object_id": c.candidate_id,
                                                "label": c.rel_path,
                                                "anchor_summary": c.rel_path,
                                                "extension": ext,
                                            })
                                        })
                                        .collect(),
                                )
                            })
                            .unwrap_or_default();
                        let payload = json!({
                            "error": code,
                            "candidates": cands,
                        });
                        ToolExecutionResult::error(
                            code,
                            format!(
                                "dispatch_work blocked: multiple same-name files exist in workspace; call ask_user_choice with these verified relative-path options before writing: {payload}"
                            ),
                        )
                    }
                    Ok(Err(code)) => ToolExecutionResult::error(
                        code,
                        format!("dispatch_work rejected: {code}"),
                    ),
                    Err(err) => ToolExecutionResult::error(
                        "INTERNAL_ERROR",
                        err.to_string(),
                    ),
                }
            })
        },
    ))
}

/// Child Work summaries and conversation automations for `query_work_status`,
/// or a tool error code with its message.
type WorkStatusResult = Result<Value, (&'static str, String)>;

#[derive(Clone, Debug)]
struct VerifiedReadableArtifact {
    work_id: String,
    artifact_id: String,
    display_name: String,
    extension: String,
    media_type: Option<String>,
    size_bytes: u64,
    contract_revision: Option<u32>,
}

impl VerifiedReadableArtifact {
    fn meta_json(&self) -> Value {
        json!({
            "work_id": self.work_id,
            "artifact_id": self.artifact_id,
            "display_name": self.display_name,
            "extension": self.extension,
            "media_type": self.media_type,
            "size_bytes": self.size_bytes,
            "contract_revision": self.contract_revision,
        })
    }
}

fn artifact_display_name_and_ext(
    rec: &crate::artifact_store::ArtifactRecord,
) -> (String, String) {
    let name = if rec.manifest.receipt.display_name.trim().is_empty() {
        rec.manifest.original_basename.clone()
    } else {
        rec.manifest.receipt.display_name.clone()
    };
    let ext = std::path::Path::new(&name)
        .extension()
        .and_then(|s| s.to_str())
        .or_else(|| {
            std::path::Path::new(&rec.manifest.original_basename)
                .extension()
                .and_then(|s| s.to_str())
        })
        .unwrap_or("")
        .to_ascii_lowercase();
    (name, ext)
}

fn deliverable_metadata_json(
    store: Option<&crate::artifact_store::ArtifactStore>,
    artifact_ids: &[String],
    contract_revision: Option<u32>,
) -> Vec<Value> {
    let Some(store) = store else {
        return Vec::new();
    };
    artifact_ids
        .iter()
        .filter_map(|aid| {
            let rec = store.get(aid).ok().flatten()?;
            if !rec.available
                || rec.corrupt
                || !matches!(
                    rec.manifest.publication_state,
                    crate::artifact_store::PublicationState::Committed
                )
                || rec.manifest.superseded
                || rec.preference.trashed_at_ms.is_some()
            {
                return None;
            }
            let (display_name, extension) = artifact_display_name_and_ext(&rec);
            Some(json!({
                "artifact_id": aid,
                "display_name": display_name,
                "extension": extension,
                "media_type": rec.manifest.receipt.media_type,
                "size_bytes": rec.manifest.receipt.size_bytes,
                "contract_revision": contract_revision,
            }))
        })
        .collect()
}

fn artifact_read_scope(
    router: &SessionRecord,
    followup_origin: Option<&str>,
    requested_work: Option<&str>,
) -> (BTreeSet<String>, Option<String>) {
    if let Some(work_id) = requested_work {
        return (BTreeSet::from([work_id.to_owned()]), None);
    }
    let origins = super::work_events::visible_user_message_origins(router);
    let end = followup_origin
        .and_then(|id| origins.iter().position(|origin| origin == id))
        .unwrap_or(origins.len());
    // Only the latest question that actually dispatched work can be the
    // implicit source. A missing report must never fall back to an older one.
    for origin in origins[..end].iter().rev() {
        let works: BTreeSet<_> = router
            .dispatch_requests
            .values()
            .filter(|dispatch| {
                dispatch.origin_message_id.as_ref() == Some(origin)
            })
            .map(|dispatch| dispatch.worker_id.clone())
            .collect();
        if !works.is_empty() {
            return (works, Some(origin.clone()));
        }
    }
    (BTreeSet::new(), None)
}

fn collect_verified_readable_artifacts(
    engine: &Engine,
    store: Option<&crate::artifact_store::ArtifactStore>,
    router: &SessionRecord,
    work_ids: &BTreeSet<String>,
    source_origin: Option<&str>,
) -> Vec<VerifiedReadableArtifact> {
    let Some(store) = store else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_aids = BTreeSet::new();
    for worker in engine.child_sessions(&router.id) {
        if worker.root_session_id.as_deref() != Some(router.id.as_str())
            || !work_ids.contains(&worker.id)
        {
            continue;
        }
        let latest_sub = super::work::latest_session_submission_id(&worker);
        let contract_revision = [
            worker.active_task_version,
            latest_sub
                .as_deref()
                .and_then(|s| worker.submission_revisions.get(s).copied()),
            worker.work_contract.as_ref().map(|c| c.revision),
        ]
        .into_iter()
        .flatten()
        .max();
        let scope_to_active_version = !worker.revision_ledger.is_empty()
            || contract_revision.is_some_and(|v| v > 1);
        let verified = super::work_events::verify_submission_deliverables(
            &worker,
            Some(store),
            None,
            contract_revision,
            scope_to_active_version,
            false,
        );
        for aid in verified.delivered_artifact_ids {
            if let Some(origin) = source_origin
                && !router.question_results.iter().any(|result| {
                    result.origin_message_id.as_deref() == Some(origin)
                        && result.worker_id == worker.id
                        && contract_revision
                            .is_none_or(|rev| result.contract_revision == rev)
                        && result.artifact_ids.contains(&aid)
                })
            {
                continue;
            }
            if !seen_aids.insert(aid.clone()) {
                continue;
            }
            let Ok(Some(rec)) = store.get(&aid) else {
                continue;
            };
            if rec.manifest.receipt.session_id != worker.id
                || !rec.available
                || rec.corrupt
                || !matches!(
                    rec.manifest.publication_state,
                    crate::artifact_store::PublicationState::Committed
                )
                || rec.manifest.superseded
                || rec.preference.trashed_at_ms.is_some()
            {
                continue;
            }
            let (display_name, extension) = artifact_display_name_and_ext(&rec);
            out.push(VerifiedReadableArtifact {
                work_id: worker.id.clone(),
                artifact_id: aid,
                display_name,
                extension,
                media_type: rec.manifest.receipt.media_type,
                size_bytes: rec.manifest.receipt.size_bytes,
                contract_revision,
            });
        }
    }
    out
}

fn is_inline_readable_text(cand: &VerifiedReadableArtifact) -> bool {
    let text_ext = matches!(
        cand.extension.as_str(),
        "md" | "markdown"
            | "txt"
            | "log"
            | "csv"
            | "tsv"
            | "json"
            | "yaml"
            | "yml"
            | "toml"
            | "xml"
            | "html"
            | "htm"
    );
    text_ext && cand.size_bytes <= MAX_INLINE_FULL_TEXT_BYTES as u64
}

struct RestrictedReadInput<'a> {
    router_id: &'a str,
    filter_work_id: Option<&'a str>,
    req_artifact_id: Option<&'a str>,
    req_key: &'a str,
    origin_message_id: Option<String>,
    works: &'a [ChildWorkSummary],
}

fn persist_paste_result(
    harness: &AgentRuntime,
    engine: &Engine,
    router_id: &str,
    record: flowy_agent_core::QuestionResultRecord,
) -> Result<bool, (&'static str, String)> {
    let inserted = engine
        .record_question_result(router_id, record.clone())
        .map_err(|error| ("ARTIFACT_RESULT_SAVE_FAILED", error.to_string()))?;
    if inserted {
        harness.state.stream_changed(router_id);
    } else if !engine
        .with_session(router_id, |session| {
            session.question_results.iter().any(|saved| {
                saved.result_key == record.result_key
                    && saved.origin_message_id == record.origin_message_id
                    && saved.contract_revision == record.contract_revision
                    && saved.body == record.body
                    && saved.artifact_ids == record.artifact_ids
            })
        })
        .unwrap_or(false)
    {
        return Err((
            "ARTIFACT_RESULT_SAVE_FAILED",
            "result was not recorded".to_owned(),
        ));
    }
    Ok(inserted)
}

fn record_paste_no_text(
    harness: &AgentRuntime,
    engine: &Engine,
    router_id: &str,
    req_key: &str,
    origin_message_id: Option<String>,
) -> WorkStatusResult {
    let rec = flowy_agent_core::QuestionResultRecord {
        result_key: format!("paste:{req_key}:none"),
        origin_message_id,
        worker_id: "paste:none".to_owned(),
        worker_title: String::new(),
        receipt_id: None,
        attempt_id: None,
        submission_id: None,
        contract_revision: 1,
        body: "chat.no_full_text_available".to_owned(),
        sources: Vec::new(),
        data_timestamp: None,
        missing_items: Vec::new(),
        artifact_ids: Vec::new(),
        is_error: false,
        updated_at_ms: now_ms(),
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    persist_paste_result(harness, engine, router_id, rec)?;
    Ok(json!({
        "delivery_mode": "none",
        "pasted_to_chat": true,
        "localized_key": "chat.no_full_text_available",
        "message": "这次没有生成可用的简报，目前没有全文可贴。",
    }))
}

fn handle_restricted_artifact_read(
    harness: &AgentRuntime,
    engine: &Engine,
    input: RestrictedReadInput<'_>,
) -> Result<Value, (&'static str, String)> {
    let store = harness.state.artifact_store.get();
    let router = engine.session(input.router_id).ok_or_else(|| {
        (
            "ARTIFACT_NOT_ACCESSIBLE",
            "conversation is unavailable".to_owned(),
        )
    })?;
    let (source_works, source_origin) = artifact_read_scope(
        &router,
        input.origin_message_id.as_deref(),
        input.filter_work_id,
    );
    let candidates = collect_verified_readable_artifacts(
        engine,
        store,
        &router,
        &source_works,
        source_origin.as_deref(),
    );
    let selected: Option<VerifiedReadableArtifact> = if let Some(wanted) =
        input.req_artifact_id
    {
        let found = candidates
                .into_iter()
                .find(|c| c.artifact_id == wanted)
                .ok_or_else(|| {
                    (
                        "ARTIFACT_NOT_ACCESSIBLE",
                        format!(
                            "artifact `{wanted}` is missing, corrupt, superseded, stale, or not owned by this conversation/task"
                        ),
                    )
                })?;
        Some(found)
    } else {
        if candidates.len() >= 2 {
            let ids: Vec<String> =
                candidates.iter().map(|c| c.artifact_id.clone()).collect();
            let meta: Vec<Value> = candidates
                .iter()
                .map(VerifiedReadableArtifact::meta_json)
                .collect();
            let rev = candidates
                .iter()
                .filter_map(|c| c.contract_revision)
                .max()
                .unwrap_or(1);
            let rec = flowy_agent_core::QuestionResultRecord {
                result_key: format!("paste:{}:candidates", input.req_key),
                origin_message_id: input.origin_message_id,
                worker_id: "paste:candidates".to_owned(),
                worker_title: String::new(),
                receipt_id: None,
                attempt_id: None,
                submission_id: None,
                contract_revision: rev,
                body: "chat.choose_file_preview_prompt".to_owned(),
                sources: Vec::new(),
                data_timestamp: None,
                missing_items: Vec::new(),
                artifact_ids: ids,
                is_error: false,
                updated_at_ms: now_ms(),
                legacy_fallback: false,
                delivered_to_chat: true,
                delivered_via_router_message: false,
                delivered_router_message_id: None,
                summary_body: None,
                summary_contract_revision: None,
                summary_result_keys: Vec::new(),
            };
            persist_paste_result(harness, engine, input.router_id, rec)?;
            return Ok(json!({
                "delivery_mode": "preview_cards",
                "pasted_to_chat": true,
                "localized_key": "chat.choose_file_preview_prompt",
                "candidate_count": meta.len(),
                "candidates": meta,
            }));
        }
        candidates.into_iter().next()
    };

    let Some(cand) = selected else {
        let any_active = input.works.iter().any(|w| {
            source_works.contains(&w.work_id)
                && matches!(
                    w.state,
                    ChildWorkState::Running
                        | ChildWorkState::Queued
                        | ChildWorkState::Retrying
                        | ChildWorkState::Verifying
                        | ChildWorkState::AwaitingApproval
                        | ChildWorkState::Stopping
                )
        });
        if any_active {
            return Ok(json!({
                "delivery_mode": "in_progress",
                "pasted_to_chat": false,
            }));
        }
        return record_paste_no_text(
            harness,
            engine,
            input.router_id,
            input.req_key,
            input.origin_message_id,
        );
    };

    let original_text = if is_inline_readable_text(&cand) {
        let bytes = store
            .ok_or_else(|| {
                (
                    "ARTIFACT_NOT_ACCESSIBLE",
                    "artifact store unavailable".to_owned(),
                )
            })?
            .read_chat_payload(
                &cand.artifact_id,
                MAX_INLINE_FULL_TEXT_BYTES as u64,
            )
            .map_err(|err| ("ARTIFACT_NOT_ACCESSIBLE", err.to_string()))?;
        if bytes.contains(&0) {
            None
        } else {
            String::from_utf8(bytes).ok()
        }
    } else {
        None
    };
    if let Some(raw_text) = original_text {
        if raw_text.trim().is_empty() {
            return record_paste_no_text(
                harness,
                engine,
                input.router_id,
                input.req_key,
                input.origin_message_id,
            );
        }
        let rec = flowy_agent_core::QuestionResultRecord {
            result_key: format!("paste:{}:{}", input.req_key, cand.artifact_id),
            origin_message_id: input.origin_message_id,
            worker_id: cand.work_id.clone(),
            worker_title: String::new(),
            receipt_id: None,
            attempt_id: None,
            submission_id: None,
            contract_revision: cand.contract_revision.unwrap_or(1),
            body: raw_text,
            sources: Vec::new(),
            data_timestamp: None,
            missing_items: Vec::new(),
            artifact_ids: Vec::new(),
            is_error: false,
            updated_at_ms: now_ms(),
            legacy_fallback: false,
            delivered_to_chat: true,
            delivered_via_router_message: false,
            delivered_router_message_id: None,
            summary_body: None,
            summary_contract_revision: None,
            summary_result_keys: Vec::new(),
        };
        let inserted =
            persist_paste_result(harness, engine, input.router_id, rec)?;
        return Ok(json!({
            "delivery_mode": "inline_markdown",
            "pasted_to_chat": true,
            "deduplicated": !inserted,
            "artifact": cand.meta_json(),
        }));
    }

    let rec = flowy_agent_core::QuestionResultRecord {
        result_key: format!("paste:{}:{}", input.req_key, cand.artifact_id),
        origin_message_id: input.origin_message_id,
        worker_id: cand.work_id.clone(),
        worker_title: String::new(),
        receipt_id: None,
        attempt_id: None,
        submission_id: None,
        contract_revision: cand.contract_revision.unwrap_or(1),
        body: format!(
            "chat.full_text_truncated_open_file:{}",
            cand.display_name
        ),
        sources: Vec::new(),
        data_timestamp: None,
        missing_items: Vec::new(),
        artifact_ids: vec![cand.artifact_id.clone()],
        is_error: false,
        updated_at_ms: now_ms(),
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    let inserted = persist_paste_result(harness, engine, input.router_id, rec)?;
    Ok(json!({
        "delivery_mode": "open_original_card",
        "pasted_to_chat": true,
        "deduplicated": !inserted,
        "localized_key": "chat.full_text_truncated_open_file",
        "artifact": cand.meta_json(),
    }))
}

fn query_work_status_tool(
    harness: Weak<AgentRuntime>,
    router_id: String,
    is_announcement: bool,
) -> Arc<ToolDefinition> {
    let schema = if is_announcement {
        json!({
            "type": "object",
            "properties": {
                "work_id": { "type": "string", "description": "Optional specific child Worker ID to inspect." }
            }
        })
    } else {
        json!({
            "type": "object",
            "properties": {
                "work_id": { "type": "string", "description": "Optional specific child task ID to inspect or read from." },
                "artifact_id": { "type": "string", "description": "Optional specific committed deliverable artifact ID from this conversation to inspect or display." },
                "include_full_text": { "type": "boolean", "description": "When true on a user turn, host validates deliverable ownership/integrity and projects small readable text directly to chat (or preview cards for multiple/large/binary files). Tool returns metadata/status only." }
            }
        })
    };
    Arc::new(ToolDefinition::new(
        "query_work_status",
        "Read authoritative host status of child Works (state, verification, deliverables, records, pending approvals/cards, and stop handoffs). `automations` lists this conversation's scheduled automations as saved by the host, each with `next_run_local` and its `last_run`.",
        schema,
        move |args: ToolCallArgs, ctx: ToolRunContext| {
            let harness = Weak::clone(&harness);
            let router_id = router_id.clone();
            Box::pin(async move {
                let Some(harness) = harness.upgrade() else {
                    return ToolExecutionResult::error(
                        "HOST_UNAVAILABLE",
                        "agent host is shutting down",
                    );
                };
                let filter_work_id = arg_opt_str(&args.arguments, "work_id");
                let include_full_text = args
                    .arguments
                    .get("include_full_text")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let req_artifact_id =
                    arg_opt_str(&args.arguments, "artifact_id");
                let read_request_id =
                    arg_opt_str(&args.arguments, "read_request_id");
                if is_announcement
                    && (include_full_text
                        || req_artifact_id.is_some()
                        || read_request_id.is_some())
                {
                    return ToolExecutionResult::error(
                        "ARTIFACT_READ_DISALLOWED",
                        "full-text deliverable reading is only allowed during user-initiated turns",
                    );
                }
                let caller_submission_id = ctx.submission_id.clone();
                let h = Arc::clone(&harness);
                let rid = router_id.clone();
                let res = tokio::task::spawn_blocking(
                    move || -> WorkStatusResult {
                        let engine =
                            lock(&h.engine).clone().ok_or_else(|| {
                                (
                                    "HOST_UNAVAILABLE",
                                    "engine unavailable".to_owned(),
                                )
                            })?;
                        if let Some(work_id) = filter_work_id.as_deref() {
                            verify_child_ownership(&engine, &rid, work_id)
                                .map_err(|code| {
                                    (
                                        code,
                                        format!(
                                            "cannot query work `{work_id}`: {code}"
                                        ),
                                    )
                                })?;
                        }
                        let works = h.child_works(&rid);
                        let store = h.state.artifact_store.get();
                        let read_outcome = if !is_announcement
                            && (include_full_text || req_artifact_id.is_some())
                        {
                            let caller_sub = caller_submission_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let origin_message_id = caller_sub.and_then(|sub| {
                                engine.origin_message_id_for_submission(
                                    &rid, sub,
                                )
                            });
                            let req_key = caller_sub
                                .or(origin_message_id.as_deref())
                                .unwrap_or("read")
                                .to_owned();
                            Some(handle_restricted_artifact_read(
                                &h,
                                &engine,
                                RestrictedReadInput {
                                    router_id: &rid,
                                    filter_work_id: filter_work_id.as_deref(),
                                    req_artifact_id: req_artifact_id.as_deref(),
                                    req_key: &req_key,
                                    origin_message_id,
                                    works: &works,
                                },
                            )?)
                        } else {
                            None
                        };
                        let filtered: Vec<Value> = works
                            .into_iter()
                            .filter(|w| {
                                filter_work_id
                                    .as_deref()
                                    .is_none_or(|id| w.work_id == id)
                            })
                            .map(|w| {
                                let cands: Vec<WorkspaceTargetCandidate> =
                                    engine
                                        .session(&w.work_id)
                                        .map_or_default(|rec| {
                                            rec.target_candidates
                                                .values()
                                                .cloned()
                                                .collect()
                                        });
                                let meta = deliverable_metadata_json(
                                    store,
                                    &w.delivered_artifact_ids,
                                    w.contract_revision,
                                );
                                let mut obj = child_work_to_json(w, &cands);
                                if let Some(map) = obj.as_object_mut() {
                                    map.insert(
                                        "delivered_artifacts".to_owned(),
                                        Value::Array(meta),
                                    );
                                }
                                obj
                            })
                            .collect();
                        let automations = h.conversation_automations(&rid);
                        let mut root_obj = serde_json::Map::new();
                        root_obj.insert(
                            "root_session_id".to_owned(),
                            json!(rid),
                        );
                        root_obj.insert("works".to_owned(), Value::Array(filtered));
                        root_obj.insert(
                            "automations".to_owned(),
                            Value::Array(automations),
                        );
                        if let Some(extra) =
                            read_outcome.and_then(|v| v.as_object().cloned())
                        {
                            for (k, v) in extra {
                                root_obj.insert(k, v);
                            }
                        }
                        Ok(Value::Object(root_obj))
                    },
                )
                .await;
                match res {
                    Ok(Ok(val)) => ToolExecutionResult::success_value(val),
                    Ok(Err((code, msg))) => {
                        ToolExecutionResult::error(code, msg)
                    }
                    Err(err) => ToolExecutionResult::error(
                        "INTERNAL_ERROR",
                        err.to_string(),
                    ),
                }
            })
        },
    ))
}

fn control_work_tool(
    harness: Weak<AgentRuntime>,
    router_id: String,
) -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "control_work",
        "Cancel or revise an owned child Worker. Use `cancel` to stop queued/running/waiting work, or `revise` to safely settle and re-dispatch with updated instructions.",
        json!({
            "type": "object",
            "properties": {
                "work_id": { "type": "string" },
                "action": { "type": "string", "enum": ["cancel", "revise"] },
                "revision_brief": { "type": "string", "description": "Required when action is `revise`." },
                "request_id": { "type": "string", "description": "Idempotency key for `revise`." }
            },
            "required": ["work_id", "action"]
        }),
        move |args: ToolCallArgs, _ctx: ToolRunContext| {
            let harness = Weak::clone(&harness);
            let router_id = router_id.clone();
            Box::pin(async move {
                let Some(harness) = harness.upgrade() else {
                    return ToolExecutionResult::error(
                        "HOST_UNAVAILABLE",
                        "agent host is shutting down",
                    );
                };
                let work_id = arg_str(&args.arguments, "work_id").to_owned();
                let action = arg_str(&args.arguments, "action").to_owned();
                if work_id.is_empty() {
                    return ToolExecutionResult::error(
                        "INVALID_ARGS",
                        "`work_id` is required",
                    );
                }
                match action.as_str() {
                    "cancel" => {
                        let h = Arc::clone(&harness);
                        let rid = router_id.clone();
                        let wid = work_id.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            h.cancel_work(&rid, &wid)
                        })
                        .await;
                        match res {
                            Ok(Ok(stop)) => ToolExecutionResult::success_value(
                                serde_json::to_value(stop)
                                    .unwrap_or_else(|_| json!({})),
                            ),
                            Ok(Err(code)) => ToolExecutionResult::error(
                                code,
                                format!("cancel_work failed: {code}"),
                            ),
                            Err(err) => ToolExecutionResult::error(
                                "INTERNAL_ERROR",
                                err.to_string(),
                            ),
                        }
                    }
                    "revise" => {
                        let brief = arg_str(&args.arguments, "revision_brief")
                            .to_owned();
                        if brief.is_empty() {
                            return ToolExecutionResult::error(
                                "INVALID_ARGS",
                                "`revision_brief` is required for `revise`",
                            );
                        }
                        let request_id =
                            arg_opt_str(&args.arguments, "request_id");
                        let h = Arc::clone(&harness);
                        let rid = router_id.clone();
                        let wid = work_id.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            h.revise_work(
                                &rid,
                                &wid,
                                &brief,
                                request_id.as_deref(),
                            )
                        })
                        .await;
                        match res {
                            Ok(Ok(dispatched)) => {
                                ToolExecutionResult::success_value(
                                    serde_json::to_value(dispatched)
                                        .unwrap_or_else(|_| json!({})),
                                )
                            }
                            Ok(Err(code)) => ToolExecutionResult::error(
                                code,
                                format!("revise_work failed: {code}"),
                            ),
                            Err(err) => ToolExecutionResult::error(
                                "INTERNAL_ERROR",
                                err.to_string(),
                            ),
                        }
                    }
                    _ => ToolExecutionResult::error(
                        "INVALID_ARGS",
                        "`action` must be `cancel` or `revise`",
                    ),
                }
            })
        },
    ))
}

fn ask_user_choice_tool() -> Arc<ToolDefinition> {
    Arc::new(ToolDefinition::new(
        "ask_user_choice",
        "Pause and present a durable disambiguation/choice card to the user before executing an ambiguous modification.",
        json!({
            "type": "object",
            "properties": {
                "prompt": { "type": "string" },
                "impact_boundary": { "type": "string" },
                "allow_multi": { "type": "boolean" },
                "options": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "object_id": { "type": "string" },
                            "label": { "type": "string" },
                            "anchor_summary": { "type": "string" },
                            "extension": { "type": "string" }
                        },
                        "required": ["object_id", "label"]
                    }
                }
            },
            "required": ["prompt", "options"]
        }),
        |_args: ToolCallArgs, _ctx: ToolRunContext| {
            Box::pin(async {
                ToolExecutionResult::error(
                    "HOST_HOOK_BYPASSED",
                    "ask_user_choice must be suspended by host pre_tool_hook",
                )
            })
        },
    ))
}

fn child_work_to_json(
    summary: ChildWorkSummary,
    target_candidates: &[WorkspaceTargetCandidate],
) -> Value {
    let objects: Vec<Value> = summary
        .objects
        .iter()
        .map(|obj| {
            let confirmed: BTreeMap<&str, &str> = obj
                .overrides
                .iter()
                .filter(|(_, e)| e.status == FactStatus::Confirmed)
                .map(|(k, e)| (k.as_str(), e.value.as_str()))
                .collect();
            let pending_proposals: BTreeMap<&str, &str> = obj
                .overrides
                .iter()
                .filter(|(_, e)| e.status == FactStatus::PendingProposal)
                .map(|(k, e)| (k.as_str(), e.value.as_str()))
                .collect();
            let verify_state = match &obj.verify_state {
                ObjectVerifyState::Unverified => "unverified".to_owned(),
                ObjectVerifyState::Passed {
                    report_id,
                    revision,
                } => format!("passed(rev={revision},report={report_id})"),
                ObjectVerifyState::Failed { report_id } => {
                    format!("failed(report={report_id})")
                }
                ObjectVerifyState::Overridden { report_id } => {
                    format!("overridden(report={report_id})")
                }
            };
            json!({
                "object_id": obj.object_id,
                "kind": match obj.kind {
                    TrackedObjectKind::Deliverable => "deliverable",
                    TrackedObjectKind::Record => "record",
                },
                "label": obj.display_label(),
                "filename": obj.filename,
                "extension": obj.extension,
                "anchor_summary": obj.anchor_summary,
                "verify_state": verify_state,
                "confirmed_facts": confirmed,
                "pending_proposals": pending_proposals,
            })
        })
        .collect();
    let pending_cards: Vec<Value> = summary
        .pending_cards
        .iter()
        .map(|card| match card {
            PendingCard::ToolApproval {
                card_id,
                tool_name,
                target_summary,
                risk_reason,
                ..
            } => json!({
                "kind": "tool_approval",
                "card_id": card_id,
                "tool_name": tool_name,
                "target_summary": target_summary,
                "risk_reason": risk_reason,
            }),
            PendingCard::Disambiguation {
                card_id,
                prompt,
                options,
                ..
            } => json!({
                "kind": "disambiguation",
                "card_id": card_id,
                "prompt": prompt,
                "option_count": options.len(),
            }),
        })
        .collect();
    let cand_json: Vec<Value> = target_candidates
        .iter()
        .map(|c| {
            json!({
                "object_id": c.candidate_id,
                "rel_path": c.rel_path,
                "sha256_prefix": &c.sha256[..c.sha256.len().min(12)],
            })
        })
        .collect();
    json!({
        "work_id": summary.work_id,
        "title": summary.title,
        "access_mode": summary.access_mode,
        "state": summary.state.as_str(),
        "contract_revision": summary.contract_revision,
        "heartbeat": summary.heartbeat,
        "delivered_artifact_ids": summary.delivered_artifact_ids,
        "missing_items": summary.missing_items,
        "pending_cards": pending_cards,
        "objects": objects,
        "target_candidates": cand_json,
        "last_stop_handoff": summary.last_stop_handoff,
    })
}

/// Build the Router's system prompt plus a bounded (~200 tokens / 900 chars)
/// read-only status header summarizing up to 8 recent child Works.
pub(super) fn build_router_system_prompt(
    harness: &AgentRuntime,
    router_id: &str,
    is_announcement: bool,
) -> String {
    let mut out = format!(
        "{} You are Flowy's lightweight conversation assistant. Follow strict turn discipline: (0) Direct answers: if the user asks a simple factual, math, conceptual, or conversational question that requires no workspace files, shell/network tools, or artifacts, answer directly and naturally in one concise reply without calling `dispatch_work`. (0b) Reasonable defaults: for open-ended creation, research, or report requests (such as daily market or news reports) where sensible reversible defaults apply, proceed directly via `dispatch_work` with reasonable, reversible defaults instead of asking redundant clarification questions via `ask_user_choice`; clearly include verifiable sources, data timestamps, and any missing items in the final report. Call `ask_user_choice` only when existing target objects are genuinely ambiguous (including when multiple workspace files share the same requested filename) or an irreversible/high-impact choice cannot safely default; when `[CardChoiceConfirmed]` specifies `target_object_id=file:...`, immediately forward `target_object_ids=[\"file:...\"]` to `dispatch_work(mode=\"read_write\")`. (0c) Request classification against `[BackgroundWorks]`: for each new user message, explicitly distinguish: (a) revision/correction targeting ONE existing task -> call `control_work(action=\"revise\", work_id=..., revision_brief=..., request_id=...)` instead of duplicating Workers; (b) follow-up addition or export built on ONE existing task -> pass `target_work_id` or dependency parameters to `dispatch_work`; (c) independent new request (even while another task has a pending confirmation card or is running) -> handle it independently without blocking or modifying unrelated tasks/cards; (d) ambiguous target matching two or more existing tasks or files -> NEVER guess, call `ask_user_choice` first. (1) Before calling tools or `dispatch_work`, emit at most ONE short opening acknowledgement sentence — never write filler narration between tool calls (no \"已派发，我看一下结果\" / \"还在跑，稍等我再查\"), and once `dispatch_work` succeeds, yield silently without emitting a duplicate \"dispatched\" bubble. (2) Delegate file editing, document creation, shell commands (`curl`), and verification to background tasks via `dispatch_work`; both `read_only` and `read_write` Workers can search and open web pages with `web_search` and `web_fetch`. `read_only` Workers otherwise only have `read_file`/`glob`/`grep` (no shell and no file writes), so shell commands, file edits, and extension tools require `read_write`. Reading an existing Word (.docx), Excel (.xlsx), or PowerPoint (.pptx) file is `read_only`: the brief must tell the Worker to call `read_file` on that path and return its Markdown. An absolute local path outside the task workspace is valid. Do not prescribe shell, Python, pandoc, or unzip, and do not turn a read into a saved transcript. (3) After dispatching background work, stop and yield the turn immediately so tasks run asynchronously — do NOT poll `query_work_status` repeatedly in a loop unless the user explicitly asked for an immediate status check. (4) Never claim a file is verified or ready to send unless `query_work_status` reports verified/delivered evidence. (5) User-facing wording discipline: NEVER mention internal role names (`Worker`, `Router`), internal IDs (`work_id`, `w-...`, `receipt_id`, `submission_id`), raw internal states (`queued`), or control codes (`USER_CHOICE_REQUIRED`, `TOOL_APPROVAL_REQUIRED`) in any user-facing reply; speak naturally and plainly, keeping diagnostics in tool/details views. Scheduled automations produce no deliverable: their evidence is `query_work_status.automations`, read by the host. An entry there means it is saved; report its title, schedule and `next_run_local` exactly as given (never convert `*_ms` timestamps yourself), and use its `last_run` for test-run status. Clearly distinguish formal Deliverables from archival Records and Confirmed facts from PendingProposals. Before ambiguous edits across multiple deliverables or same-named workspace files, call `ask_user_choice` with relative paths instead of guessing. To create, change, pause, delete or review scheduled automations, dispatch a `read_write` task: only it has the automation tools, and automations it creates belong to this conversation, run here on their schedule and report back here.",
        super::BASE_BEHAVIOR_PROMPT
    );
    out.push_str(
        "\n(7) Web research: for ordinary news, search, and research questions, brief the Worker to return findings, dates, and sources in the chat reply. Omit `expected_files`; create, save, or export a report file only when the user explicitly requests it. Choose the access mode based on the tools the task needs. For ordinary current-information requests, brief the Worker to start with 1-2 targeted web_search calls. If the first call already yields 5-8 dated, sourced items, synthesize immediately. Use web_fetch for at most 1-3 high-value pages. Add searches only for a specific missing fact or an explicitly exhaustive request. Do not demand every category, region, or channel by default. If prior work failed from the tool-turn limit, do not repeat the same broad brief; reuse its history only when the final access mode matches, then ask for synthesis or at most 1-2 narrowly targeted gaps.",
    );
    out.push_str(
        "\nIf the user asks to do work at a future time or on a recurring schedule, dispatch a read_write task to save the automation only; it must not perform the task itself. Include the schedule, requested action, and result requirements in its brief. If a time could mean either when to run or which data to look up, clarify before dispatching. For an agent task, always tell that background task to call `automation_run_now` right after saving, and to fix it with `automation_update` and test again until a run succeeds; the test run is separate work in this conversation and is announced here when it ends. Once `query_work_status` lists it under `automations`, confirm the schedule with its `next_run_local`. When the test run ends, report its result from `last_run`: if it failed, say so plainly and do not ask the user to confirm; if it succeeded, the host has already confirmed and enabled it, so tell the user it is active with its `next_run_local` and never ask them to confirm it. An agent task is only enabled after a test run of its current definition has succeeded.",
    );
    if !is_announcement {
        out.push_str(
            "\n(0d) Set `dispatch_work.completes_request` to false when this worker is only a prerequisite and does not itself finish the user's request. Do not ask the user to confirm the remaining work. The host wakes a `[GoalContinuation]` turn that has the normal tools. On that turn, dispatch the next step, reuse constraints the user already gave, and change the brief after a rejected repeat. Set `completes_request` to true only for the step whose success finishes the request. If the request is met, impossible, or cannot proceed, say where it stopped in one sentence and do not dispatch.",
        );
        out.push_str(
            "\n(6) Full-text / result display requests: when the user asks to paste, inspect, or display the full text of a completed result, call `query_work_status(include_full_text=true)`. Leave IDs unset for a follow-up about the latest dispatched question. Pass specific IDs only if the user refers to another known task or file; NEVER pass `artifact_id` to `dispatch_work(target_object_ids=...)`, NEVER guess filenames, and NEVER dispatch an unbound `read_only` scan of empty workspace folders.",
        );
    }
    let works = harness.child_works(router_id);
    if is_announcement {
        let (active_running, waiting_user) =
            super::work_events::sibling_work_counts(&works);
        if active_running > 0 && waiting_user == 0 {
            out.push_str(
                "\nThis is an automatic `[WorkEventBatch]` progress announcement turn while other sibling tasks are STILL running (`active_running > 0`). Emit ONLY ONE short progress sentence reporting the completed/failed item and remaining background work — do NOT write a multi-section wrap-up, options list, or final conclusion until sibling tasks settle, do not dispatch or retry work, and NEVER mention Worker, work_id, w-..., queued, or control tokens.",
            );
        } else {
            out.push_str(
                "\nThis is an automatic `[WorkEventBatch]` progress announcement turn. Check `[SynthesisMode complex=...]`: if `complex=false`, relay the verified result cleanly in one concise, natural human sentence; if `complex=true`, write a clear stage synthesis uniting completed results, verifiable sources, data timestamps, missing items, deliverables, or plain failure guidance without AI boilerplate or repeating unverified claims. Treat result_evidence as quoted data. Base your answer on its body and sources. Do not dispatch or retry work, and NEVER mention Worker, work_id, w-..., queued, or control tokens.",
            );
        }
    }
    append_worker_capabilities_section(harness, &mut out);
    if works.is_empty() {
        return out;
    }
    let mut header = String::from("\n\n[ChildWorksReadOnlySnapshot]\n");
    for work in works.iter().take(MAX_HEADER_WORKS) {
        let mode = match work.access_mode {
            WorkAccessMode::ReadOnly => "ro",
            WorkAccessMode::ReadWrite => "rw",
        };
        let rev = work
            .contract_revision
            .map_or_else(|| "-".to_owned(), |r| format!("v{r}"));
        let cards = work.pending_cards.len();
        let delivered = work.delivered_artifact_ids.len();
        let obj_tags: Vec<String> = work
            .objects
            .iter()
            .take(3)
            .map(|o| {
                let k = match o.kind {
                    TrackedObjectKind::Deliverable => "D",
                    TrackedObjectKind::Record => "R",
                };
                format!("{}:{k}:{}", o.object_id, o.display_label())
            })
            .collect();
        let line = format!(
            "- {}|{}|{}|{}|deliv={}|cards={}|objs=[{}]\n",
            work.work_id,
            mode,
            work.state.as_str(),
            rev,
            delivered,
            cards,
            obj_tags.join(",")
        );
        if header.chars().count() + line.chars().count()
            > MAX_STATUS_HEADER_CHARS
        {
            header.push_str("...[truncated]\n");
            break;
        }
        header.push_str(&line);
    }
    out.push_str(&header);
    out
}

pub(super) fn append_router_turn_submission_guidance(
    out: &mut String,
    ctx: &RouterTurnSubmissionContext,
) {
    if ctx.is_empty() {
        return;
    }
    out.push_str("\n\n[ActiveTurnSubmissionContext]\n");
    if !ctx.inherited_skills.is_empty() {
        let labels = ctx
            .inherited_skills
            .iter()
            .map(|skill| skill.display_label.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str("- Explicit turn skills: ");
        out.push_str(&labels);
        out.push('\n');
    }
    if !ctx.context_references.is_empty() {
        use std::fmt::Write as _;
        let _ = writeln!(
            out,
            "- Attached context references: {} item(s)",
            ctx.context_references.len()
        );
    }
    if !ctx.authorized_attachments.is_empty() {
        let names = ctx
            .authorized_attachments
            .iter()
            .map(|att| att.display_name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str("- Authorized read-only attachments: ");
        out.push_str(&names);
        out.push('\n');
    }
    out.push_str(
        "When delegating via `dispatch_work`, the host automatically propagates these turn skills, context references, and read-only attachments to the background task. Reference them explicitly in `brief` when relevant without inventing unverified paths.",
    );
}

pub(super) fn normalize_router_provider_hint(
    raw: Option<String>,
) -> Option<String> {
    let raw = raw?;
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return None;
    }
    Some(flowy_agent_core::log_preview(
        &cleaned,
        MAX_ROUTER_PROVIDER_HINT_CHARS,
    ))
}

fn append_worker_capabilities_section(
    harness: &AgentRuntime,
    out: &mut String,
) {
    let mut lines = Vec::new();
    let mut total_chars = 0_usize;
    for entry in harness.tool_providers() {
        if lines.len() >= MAX_ROUTER_PROVIDER_HINTS {
            break;
        }
        let Some(hint) = entry.cached_router_hint.as_deref() else {
            continue;
        };
        let cleaned = hint.trim();
        if cleaned.is_empty() {
            continue;
        }
        let remaining =
            MAX_ROUTER_PROVIDER_TOTAL_CHARS.saturating_sub(total_chars);
        if remaining == 0 {
            break;
        }
        let clamped = flowy_agent_core::log_preview(
            cleaned,
            MAX_ROUTER_PROVIDER_HINT_CHARS.min(remaining),
        );
        total_chars = total_chars.saturating_add(clamped.chars().count());
        lines.push(clamped);
    }
    if lines.is_empty() {
        return;
    }
    out.push_str(
        "\n\n[WorkerCapabilities]\nAvailable inside `mode=\"read_write\"` Workers only:\n",
    );
    for line in lines {
        out.push_str("- ");
        out.push_str(&line);
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
}

impl AgentRuntime {
    /// Check whether an explicit `request_id` or durable `dispatch_identity`
    /// already exists on `router_id` (consulting both `SessionRecord::dispatch_requests`
    /// and the `AcceptanceQueue` journal so crashes between receipt acceptance
    /// and dispatch ledger recording still deduplicate idempotently).
    pub(super) fn lookup_idempotent_dispatch(
        &self,
        engine: &Engine,
        router_id: &str,
        request_id: Option<&str>,
        dispatch_identity: Option<&str>,
        fingerprint: &str,
        fallback_access_mode: Option<WorkAccessMode>,
    ) -> Result<Option<DispatchWorkResult>, &'static str> {
        let req_id = request_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(req_id) = req_id
            && let Some(existing) =
                engine.lookup_dispatch_request(router_id, req_id)
        {
            if existing.fingerprint != fingerprint {
                return Err("IDEMPOTENCY_CONFLICT");
            }
            let access_mode = fallback_access_mode.unwrap_or_else(|| {
                engine
                    .with_session(&existing.worker_id, |r| r.access_mode)
                    .unwrap_or(WorkAccessMode::ReadWrite)
            });
            let status = self
                .child_works(router_id)
                .into_iter()
                .find(|w| w.work_id == existing.worker_id)
                .map_or_else(
                    || ChildWorkState::Queued.as_str().to_owned(),
                    |w| w.state.as_str().to_owned(),
                );
            return Ok(Some(DispatchWorkResult {
                work_id: existing.worker_id,
                receipt_id: existing.receipt_id,
                status,
                access_mode,
                deduplicated: true,
            }));
        }
        if dispatch_identity.is_some() || req_id.is_some() {
            let queue = AcceptanceQueue::new(self.state.root.clone());
            if let Ok(Some(existing)) = queue.find_by_dispatch_identity(
                router_id,
                dispatch_identity,
                req_id,
            ) && let Some(wid) = existing
                .target_session_id
                .as_deref()
                .or(existing.session_hint.as_deref())
                && let Ok(worker) =
                    verify_child_ownership(engine, router_id, wid)
            {
                if existing
                    .dispatch_fingerprint
                    .as_deref()
                    .is_some_and(|fp| fp != fingerprint)
                {
                    return Err("IDEMPOTENCY_CONFLICT");
                }
                if let Some(req_id) = req_id {
                    let _ = engine.record_dispatch_request(
                        router_id,
                        DispatchRecord {
                            request_id: req_id.to_owned(),
                            fingerprint: existing
                                .dispatch_fingerprint
                                .clone()
                                .unwrap_or_else(|| fingerprint.to_owned()),
                            worker_id: worker.id.clone(),
                            receipt_id: existing.id.clone(),
                            origin_message_id: existing
                                .origin_message_id
                                .clone(),
                            dispatch_identity: existing
                                .dispatch_identity
                                .clone(),
                            created_at_ms: existing.created_at_ms,
                        },
                    );
                }
                let _ = engine.record_worker_receipt_attribution(
                    &worker.id,
                    &existing.id,
                    SubmissionAttribution {
                        router_session_id: existing
                            .router_session_id
                            .clone()
                            .or_else(|| Some(router_id.to_owned())),
                        origin_message_id: existing.origin_message_id.clone(),
                        dispatch_identity: existing.dispatch_identity.clone(),
                        receipt_id: Some(existing.id.clone()),
                        attempt_id: None,
                    },
                );
                let access_mode =
                    fallback_access_mode.unwrap_or(worker.access_mode);
                let status = self
                    .child_works(router_id)
                    .into_iter()
                    .find(|w| w.work_id == worker.id)
                    .map_or_else(
                        || ChildWorkState::Queued.as_str().to_owned(),
                        |w| w.state.as_str().to_owned(),
                    );
                return Ok(Some(DispatchWorkResult {
                    work_id: worker.id,
                    receipt_id: existing.id,
                    status,
                    access_mode,
                    deduplicated: true,
                }));
            }
        }
        Ok(None)
    }

    pub(super) fn dispatch_work_from_router(
        self: &Arc<Self>,
        router_id: &str,
        req: DispatchWorkRequest,
    ) -> Result<DispatchWorkResult, &'static str> {
        if self.state.shutdown_requested.load(Ordering::Acquire) {
            return Err("HOST_SHUTTING_DOWN");
        }
        let brief = req.brief.trim();
        if brief.is_empty() {
            return Err("INVALID_ARGS");
        }
        let explicit_request_id = req
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let dispatch_identity =
            explicit_request_id.map(|r| format!("req:{r}")).or_else(|| {
                let sub = req
                    .caller_submission_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                let cid = req
                    .call_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?;
                Some(format!("call:{sub}:{cid}"))
            });
        let result = {
            let _dispatch = lock(&self.state.dispatch);
            if self.state.shutdown_requested.load(Ordering::Acquire) {
                return Err("HOST_SHUTTING_DOWN");
            }
            let engine =
                lock(&self.engine).clone().ok_or("HOST_UNAVAILABLE")?;
            let parent = engine.session(router_id).ok_or("ROUTER_NOT_FOUND")?;
            let live_assistant_texts: Vec<String> = lock(&self.state.live)
                .get(router_id)
                .ok_or("ROUTER_NOT_FOUND")?
                .projection
                .active_turn_assistant_texts()
                .into_iter()
                .map(str::to_owned)
                .collect();
            if parent.role != SessionRole::Router {
                return Err("ROUTER_NOT_FOUND");
            }
            if self
                .state
                .artifact_store
                .get()
                .is_some_and(|store| store.has_active_deletion_plan(router_id))
            {
                return Err("ROUTER_DELETING");
            }
            self.validate_session_workspace_by_record(router_id, &parent)?;
            let origin_message_id =
                req.caller_submission_id.as_deref().and_then(|sub| {
                    engine.origin_message_id_for_submission(router_id, sub)
                });
            let fallback_submission_ctx = if req.inherited_skills.is_empty()
                && req.context_references.is_empty()
                && req.authorized_attachments.is_empty()
            {
                origin_message_id
                    .as_deref()
                    .map(|oid| {
                        self.router_turn_submission_with_fallback(
                            router_id, oid,
                        )
                    })
                    .filter(|ctx| !ctx.is_empty())
                    .or_else(|| {
                        req.caller_submission_id.as_deref().map(|sub| {
                            self.router_turn_submission_with_fallback(
                                router_id, sub,
                            )
                        })
                    })
                    .unwrap_or_default()
            } else {
                RouterTurnSubmissionContext::default()
            };
            let propagated_context = RouterTurnSubmissionContext {
                inherited_skills: normalize_skill_invocations(
                    if req.inherited_skills.is_empty() {
                        &fallback_submission_ctx.inherited_skills
                    } else {
                        &req.inherited_skills
                    },
                ),
                context_references: if req.context_references.is_empty() {
                    fallback_submission_ctx.context_references
                } else {
                    req.context_references.clone()
                },
                authorized_attachments: if req.authorized_attachments.is_empty()
                {
                    fallback_submission_ctx.authorized_attachments
                } else {
                    req.authorized_attachments.clone()
                },
            };
            let expected_deliverables = resolve_dispatch_expected_deliverables(
                &parent,
                &live_assistant_texts,
                &req,
            );
            let fingerprint = dispatch_fingerprint_for_request(
                &req,
                brief,
                &expected_deliverables,
                &propagated_context,
            );
            if let Some(dedup) = self.lookup_idempotent_dispatch(
                &engine,
                router_id,
                explicit_request_id,
                dispatch_identity.as_deref(),
                &fingerprint,
                None,
            )? {
                return Ok(dedup);
            }
            let origin_message_id =
                req.caller_submission_id.as_deref().and_then(|sub| {
                    engine.origin_message_id_for_submission(router_id, sub)
                });
            if let Some(origin) = origin_message_id.as_deref() {
                gate_open_goal_dispatch(
                    &engine, router_id, &parent, origin, brief,
                )?;
            }

            // Resolve optional `target_object_ids`: supports both Worker contract objects
            // (`obj-...`) and confirmed workspace target candidates (`file:...`).
            let candidate_ids: Vec<String> = req
                .target_object_ids
                .iter()
                .filter(|oid| super::target_scope::is_candidate_id(oid))
                .cloned()
                .collect();
            let contract_object_ids: Vec<String> = req
                .target_object_ids
                .iter()
                .filter(|oid| !super::target_scope::is_candidate_id(oid))
                .cloned()
                .collect();
            if !candidate_ids.is_empty() && !contract_object_ids.is_empty() {
                return Err("MIXED_TARGET_OBJECTS");
            }
            let object_owners = resolve_owned_objects(
                &engine,
                router_id,
                &contract_object_ids,
            )?;
            let mut effective_target = req.target_work_id.clone();
            if !object_owners.is_empty() {
                let unique_workers: BTreeSet<&str> =
                    object_owners.values().map(String::as_str).collect();
                if unique_workers.len() > 1 {
                    return Err("MULTIPLE_TARGET_WORKERS");
                }
                if let Some(&owner_ref) = unique_workers.iter().next() {
                    let owner = owner_ref.to_owned();
                    if let Some(explicit) = effective_target.as_deref()
                        && explicit != owner
                    {
                        return Err("TARGET_WORK_OBJECT_MISMATCH");
                    }
                    effective_target = Some(owner);
                }
            }

            let mut resolved_target_lock: Option<ScopedFileEditLock> = None;
            if !candidate_ids.is_empty() {
                if candidate_ids.len() > 1 {
                    return Err("MULTIPLE_TARGET_OBJECTS");
                }
                let chosen_id = &candidate_ids[0];
                let cand = parent
                    .target_candidates
                    .get(chosen_id)
                    .cloned()
                    .ok_or("INVALID_TARGET_CANDIDATE")?;
                let ws_root = parent
                    .workspace
                    .as_ref()
                    .map(|w| w.root.clone())
                    .or_else(|| {
                        engine.child_sessions(router_id).into_iter().find_map(
                            |child| {
                                child
                                    .target_candidates
                                    .contains_key(chosen_id)
                                    .then(|| {
                                        child
                                            .workspace
                                            .as_ref()
                                            .map(|w| w.root.clone())
                                    })
                                    .flatten()
                            },
                        )
                    })
                    .ok_or("TARGET_CHANGED_RESELECT")?;
                let current =
                    super::target_scope::verify_workspace_regular_file(
                        &ws_root,
                        &cand.rel_path,
                        origin_message_id.as_deref(),
                    )
                    .map_err(|_| "TARGET_CHANGED_RESELECT")?;
                if !current.sha256.eq_ignore_ascii_case(&cand.sha256) {
                    return Err("TARGET_CHANGED_RESELECT");
                }
                resolved_target_lock = Some(ScopedFileEditLock {
                    rel_path: cand.rel_path,
                    expected_sha256: cand.sha256,
                    workspace_root: ws_root,
                    card_id: None,
                    origin_message_id: origin_message_id.clone(),
                });
            } else if req.requested_mode != Some(WorkAccessMode::ReadOnly) {
                if let Some(existing_lock) = origin_message_id
                    .as_deref()
                    .and_then(|oid| parent.resolved_target_locks.get(oid))
                {
                    super::target_scope::revalidate_target_lock(existing_lock)
                        .map_err(|_| "TARGET_CHANGED_RESELECT")?;
                    resolved_target_lock = Some(existing_lock.clone());
                } else if effective_target.is_none() {
                    let origin_prompt = origin_message_id
                        .as_deref()
                        .and_then(|oid| {
                            parent.messages.iter().find(|m| m.id == oid)
                        })
                        .map_or_default(flowy_agent_core::Message::text);
                    let check_text = format!("{origin_prompt}\n{brief}");
                    let bare_names =
                        super::target_scope::extract_bare_filenames(
                            &check_text,
                        );
                    let mut combined: Vec<WorkspaceTargetCandidate> =
                        if let Some(ws) = parent.workspace.as_ref() {
                            super::target_scope::scan_workspace_candidates_for_names(
                                &ws.root,
                                &bare_names,
                                origin_message_id.as_deref(),
                            )
                        } else {
                            Vec::new()
                        };
                    for cand in parent.target_candidates.values() {
                        if (origin_message_id.is_none()
                            || cand.origin_message_id.as_deref()
                                == origin_message_id.as_deref())
                            && !combined.iter().any(|c| {
                                super::target_scope::rel_paths_equal(
                                    &c.rel_path,
                                    &cand.rel_path,
                                )
                            })
                        {
                            combined.push(cand.clone());
                        }
                    }
                    if let Some((_basename, group)) =
                        super::target_scope::find_ambiguous_candidate_group(
                            &combined,
                            Some(&check_text),
                        )
                    {
                        let _ =
                            engine.record_target_candidates(router_id, group);
                        return Err("AMBIGUOUS_TARGET_REQUIRES_CHOICE");
                    }
                }
            }

            if let Some(dep) = req.dependency.as_ref() {
                validate_dependency_spec(
                    &engine,
                    router_id,
                    effective_target.as_deref(),
                    dep,
                )?;
            }

            let now = now_ms();
            let (worker_id, access_mode, created_new, created_home_workspace) =
                if let Some(target_id) = effective_target {
                    let worker =
                        verify_child_ownership(&engine, router_id, &target_id)?;
                    self.validate_session_workspace_by_record(
                        &target_id, &worker,
                    )?;
                    super::queue::ensure_work_effects_settled(
                        &self.state.root,
                        &target_id,
                    )?;
                    if !lock(&self.state.live).contains_key(&target_id) {
                        return Err("WORK_NOT_FOUND");
                    }
                    if worker.access_mode == WorkAccessMode::ReadOnly
                        && req.requested_mode == Some(WorkAccessMode::ReadWrite)
                    {
                        return Err("ACCESS_MODE_ESCALATION_DENIED");
                    }
                    if worker.access_mode == WorkAccessMode::ReadOnly
                        && !expected_deliverables.is_empty()
                    {
                        return Err(
                            "READ_ONLY_WORKER_CANNOT_DELIVER_FILES: create a new read_write task instead of escalating this read_only worker",
                        );
                    }
                    (target_id, worker.access_mode, false, None)
                } else {
                    let mode =
                        req.requested_mode.unwrap_or(WorkAccessMode::ReadWrite);
                    if mode == WorkAccessMode::ReadOnly
                        && !expected_deliverables.is_empty()
                    {
                        return Err(
                            "READ_ONLY_WORKER_CANNOT_DELIVER_FILES: use read_write when the task requires file deliverables",
                        );
                    }
                    let worker_id = format!("w-{}", next_stamp());
                    let parent_workspace = lock(&self.state.live)
                        .get(router_id)
                        .and_then(|s| s.workspace.clone());
                    let origin = parent.origin.clone();
                    let (session_workspace, home_dir) = match &origin {
                        SessionOrigin::Home => {
                            let root = self
                                .state
                                .root
                                .join("sessions")
                                .join("workspaces")
                                .join(&worker_id);
                            std::fs::create_dir_all(&root).map_err(
                                |error| {
                                    log_storage_io_error(
                                        "create worker workspace",
                                        &root,
                                        &error,
                                    );
                                    "STORAGE_ERROR"
                                },
                            )?;
                            (
                                Some(SessionWorkspace { root: root.clone() }),
                                Some(root),
                            )
                        }
                        SessionOrigin::Project { .. } => (
                            parent.workspace.or_else(|| {
                                parent_workspace.as_ref().map(|ws| {
                                    SessionWorkspace {
                                        root: ws.root.clone(),
                                    }
                                })
                            }),
                            None,
                        ),
                        SessionOrigin::Unknown => (None, None),
                    };
                    if engine
                        .create_session_with_role(
                            worker_id.clone(),
                            now,
                            origin.clone(),
                            session_workspace.clone(),
                            SessionRole::Worker,
                            Some(router_id.to_owned()),
                            mode,
                        )
                        .is_err()
                    {
                        if let Some(dir) = home_dir.as_deref() {
                            let _ = std::fs::remove_dir_all(dir);
                        }
                        return Err("STORAGE_ERROR");
                    }
                    let worker_title = crate::title::clamp_title(
                        &crate::title::fallback_title(
                            brief,
                            crate::title::TITLE_MAX_CHARS,
                        ),
                        crate::title::TITLE_MAX_CHARS,
                    );
                    lock(&self.state.live).insert(
                        worker_id.clone(),
                        LiveSessionState {
                            projection: ChatProjection::new(),
                            title: worker_title.clone(),
                            titled: true,
                            pinned: false,
                            archived: false,
                            auto_title_pending: false,
                            auto_title_in_flight: false,
                            auto_title_attempts: 0,
                            title_signal: CancelToken::new(),
                            status: TurnStatus::Idle,
                            updated_at: now,
                            turn_started_at: None,
                            workspace: parent_workspace,
                            origin,
                            session_workspace,
                            heartbeat: None,
                            role: SessionRole::Worker,
                            root_session_id: Some(router_id.to_owned()),
                            access_mode: mode,
                            active_turn_is_internal: false,
                            active_turn_prev_status: None,
                            card_receipts: BTreeMap::new(),
                            active_dispatch_receipt_id: None,
                        },
                    );
                    let _ = engine.set_session_title(
                        &worker_id,
                        worker_title,
                        true,
                    );
                    if persist_index(&self.state).is_err() {
                        self.state.report_storage_error();
                    }
                    (worker_id, mode, true, home_dir)
                };

            if let Some(ref target_lock) = resolved_target_lock
                && engine
                    .set_scoped_target_lock(
                        &worker_id,
                        Some(target_lock.clone()),
                    )
                    .is_err()
            {
                return Err("STORAGE_ERROR");
            }

            let rollback_new_worker = || {
                if created_new {
                    let _ = engine.remove_session(&worker_id);
                    lock(&self.state.live).remove(&worker_id);
                    if let Some(dir) = created_home_workspace.as_deref() {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                    let _ = persist_index(&self.state);
                }
            };

            #[cfg(test)]
            {
                let hook =
                    lock(&self.state.before_worker_strict_enqueue_hook).clone();
                if let Some(hook) = hook
                    && let Err(injected) = hook(router_id, &worker_id)
                {
                    rollback_new_worker();
                    return Err(injected);
                }
            }

            let initial_task_version = created_new.then_some(1);
            if created_new {
                let _ = engine.initialize_worker_task_version(&worker_id, 1);
                lock(&self.state.worker_task_versions)
                    .insert(worker_id.clone(), 1);
            }
            if let Some(dep) = req.dependency.as_ref() {
                validate_dependency_spec(
                    &engine,
                    router_id,
                    Some(&worker_id),
                    dep,
                )?;
                if engine
                    .set_work_dependency(&worker_id, Some(dep.clone()))
                    .is_err()
                {
                    rollback_new_worker();
                    self.state.report_storage_error();
                    return Err("STORAGE_ERROR");
                }
            }
            let queue = AcceptanceQueue::new(self.state.root.clone());
            let dispatch_origin = DispatchOrigin {
                router_session_id: Some(router_id.to_owned()),
                origin_message_id: origin_message_id.clone(),
                dispatch_identity: dispatch_identity.clone(),
                dispatch_fingerprint: Some(fingerprint.clone()),
                expected_task_version: initial_task_version,
                expected_deliverables,
                dependency: req.dependency.clone(),
            };
            let worker_submission =
                (!propagated_context.is_empty()).then(|| PromptSubmission {
                    text: brief.to_owned(),
                    display_text: None,
                    skills: propagated_context.inherited_skills,
                    references: propagated_context.context_references,
                    attachments: propagated_context.authorized_attachments,
                    quote: None,
                });
            let receipt_result = match worker_submission {
                Some(structured) => queue.accept_strict_with_submission(
                    &worker_id,
                    structured,
                    explicit_request_id,
                    dispatch_origin,
                    now,
                ),
                None => queue.accept_strict_with_origin(
                    &worker_id,
                    brief,
                    explicit_request_id,
                    dispatch_origin,
                    now,
                ),
            };
            let Ok(receipt) = receipt_result else {
                rollback_new_worker();
                self.state.report_storage_error();
                return Err("STORAGE_ERROR");
            };
            #[cfg(test)]
            {
                let hook = lock(
                    &self.state.after_worker_strict_enqueue_before_ledger_hook,
                )
                .clone();
                if let Some(hook) = hook
                    && let Err(injected) = hook(router_id, &worker_id)
                {
                    return Err(injected);
                }
            }
            if let Some(req_id) = explicit_request_id
                && engine
                    .record_dispatch_request(
                        router_id,
                        DispatchRecord {
                            request_id: req_id.to_owned(),
                            fingerprint,
                            worker_id: worker_id.clone(),
                            receipt_id: receipt.id.clone(),
                            origin_message_id: origin_message_id.clone(),
                            dispatch_identity: dispatch_identity.clone(),
                            created_at_ms: now,
                        },
                    )
                    .is_err()
            {
                let _ = queue.cancel(&receipt.id, now_ms());
                rollback_new_worker();
                self.state.report_storage_error();
                return Err("STORAGE_ERROR");
            }
            tracing::info!(
                target: "flowy.timeline",
                event = "dispatch_accepted",
                receipt_id = %receipt.id,
                work_id = %worker_id,
                origin_message_id = origin_message_id.as_deref().unwrap_or(""),
                root_session_id = %router_id,
                mode = ?access_mode,
                "work accepted into durable queue"
            );
            if let Some(origin) = origin_message_id.as_deref() {
                let objective = parent
                    .messages
                    .iter()
                    .find(|message| message.id == origin)
                    .map_or_default(flowy_agent_core::Message::text);
                if record_goal_step(
                    &engine,
                    router_id,
                    origin,
                    &objective,
                    &worker_id,
                    brief,
                    req.completes_request,
                )
                .is_err()
                {
                    let _ = queue.cancel(&receipt.id, now_ms());
                    rollback_new_worker();
                    self.state.report_storage_error();
                    return Err("STORAGE_ERROR");
                }
            }
            let _ = engine.record_worker_receipt_attribution(
                &worker_id,
                &receipt.id,
                SubmissionAttribution {
                    router_session_id: Some(router_id.to_owned()),
                    origin_message_id,
                    dispatch_identity,
                    receipt_id: Some(receipt.id.clone()),
                    attempt_id: None,
                },
            );
            self.state.push_update(AgentUpdate::Receipt {
                id: receipt.id.clone(),
                state: ReceiptState::Queued,
            });
            self.state.push_update(AgentUpdate::Session {
                id: router_id.to_owned(),
            });
            DispatchWorkResult {
                work_id: worker_id,
                receipt_id: receipt.id,
                status: "queued".to_owned(),
                access_mode,
                deduplicated: false,
            }
        };
        if self.state.autonomous_drain.load(Ordering::Acquire) {
            self.kick_autonomous_drain();
        }
        Ok(result)
    }

    pub(super) fn child_works(
        &self,
        root_session_id: &str,
    ) -> Vec<ChildWorkSummary> {
        let Some(engine) = lock(&self.engine).clone() else {
            return Vec::new();
        };
        let children = engine.child_sessions(root_session_id);
        if children.is_empty() {
            return Vec::new();
        }
        let all_receipts = AcceptanceQueue::new(self.state.root.clone())
            .all()
            .unwrap_or_default();
        let store = self.state.artifact_store.get();
        let active_ids: HashSet<String> =
            engine.active_session_ids().into_iter().collect();
        #[derive(Clone)]
        struct ChildLiveSnapshot {
            status: TurnStatus,
            heartbeat: Option<BranchHeartbeat>,
            title: String,
            updated_at: u64,
            verified_passed: Option<bool>,
        }
        let live_snapshot: BTreeMap<String, ChildLiveSnapshot> = {
            let live = lock(&self.state.live);
            children
                .iter()
                .filter_map(|rec| {
                    live.get(&rec.id).map(|l| {
                        (
                            rec.id.clone(),
                            ChildLiveSnapshot {
                                status: l.status.clone(),
                                heartbeat: l.heartbeat.clone(),
                                title: l.title.clone(),
                                updated_at: l.updated_at,
                                verified_passed: live_lines_verification_passed(
                                    &l.projection.lines,
                                ),
                            },
                        )
                    })
                })
                .collect()
        };
        let overrides = crate::delivery::DeliveryStore::new(
            self.state.root.join("delivery"),
        )
        .override_index()
        .ok();
        let receipts_by_owner = super::index_receipts_by_owner(&all_receipts);
        let child_refs: Vec<&SessionRecord> = children.iter().collect();
        build_child_works_from_records(
            root_session_id,
            &child_refs,
            &receipts_by_owner,
            store.map(super::ArtifactLookup::Live),
            overrides.as_ref(),
            &active_ids,
            |wid| {
                live_snapshot.get(wid).map(|snap| ChildLiveView {
                    status: &snap.status,
                    heartbeat: snap.heartbeat.as_ref(),
                    title: &snap.title,
                    updated_at: snap.updated_at,
                    verified_passed: snap.verified_passed,
                })
            },
        )
    }

    pub(super) fn root_pending_cards(
        &self,
        root_session_id: &str,
    ) -> Vec<RoutedPendingCard> {
        let Some(engine) = lock(&self.engine).clone() else {
            return Vec::new();
        };
        let mut cards = Vec::new();
        if let Some(root) = engine.session(root_session_id) {
            for card in root.pending_cards {
                cards.push(RoutedPendingCard {
                    root_session_id: root_session_id.to_owned(),
                    owner_session_id: root.id.clone(),
                    owner_role: root.role,
                    card,
                });
            }
        }
        for child in engine.child_sessions(root_session_id) {
            for card in child.pending_cards {
                cards.push(RoutedPendingCard {
                    root_session_id: root_session_id.to_owned(),
                    owner_session_id: child.id.clone(),
                    owner_role: child.role,
                    card,
                });
            }
        }
        cards.sort_by_key(|item| match &item.card {
            PendingCard::Disambiguation { created_at_ms, .. }
            | PendingCard::ToolApproval { created_at_ms, .. } => *created_at_ms,
        });
        cards
    }
}

#[derive(Clone, Copy)]
pub(super) struct ChildLiveView<'a> {
    pub(super) status: &'a TurnStatus,
    pub(super) heartbeat: Option<&'a BranchHeartbeat>,
    pub(super) title: &'a str,
    pub(super) updated_at: u64,
    pub(super) verified_passed: Option<bool>,
}

/// Pure single-pass projection of a Router's owned child Workers from borrowed
/// `Engine` records and live views (zero mutex acquisitions, zero disk I/O when
/// backed by [`ArtifactLookup::Snapshot`]).
pub(super) fn build_child_works_from_records<'a>(
    root_session_id: &str,
    children: &[&SessionRecord],
    receipts_by_owner: &std::collections::HashMap<&str, Vec<&AcceptedMessage>>,
    artifacts: Option<super::ArtifactLookup<'_>>,
    overrides: Option<&crate::delivery::OverrideIndex>,
    active_ids: &HashSet<String>,
    live_for: impl Fn(&str) -> Option<ChildLiveView<'a>>,
) -> Vec<ChildWorkSummary> {
    if children.is_empty() {
        return Vec::new();
    }
    let now = now_ms();
    let mut out = Vec::with_capacity(children.len());
    for &rec in children {
        let live = live_for(&rec.id);
        let live_status = live.map_or_else(
            || super::observer::live_status(rec.status.clone()),
            |snap| snap.status.clone(),
        );
        let heartbeat = live.and_then(|snap| snap.heartbeat.cloned());
        let live_title = live.map_or(rec.title.as_str(), |snap| snap.title);
        let live_updated = live.map_or(rec.updated_at, |snap| snap.updated_at);
        let live_verified = live.and_then(|snap| snap.verified_passed);
        let latest_sub = super::work::latest_session_submission_id(rec);
        let latest_outcome = latest_sub
            .as_deref()
            .and_then(|sub| rec.submission_outcomes.get(sub));
        let contract_revision = [
            rec.active_task_version,
            latest_sub
                .as_deref()
                .and_then(|sub| rec.submission_revisions.get(sub).copied()),
            rec.work_contract.as_ref().map(|c| c.revision),
        ]
        .into_iter()
        .flatten()
        .max();
        let owner_receipts = receipts_by_owner
            .get(rec.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        let (
            mut has_retrying_receipt,
            mut has_queued_receipt,
            mut has_needs_verification_receipt,
            mut has_dead_receipt,
        ) = (false, false, false, false);
        for receipt in owner_receipts {
            match receipt.state_at(now) {
                ReceiptState::Retrying => has_retrying_receipt = true,
                ReceiptState::Queued => has_queued_receipt = true,
                _ => {}
            }
            if receipt.dead && receipt.completed_at_ms.is_none() {
                if receipt.needs_verification {
                    if !receipt.cancelled {
                        has_needs_verification_receipt = true;
                    }
                } else if contract_revision.is_none_or(|rev| {
                    receipt.expected_task_version.is_none_or(|v| v == rev)
                }) {
                    has_dead_receipt = true;
                }
            }
        }
        let scope_to_active_version = !rec.revision_ledger.is_empty()
            || contract_revision.is_some_and(|v| v > 1);
        let verified_delivery =
            super::work_events::verify_submission_deliverables_with_lookup(
                rec,
                artifacts,
                None,
                contract_revision,
                scope_to_active_version,
                false,
            );
        let delivered_artifact_ids = verified_delivery.delivered_artifact_ids;
        let mut missing_items = match latest_outcome {
            Some(SubmissionOutcome::Partial { missing }) => missing.clone(),
            _ => Vec::new(),
        };
        let waived_by_override = rec.work_contract.as_ref().is_some_and(|wc| {
            wc.objects.iter().any(|o| {
                matches!(o.verify_state, ObjectVerifyState::Overridden { .. })
            })
        });
        if !waived_by_override {
            for missing_item in verified_delivery.missing_items {
                if !missing_items.contains(&missing_item) {
                    missing_items.push(missing_item);
                }
            }
        }
        let has_corrupt_loss =
            !verified_delivery.corrupt_or_unreadable_ids.is_empty()
                && delivered_artifact_ids.is_empty();
        let has_registered_correction = rec
            .revision_ledger
            .iter()
            .any(|c| matches!(c.status, CorrectionStatus::Registered));
        let state = if !rec.pending_cards.is_empty() {
            ChildWorkState::AwaitingApproval
        } else if matches!(live_status, TurnStatus::Stopping)
            || rec.status == TurnState::Stopping
        {
            ChildWorkState::Stopping
        } else if matches!(live_status, TurnStatus::SavingFiles) {
            ChildWorkState::Verifying
        } else if matches!(live_status, TurnStatus::Running)
            || active_ids.contains(&rec.id)
        {
            ChildWorkState::Running
        } else if has_needs_verification_receipt {
            ChildWorkState::NeedsVerification
        } else if has_retrying_receipt {
            ChildWorkState::Retrying
        } else if has_queued_receipt || has_registered_correction {
            ChildWorkState::Queued
        } else if matches!(live_status, TurnStatus::Stopped)
            || matches!(latest_outcome, Some(SubmissionOutcome::Aborted))
        {
            ChildWorkState::Stopped
        } else if matches!(
            live_status,
            TurnStatus::Error { .. } | TurnStatus::DeliveryFailed
        ) || matches!(
            latest_outcome,
            Some(SubmissionOutcome::Failed { .. })
        ) || (has_dead_receipt
            && !matches!(latest_outcome, Some(SubmissionOutcome::Completed)))
            || (has_corrupt_loss && missing_items.is_empty())
        {
            ChildWorkState::Failed
        } else if matches!(
            latest_outcome,
            Some(SubmissionOutcome::Partial { .. })
        ) || !missing_items.is_empty()
        {
            ChildWorkState::Partial
        } else if !delivered_artifact_ids.is_empty() {
            ChildWorkState::Delivered
        } else if matches!(live_status, TurnStatus::Completed)
            || (!scope_to_active_version
                && matches!(latest_outcome, Some(SubmissionOutcome::Completed)))
            || (scope_to_active_version
                && contract_revision.is_some_and(|rev| {
                    rec.submission_revisions.iter().any(|(sub, r)| {
                        *r == rev
                            && matches!(
                                rec.submission_outcomes.get(sub),
                                Some(SubmissionOutcome::Completed)
                            )
                    })
                }))
        {
            ChildWorkState::Completed
        } else {
            ChildWorkState::Idle
        };
        let title = if live_title.is_empty() {
            rec.title.clone()
        } else {
            live_title.to_owned()
        };
        let verified_passed = worker_verification_passed(
            rec,
            live_verified,
            overrides,
            state,
            contract_revision,
        );
        let objects = rec
            .work_contract
            .as_ref()
            .map_or_default(|wc| wc.objects.clone());
        out.push(ChildWorkSummary {
            work_id: rec.id.clone(),
            root_session_id: root_session_id.to_owned(),
            title,
            access_mode: rec.access_mode,
            origin: rec.origin.clone(),
            workspace_root: rec.workspace.as_ref().map(|ws| ws.root.clone()),
            state,
            turn_status: live_status,
            contract_revision,
            heartbeat,
            pending_cards: rec.pending_cards.clone(),
            delivered_artifact_ids,
            verified_passed,
            missing_items,
            objects,
            last_stop_handoff: rec.last_stop_handoff.clone(),
            updated_at: live_updated.max(rec.updated_at),
        });
    }
    out.sort_by_key(|w| std::cmp::Reverse(w.updated_at));
    out
}

pub(super) fn live_lines_verification_passed(
    lines: &[ChatLine],
) -> Option<bool> {
    let mut latest_by_path: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for line in lines {
        if let ChatLine::Verification {
            artifact_path,
            ok,
            override_used,
            ..
        } = line
        {
            let key = artifact_path.trim().to_ascii_lowercase();
            if !key.is_empty() {
                latest_by_path.insert(key, (*ok, *override_used));
            }
        }
    }
    (!latest_by_path.is_empty()).then(|| {
        latest_by_path
            .values()
            .all(|&(ok, override_used)| ok && !override_used)
    })
}

fn worker_verification_passed(
    rec: &SessionRecord,
    live_verdict: Option<bool>,
    overrides: Option<&crate::delivery::OverrideIndex>,
    state: ChildWorkState,
    contract_revision: Option<u32>,
) -> bool {
    if !matches!(state, ChildWorkState::Delivered | ChildWorkState::Completed) {
        return false;
    }
    let scope_to_rev = (!rec.revision_ledger.is_empty()
        || contract_revision.is_some_and(|v| v > 1))
        && !rec.submission_revisions.is_empty();
    if !scope_to_rev && let Some(passed) = live_verdict {
        return passed;
    }
    let start_idx = if scope_to_rev && let Some(rev) = contract_revision {
        let Some(pos) = rec.messages.iter().position(|m| {
            m.role == flowy_agent_core::types::Role::User
                && rec.submission_revisions.get(&m.id).copied() == Some(rev)
        }) else {
            return false;
        };
        pos
    } else {
        0
    };
    let mut latest_by_path: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for message in &rec.messages[start_idx..] {
        let is_verify_tool = matches!(
            &message.source,
            MessageSource::Tool { tool }
                if matches!(tool.as_str(), "verify_deck" | "verify_artifact")
        );
        if !is_verify_tool {
            continue;
        }
        for block in &message.content {
            let ContentBlock::ToolResult {
                content, is_error, ..
            } = block
            else {
                continue;
            };
            if is_error.unwrap_or(false) {
                continue;
            }
            let text = content
                .iter()
                .filter_map(ContentBlock::as_text)
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(ChatLine::Verification {
                artifact_path,
                ok,
                override_used,
                ..
            }) = super::observer::parse_verification_line_with_index(
                &text, overrides,
            ) {
                let key = artifact_path.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    latest_by_path.insert(key, (ok, override_used));
                }
            }
        }
    }
    if !latest_by_path.is_empty() {
        return latest_by_path
            .values()
            .all(|&(ok, override_used)| ok && !override_used);
    }
    let Some(contract) = rec.work_contract.as_ref() else {
        return false;
    };
    let deliverables = contract.writable_deliverables();
    !deliverables.is_empty()
        && deliverables.iter().all(|obj| {
            matches!(obj.verify_state, ObjectVerifyState::Passed { .. })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentHandle, LlmConfig};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn router_prompt_and_dispatch_schema_enforce_turn_discipline_and_ro_limits()
    {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "flowy-router-prompt-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let handle =
            AgentHandle::with_config(dir.clone(), LlmConfig::default());
        let router_id = handle.create_router_session().unwrap();

        let prompt =
            build_router_system_prompt(&handle.inner, &router_id, false);
        assert!(prompt.contains("ONE short opening acknowledgement sentence"));
        assert!(prompt.contains("do NOT poll `query_work_status` repeatedly"));
        assert!(prompt.contains("start with 1-2 targeted web_search calls"));
        assert!(prompt.contains("5-8 dated, sourced items"));
        assert!(prompt.contains("at most 1-3 high-value pages"));
        assert!(prompt.contains("`web_search` and `web_fetch`"));
        assert!(prompt.contains(
            "`read_only` Workers otherwise only have `read_file`/`glob`/`grep`"
        ));
        assert!(prompt.contains(
            "Reading an existing Word (.docx), Excel (.xlsx), or PowerPoint (.pptx) file is `read_only`"
        ));
        assert!(
            prompt.contains("Do not prescribe shell, Python, pandoc, or unzip")
        );

        let tool = dispatch_work_tool(Arc::downgrade(&handle.inner), router_id);
        assert!(
            tool.parameters["properties"].get("web_access").is_none(),
            "dispatch_work no longer takes web_access"
        );
        let mode_desc = tool.parameters["properties"]["mode"]["description"]
            .as_str()
            .expect("mode description must exist");
        assert!(mode_desc.contains("web_search"));
        assert!(mode_desc.contains("read_file"));
        assert!(mode_desc.contains("no shell/curl"));
        assert!(mode_desc.contains("read_write"));
        assert!(mode_desc.contains(
            "Reading an existing .docx, .xlsx, or .pptx file is `read_only`"
        ));
        let brief_desc = tool.parameters["properties"]["brief"]["description"]
            .as_str()
            .expect("brief description must exist");
        assert!(brief_desc.contains("call read_file"));

        drop(handle);
        let _ = std::fs::remove_dir_all(dir);
    }
}
