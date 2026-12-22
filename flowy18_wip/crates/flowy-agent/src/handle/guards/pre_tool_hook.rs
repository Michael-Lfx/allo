//! Worker pre-tool hook enforcing stale revisions, dependency drift, and approval bindings.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use flowy_agent_core::{
    SessionOrigin, ToolPolicyContext, ToolRegistry, ToolSource,
    tools::{ShellPolicyDecision, evaluate_shell_command},
};

use super::file_actions::{Action, Gate, TRASH, is_send};
use super::path_guard::{
    TargetFilesScopeCheck, classify_target_files_write_scope, confined_to,
    has_symlink_or_unsafe_reparse_under_root, resolve_deepest_ancestor,
};
use super::provider_staging::{
    MountedToolProvenance, canonical_tool_args_hash, normalize_cwd_key,
    provider_approval_hash,
};
use super::scope_confirm_gate::{
    ScopeConfirmIssueInput, effective_rollback_reserve_bytes,
    issue_scope_confirm_card,
};
use super::tool_policy::{
    ApprovalFloor, PolicyRequest, PolicyVerdict, RiskFinding, RiskKind,
    RoutedDecision, TargetRef, TargetZone, evaluate_tool_policy, route_verdict,
};
use super::tool_target;
use crate::handle::guardian::{Answer, Reviewer};
use crate::handle::workspace_lock::{WorkspaceAccessMode, WorkspaceLockScope};
use crate::handle::{
    HostState, ProviderApprovalBinding, RegisteredProvider, lock,
};
use crate::scope::action_policy::TargetPlatform;
use flowy_agent_core::PreToolDecision;
use std::sync::{Mutex, atomic::Ordering};

/// Read-only inspection and verification tools that remain permitted even
/// after a user denies a risky mutating action in the current turn.
const READ_ONLY_TOOLS: &[&str] = &[
    "read_file",
    "glob",
    "grep",
    "ls",
    "list_dir",
    "find_files",
    "verify_deck",
    "verify_artifact",
    "web_search",
    "web_fetch",
    flowy_agent_core::TOOL_SEARCH_NAME,
];

fn record_dispatched_mutating_effect(
    state: &HostState,
    claim: Option<&(String, String)>,
    call_id: &str,
    tool_name: &str,
    args: &serde_json::Value,
    isolated_staging: bool,
) -> flowy_agent_core::PreToolDecision {
    let Some((receipt_id, attempt_id)) = claim else {
        return flowy_agent_core::PreToolDecision::Allow;
    };
    let target_summary = super::tool_target(args);
    let args_hash = canonical_tool_args_hash(tool_name, args);
    match flowy_agent_core::AcceptanceQueue::new(state.root.clone())
        .record_effect_dispatched(
            receipt_id,
            attempt_id,
            flowy_agent_core::PendingExternalEffect {
                attempt_id: attempt_id.clone(),
                call_id: call_id.to_owned(),
                tool_name: tool_name.to_owned(),
                target_summary,
                args_hash,
                isolated_staging,
                outcome: flowy_agent_core::EffectOutcome::Unknown,
            },
            crate::handle::now_ms(),
        ) {
        Ok(true) => flowy_agent_core::PreToolDecision::Allow,
        Ok(false) => flowy_agent_core::PreToolDecision::Deny {
            reason: "EFFECT_NOT_RECORDED: the invocation is already recorded or its receipt is no longer owned".into(),
        },
        Err(_) => {
            state.report_storage_error();
            flowy_agent_core::PreToolDecision::Deny {
                reason: "EFFECT_NOT_RECORDED: storage failed before tool execution".into(),
            }
        }
    }
}

/// Parameters bundled for [`build_pre_tool_hook`] to keep hook wiring explicit.
pub(in crate::handle) struct PreToolHookSpec {
    pub(in crate::handle) session_id: String,
    pub(in crate::handle) submission_id: Option<String>,
    pub(in crate::handle) claim: Option<(String, String)>,
    pub(in crate::handle) expected_task_version: Option<u32>,
    pub(in crate::handle) dependency_context:
        Option<crate::handle::work::DependencyContext>,
    pub(in crate::handle) staging_output: Option<PathBuf>,
    pub(in crate::handle) cwd: PathBuf,
    pub(in crate::handle) origin: SessionOrigin,
    pub(in crate::handle) active_skill_ids: Vec<String>,
    pub(in crate::handle) state: Arc<HostState>,
    pub(in crate::handle) registry: ToolRegistry,
    pub(in crate::handle) providers: Vec<RegisteredProvider>,
    pub(in crate::handle) mounted_provenance:
        HashMap<String, MountedToolProvenance>,
    pub(in crate::handle) process_nonce: String,
    pub(in crate::handle) force_reconfirm_tools: BTreeSet<String>,
    pub(in crate::handle) allowed_write_targets: Option<BTreeSet<String>>,
    pub(in crate::handle) has_scoped_target_lock: bool,
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal approval consumer shares shell and provider Ask paths"
)]
fn consume_or_request_approval(
    state: &HostState,
    session_id: &str,
    tool_name: &str,
    args: &serde_json::Value,
    process_nonce: &str,
    provider_binding: Option<ProviderApprovalBinding>,
    target_summary: String,
    risk_reason: String,
    command_preview: String,
) -> flowy_agent_core::PreToolDecision {
    let args_hash = match &provider_binding {
        Some(binding) => provider_approval_hash(process_nonce, binding, args),
        None => canonical_tool_args_hash(tool_name, args),
    };
    if state.approvals.consume_matching_grant(
        session_id,
        tool_name,
        &args_hash,
        provider_binding.as_ref(),
    ) {
        return flowy_agent_core::PreToolDecision::Allow;
    }
    if let Some(binding) = provider_binding {
        state.approvals.record_pending_provider_approval(
            session_id,
            args_hash.clone(),
            binding,
        );
    }
    flowy_agent_core::PreToolDecision::Ask {
        target_summary,
        args_hash,
        risk_reason,
        command_preview,
    }
}

/// Build the host `PreToolHook` wired into `rpi_agent`'s `before_tool_call`
/// enforcing turn-scoped `UserDenied` anti-bypass, 3-way `shell_policy`
/// (`Allow | Ask | Deny`), provider-scoped pre-tool policies, and one-shot
/// bound approval grants.
#[cfg(test)]
pub(in crate::handle) fn build_pre_tool_hook(
    spec: PreToolHookSpec,
) -> flowy_agent_core::PreToolHook {
    build_reviewed_hook(spec, false, None, Arc::default(), None, None)
}

pub(in crate::handle) fn build_reviewed_hook(
    spec: PreToolHookSpec,
    automation: bool,
    runtime: Option<std::sync::Weak<crate::handle::AgentRuntime>>,
    write_permit: Arc<Mutex<Option<String>>>,
    staged: Option<crate::publish_tool::StagedIntentLog>,
    reviewer: Option<Reviewer>,
) -> flowy_agent_core::PreToolHook {
    let PreToolHookSpec {
        session_id,
        submission_id,
        claim,
        expected_task_version,
        dependency_context,
        staging_output,
        cwd,
        origin,
        active_skill_ids,
        state,
        registry,
        providers,
        mounted_provenance,
        process_nonce,
        force_reconfirm_tools,
        allowed_write_targets,
        has_scoped_target_lock,
    } = spec;
    let cwd_key = normalize_cwd_key(&cwd);
    let root_session_id = if automation {
        session_id.clone()
    } else {
        lock(&state.live)
            .get(&session_id)
            .and_then(|s| s.root_session_id.clone())
            .unwrap_or_else(|| session_id.clone())
    };
    let reviewer = reviewer.filter(|_| !automation);
    let service_epoch = state.service_epoch.load(Ordering::Acquire);
    let leases = Mutex::new(HashMap::new());
    let claimed = Mutex::new(BTreeSet::new());
    let can_review = reviewer.is_some();
    let file_gate = Gate::default();
    let trash_enabled = !automation
        && !has_scoped_target_lock
        && matches!(origin, SessionOrigin::Project { .. });
    file_gate.mount(&registry, &cwd, &state, trash_enabled);
    let send_names: BTreeSet<_> = registry
        .definitions()
        .iter()
        .filter(|d| is_send(d))
        .map(|d| d.name.clone())
        .collect();
    let evaluate: flowy_agent_core::PreToolHook = Arc::new(
        move |call_id: &str, tool_name: &str, args| {
            *lock(&write_permit) = None;
            let invalid = || PreToolDecision::Deny {
                reason: "STALE_APPROVAL: request is no longer current".into(),
            };
            if state.service_epoch.load(Ordering::Acquire) != service_epoch {
                return invalid();
            }
            let route = |request: &PolicyRequest<'_>,
                         evidence: Option<(&str, &str)>,
                         snapshot: Option<
                &flowy_agent_core::ScopeConfirmTargetRecord,
            >|
             -> Result<bool, String> {
                let verdict = evaluate_tool_policy(request);
                if let PolicyVerdict::HardDeny { reason, .. } = verdict {
                    return Err(reason);
                }
                loop {
                    let epoch = state.permission_epoch(&root_session_id);
                    let mode = if automation {
                        flowy_agent_core::PermissionMode::Auto
                    } else {
                        state.effective_permission_mode(&root_session_id)
                    };
                    let review = reviewer.as_ref().zip(evidence);
                    let answer =
                        match route_verdict(&verdict, mode, review.is_some()) {
                            RoutedDecision::Allow => Answer::Approve,
                            RoutedDecision::Ask => Answer::Escalate,
                            RoutedDecision::Deny => return Err(
                                "STALE_APPROVAL: request is no longer current"
                                    .into(),
                            ),
                            RoutedDecision::Review => {
                                let Some((reviewer, (action, target))) = review
                                else {
                                    return Ok(false);
                                };
                                reviewer.review(
                                    &state,
                                    &root_session_id,
                                    &session_id,
                                    action,
                                    target,
                                )
                            }
                        };
                    if answer == Answer::Invalid
                        || state.service_epoch.load(Ordering::Acquire)
                            != service_epoch
                    {
                        return Err(
                            "STALE_APPROVAL: request is no longer current"
                                .into(),
                        );
                    }
                    if review.is_some() && let Some(expected)=snapshot
                    && super::scope_confirm_gate::verify_scope_confirm_targets_unchanged(
                        &cwd, std::slice::from_ref(expected),
                    ).is_err()
                {
                    return Err("STALE_APPROVAL: request is no longer current".into());
                }
                    if epoch != state.permission_epoch(&root_session_id) {
                        continue;
                    }
                    return match answer {
                        Answer::Approve => Ok(true),
                        Answer::Escalate => Ok(false),
                        Answer::Deny => {
                            state.approvals.record_denied_turn(
                                &session_id,
                                "Guardian".into(),
                            );
                            Err("USER_DENIED: Guardian rejected this action"
                                .into())
                        }
                        Answer::Invalid => {
                            Err("STALE_APPROVAL: request is no longer current"
                                .into())
                        }
                    };
                }
            };
            let risk_route =
                |kind,
                 code: &'static str,
                 floor,
                 evidence: Option<(&str, &str)>| {
                    // The shell parser has already checked the registered command. Do
                    // not represent a host-managed install as a raw Windows shell.
                    let mut req = PolicyRequest::new(
                        "host_action",
                        TargetPlatform::current(),
                    );
                    if matches!(tool_name, "powershell" | "bash") {
                        req.targets.push(TargetRef::Subcommand {
                            summary: code.to_owned(),
                        });
                    }
                    req.extra_risks.push(RiskFinding {
                        kind,
                        code,
                        floor,
                        reviewable: evidence.is_some(),
                        target_index: None,
                        reason: code.to_owned(),
                    });
                    route(&req, evidence, None)
                };
            state
                .approvals
                .clear_irreversible_write_bypasses(&session_id);
            let is_read_only = READ_ONLY_TOOLS.contains(&tool_name)
                || registry.is_read_only(tool_name);
            if !is_read_only
                && !flowy_agent_core::is_host_orchestration_tool(tool_name)
                && let Some(expected_ver) = expected_task_version
                && let Some(cur_ver) =
                    lock(&state.worker_task_versions).get(&session_id).copied()
                && cur_ver > expected_ver
            {
                return flowy_agent_core::PreToolDecision::Deny {
                    reason: format!(
                        "STALE_REVISION: task has moved to v{cur_ver} (execution bound to v{expected_ver}); stop without further writes"
                    ),
                };
            }
            if !is_read_only
                && !flowy_agent_core::is_host_orchestration_tool(tool_name)
                && let Some(dep_ctx) = dependency_context.as_ref()
                && dep_ctx.spec.mode
                    == flowy_agent_core::DependencyMode::CurrentValid
                && let Some(cur_pred_ver) = lock(&state.worker_task_versions)
                    .get(&dep_ctx.spec.depends_on_work_id)
                    .copied()
                && cur_pred_ver > dep_ctx.bound_version
            {
                if let Some(sub) = submission_id.as_deref() {
                    state.mark_dependency_requeue(&session_id, sub);
                }
                return flowy_agent_core::PreToolDecision::Deny {
                    reason: format!(
                        "DEPENDENCY_SUPERSEDED: predecessor {} moved from v{} to v{cur_pred_ver}; re-queueing against latest valid output",
                        dep_ctx.spec.depends_on_work_id, dep_ctx.bound_version
                    ),
                };
            }
            let allow = |decision| {
                if decision == flowy_agent_core::PreToolDecision::Allow
                    && !is_read_only
                    && !flowy_agent_core::is_host_orchestration_tool(tool_name)
                {
                    let isolated_staging =
                        staging_output.as_ref().is_some_and(|output| {
                            if tool_name == "publish_file" {
                                return true;
                            }
                            if !crate::office_write::is_guarded_file_writer(
                                tool_name,
                            ) {
                                return false;
                            }
                            args.get("path")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|raw| {
                                let path =
                                    if crate::office_write::uses_output_root(
                                        tool_name,
                                    ) {
                                        crate::office_write::resolve_turn_path(
                                            cwd.to_str(),
                                            Some(output),
                                            raw,
                                        )
                                    } else {
                                        cwd.join(raw)
                                    };
                                path.to_str()
                                    .is_some_and(|raw| confined_to(output, raw))
                            })
                        });
                    if !call_id.is_empty()
                        && !lock(&claimed).insert(call_id.to_owned())
                    {
                        return invalid();
                    }
                    let outcome = record_dispatched_mutating_effect(
                        &state,
                        claim.as_ref(),
                        call_id,
                        tool_name,
                        args,
                        isolated_staging,
                    );
                    if outcome != PreToolDecision::Allow {
                        // Admission failed before execution; no one-shot grant is returned.
                        lock(&claimed).remove(call_id);
                    }
                    outcome
                } else {
                    decision
                }
            };
            if !is_read_only {
                let denied = state.approvals.denied_turn_reason(&session_id);
                if denied.is_none()
                    && let Some(log) = staged.as_ref()
                    && let Some(reason) =
                        super::staged_office_denial(log, tool_name, args)
                {
                    return PreToolDecision::Deny { reason };
                }
                #[cfg(all(windows, target_arch = "x86_64"))]
                let managed_shell =
                    tool_name == "powershell" && state.managed.get().is_some();
                #[cfg(not(all(windows, target_arch = "x86_64")))]
                let managed_shell = false;
                let name = if managed_shell {
                    "managed_powershell"
                } else {
                    tool_name
                };
                let mut base =
                    PolicyRequest::new(name, TargetPlatform::current());
                base.turn_denied_reason = denied.as_deref();
                base.is_host_orchestration =
                    flowy_agent_core::is_host_orchestration_tool(tool_name);
                if let Err(e) = route(&base, None, None) {
                    return PreToolDecision::Deny { reason: e };
                }
                if crate::office_write::is_guarded_file_writer(tool_name)
                    && let Some(raw_path) =
                        args.get("path").and_then(serde_json::Value::as_str)
                {
                    let target = std::path::Path::new(raw_path);
                    let joined = if target.is_absolute() {
                        target.to_path_buf()
                    } else {
                        cwd.join(target)
                    };
                    let resolved = resolve_deepest_ancestor(&joined);
                    if let Some(code) =
                        crate::handle::work::reserved_flowy_write_denial(
                            &cwd, target,
                        )
                        .or_else(|| {
                            crate::handle::work::reserved_flowy_write_denial(
                                &cwd, &resolved,
                            )
                        })
                    {
                        return flowy_agent_core::PreToolDecision::Deny {
                            reason: format!(
                                "{code}: model tool `{tool_name}` cannot write inside .flowy/ host metadata or reports: {raw_path}"
                            ),
                        };
                    }
                }
                if !flowy_agent_core::is_host_orchestration_tool(tool_name)
                    && let Some(reason) =
                        validate_immutable_config_args(tool_name, args)
                {
                    return flowy_agent_core::PreToolDecision::Deny { reason };
                }
                if !has_scoped_target_lock
                    && crate::office_write::is_guarded_file_writer(tool_name)
                    && let Some(raw) =
                        args.get("path").and_then(serde_json::Value::as_str)
                    && !confined_to(&cwd, raw)
                    && !staging_output
                        .as_ref()
                        .is_some_and(|root| confined_to(root, raw))
                {
                    let target = std::path::Path::new(raw);
                    if confined_to(&state.root, raw) {
                        return PreToolDecision::Deny {
                        reason:
                            "HOST_DATA_DENIED: outside the current workspace"
                                .into(),
                    };
                    }
                    if !super::host_local_write_allowed(raw)
                        || target.components().any(|c| {
                            c == std::path::Component::ParentDir
                                || c.as_os_str().eq_ignore_ascii_case(".flowy")
                        })
                    {
                        return PreToolDecision::Deny {
                        reason: "WRITE_SCOPE_RESTRICTED: rejected traversal outside workspace, symlink or unsafe reparse point".into(),
                    };
                    }
                    let (Some(parent), Some(name)) = (
                        target.parent(),
                        target.file_name().and_then(|s| s.to_str()),
                    ) else {
                        return invalid();
                    };
                    let authorized = state
                        .is_authorized_external_path(&root_session_id, raw);
                    // A worker with a declared output set cannot broaden it outside
                    // the project based only on instructions from an input document.
                    if automation
                        || (!authorized
                            && session_id != root_session_id
                            && allowed_write_targets.is_some()
                            && !state
                                .effective_permission_mode(&root_session_id)
                                .is_full_access())
                    {
                        return PreToolDecision::Deny {reason: "WRITE_SCOPE_RESTRICTED: outside declared workspace outputs".into()};
                    }
                    let limit = effective_rollback_reserve_bytes(&state);
                    let size = match flowy_core::fs::symlink_metadata(target) {
                        Ok(m) => Some(m.len()),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            None
                        }
                        Err(_) => return invalid(),
                    };
                    let mut req = PolicyRequest::new(
                        tool_name,
                        TargetPlatform::current(),
                    );
                    req.rollback_reserve_bytes = limit;
                    req.targets.push(TargetRef::Path {
                        normalized: target.into(),
                        zone: if authorized {
                            TargetZone::AuthorizedExternal
                        } else {
                            TargetZone::UnauthorizedExternal
                        },
                        exists: size.is_some(),
                        byte_size: size,
                        symlink_or_unsafe_reparse: false,
                        in_declared_write_targets: true,
                    });
                    let irreversible = size.is_some_and(|s| s > limit);
                    match route(&req, None, None) {
                        Err(reason) => return PreToolDecision::Deny { reason },
                        Ok(true) => {}
                        Ok(false) => {
                            let Ok(snapshot)=super::scope_confirm_gate::probe_scope_confirm_target(parent,name) else{return invalid()};
                            let hash = canonical_tool_args_hash(
                                tool_name,
                                &serde_json::json!([
                                    args,
                                    snapshot.expected_sha256,
                                    snapshot.byte_size
                                ]),
                            );
                            if !state.approvals.consume_matching_grant(
                                &session_id,
                                tool_name,
                                &hash,
                                None,
                            ) {
                                let task_id = claim
                                    .as_ref()
                                    .map(|(id, _)| id.as_str())
                                    .or(submission_id.as_deref())
                                    .unwrap_or(&session_id);
                                let directory_grant = !authorized
                                && !crate::handle::host_state::is_overbroad_external_root(parent);
                                let mut card = match issue_scope_confirm_card(
                                    ScopeConfirmIssueInput {
                                        state: &state,
                                        root: parent,
                                        task_id,
                                        tool_name,
                                        rel_path: name,
                                        summary: format!("{tool_name}: {raw}"),
                                        args_hash: hash,
                                        allowed_write_targets:
                                            allowed_write_targets
                                                .as_ref()
                                                .map_or_default(|set| {
                                                    set.iter()
                                                        .cloned()
                                                        .collect()
                                                }),
                                        force_irreversible: irreversible,
                                    },
                                ) {
                                    Ok(card) => card,
                                    Err(reason) => {
                                        return PreToolDecision::Deny {
                                            reason,
                                        };
                                    }
                                };
                                if let flowy_agent_core::PendingCard::ScopeConfirm {
                                ticket_id, is_frozen_inventory, ..
                            } = &mut card {
                                *is_frozen_inventory = !directory_grant;
                                lock(&state.external_tickets).insert(
                                    ticket_id.clone(),
                                    (session_id.clone(), cwd_key.clone(), normalize_cwd_key(parent)),
                                );
                            }
                                return PreToolDecision::SuspendWithCard {
                                card,
                                reason: super::tool_policy::CODE_EXTERNAL_DIR_CONFIRM.into(),
                            };
                            }
                            if !authorized
                            && !crate::handle::host_state::is_overbroad_external_root(parent)
                            && state.authorize_external_root(&root_session_id, parent).is_err()
                        {
                            return invalid();
                        }
                        }
                    }
                    let mut held = lock(&leases);
                    let key = normalize_cwd_key(target);
                    if let std::collections::hash_map::Entry::Vacant(slot) =
                        held.entry(key)
                    {
                        let Some(lease) =
                            state.workspace_locks.try_acquire_with_scope(
                                target,
                                WorkspaceAccessMode::Write,
                                WorkspaceLockScope::DirectoryExclusive,
                                &session_id,
                            )
                        else {
                            return PreToolDecision::Deny {
                                reason: "WRITE_LOCK_CONFLICT".into(),
                            };
                        };
                        slot.insert(lease);
                    }
                    drop(held);
                    let result = allow(PreToolDecision::Allow);
                    if result == PreToolDecision::Allow {
                        *lock(&write_permit) = Some(raw.to_owned());
                    }
                    if irreversible && result == PreToolDecision::Allow {
                        state.approvals.grant_irreversible_write_bypass(
                            &session_id,
                            normalize_cwd_key(&resolve_deepest_ancestor(
                                target,
                            )),
                        );
                    }
                    return result;
                }
                if !has_scoped_target_lock
                    && let Some(ref allowed) = allowed_write_targets
                {
                    match classify_target_files_write_scope(
                        &cwd, allowed, tool_name, args,
                    ) {
                        TargetFilesScopeCheck::Allowed => {}
                        TargetFilesScopeCheck::HardDeny(reason) => {
                            return flowy_agent_core::PreToolDecision::Deny {
                                reason,
                            };
                        }
                        TargetFilesScopeCheck::ExpandableWorkspaceFile {
                            key,
                            rel_path,
                            reason,
                        } => {
                            let candidate_scope =
                                WorkspaceLockScope::TargetFiles(
                                    BTreeSet::from([key]),
                                );
                            let contended_by_sibling = state
                                .workspace_locks
                                .conflicting_holders_for_scope(
                                    &cwd,
                                    WorkspaceAccessMode::Write,
                                    &candidate_scope,
                                )
                                .iter()
                                .any(|holder| holder != &session_id);
                            if contended_by_sibling {
                                return flowy_agent_core::PreToolDecision::Deny {
                                reason,
                            };
                            }
                            let target = std::path::Path::new(&rel_path);
                            let snapshot = match super::scope_confirm_gate::probe_scope_confirm_target(&cwd,&rel_path){
                            Ok(snapshot)=>snapshot,Err(reason)=>return PreToolDecision::Deny{reason},
                        };
                            let mut request = PolicyRequest::new(
                                tool_name,
                                TargetPlatform::current(),
                            );
                            request.has_scoped_write_targets = true;
                            request.rollback_reserve_bytes =
                                effective_rollback_reserve_bytes(&state);
                            request.targets.push(TargetRef::Path {
                                normalized: cwd.join(target),
                                zone: TargetZone::Workspace,
                                exists: snapshot.exists_on_disk,
                                byte_size: snapshot.byte_size,
                                symlink_or_unsafe_reparse: false,
                                in_declared_write_targets: false,
                            });
                            let name = target.to_str();
                            let approved = match route(
                                &request,
                                name.map(|n| ("expand_workspace_write", n)),
                                Some(&snapshot),
                            ) {
                                Ok(v) => v,
                                Err(reason) => {
                                    return PreToolDecision::Deny { reason };
                                }
                            };
                            if approved {
                                let mut held = lock(&leases);
                                if !held.contains_key(&rel_path) {
                                    let Some(lease) = state
                                        .workspace_locks
                                        .try_acquire_with_scope(
                                            &cwd,
                                            WorkspaceAccessMode::Write,
                                            candidate_scope,
                                            &session_id,
                                        )
                                    else {
                                        return PreToolDecision::Deny {
                                            reason: "WRITE_LOCK_CONFLICT"
                                                .into(),
                                        };
                                    };
                                    held.insert(rel_path.clone(), lease);
                                }
                                drop(held);
                                if super::scope_confirm_gate::verify_scope_confirm_targets_unchanged(&cwd,&[snapshot]).is_err(){return invalid();}
                                return allow(PreToolDecision::Allow);
                            }
                            let args_hash =
                                canonical_tool_args_hash(tool_name, args);
                            let task_id = claim
                                .as_ref()
                                .map(|(rid, _)| rid.as_str())
                                .or(submission_id.as_deref())
                                .unwrap_or(session_id.as_str());
                            let summary = format!("{tool_name}: {rel_path}");
                            match issue_scope_confirm_card(
                                ScopeConfirmIssueInput {
                                    state: &state,
                                    root: &cwd,
                                    task_id,
                                    tool_name,
                                    rel_path: &rel_path,
                                    summary,
                                    args_hash,
                                    allowed_write_targets: allowed
                                        .iter()
                                        .cloned()
                                        .collect(),
                                    force_irreversible: false,
                                },
                            ) {
                                Ok(card) => {
                                    return flowy_agent_core::PreToolDecision::SuspendWithCard {
                                    card,
                                    reason: format!(
                                        "SCOPE_CONFIRM_REQUIRED: {reason}"
                                    ),
                                };
                                }
                                Err(err) => {
                                    return flowy_agent_core::PreToolDecision::Deny {
                                    reason: format!(
                                        "WRITE_SCOPE_RESTRICTED: {err}"
                                    ),
                                };
                                }
                            }
                        }
                    }
                }
                if !has_scoped_target_lock
                    && matches!(origin, SessionOrigin::Project { .. })
                    && crate::office_write::is_guarded_file_writer(tool_name)
                    && let Some(raw_path) =
                        args.get("path").and_then(serde_json::Value::as_str)
                    && confined_to(&cwd, raw_path)
                {
                    match has_symlink_or_unsafe_reparse_under_root(
                        &cwd, raw_path,
                    ) {
                        Ok(true) => {
                            return flowy_agent_core::PreToolDecision::Deny {
                                reason: format!(
                                    "IRREVERSIBLE_WRITE_BLOCKED: refusing symlink or unsafe reparse point `{raw_path}`"
                                ),
                            };
                        }
                        Err(err) => {
                            return flowy_agent_core::PreToolDecision::Deny {
                                reason: format!(
                                    "IRREVERSIBLE_WRITE_BLOCKED: {err}"
                                ),
                            };
                        }
                        Ok(false) => {}
                    }
                    let joined = if std::path::Path::new(raw_path).is_absolute()
                    {
                        PathBuf::from(raw_path)
                    } else {
                        cwd.join(raw_path)
                    };
                    let resolved = resolve_deepest_ancestor(&joined);
                    let rollback_limit =
                        effective_rollback_reserve_bytes(&state);
                    if let Ok(meta) =
                        flowy_core::fs::symlink_metadata(&resolved)
                        && meta.is_file()
                        && !crate::local_path::is_link_or_unsafe_reparse(
                            &resolved, &meta,
                        )
                        && meta.len() > rollback_limit
                        && let Some(rel) =
                            crate::handle::work::relative_to_workspace(
                                &cwd, &resolved,
                            )
                        && let Some(rel_str) = rel.to_str()
                    {
                        let snapshot=match super::scope_confirm_gate::probe_scope_confirm_target(&cwd,rel_str) {
                        Ok(s)=>s,Err(reason)=>return PreToolDecision::Deny{reason}
                    };
                        let args_hash = canonical_tool_args_hash(
                            tool_name,
                            &serde_json::json!([
                                args,
                                snapshot.expected_sha256,
                                snapshot.byte_size
                            ]),
                        );
                        if state.approvals.consume_matching_grant(
                            &session_id,
                            tool_name,
                            &args_hash,
                            None,
                        ) {
                            let bypass_key = match crate::handle::work::normalize_irreversible_bypass_key(
                            &cwd, &resolved,
                        ) {
                            Ok(key) => key,
                            Err(err) => {
                                return flowy_agent_core::PreToolDecision::Deny {
                                    reason: format!(
                                        "IRREVERSIBLE_WRITE_BLOCKED: {err}"
                                    ),
                                };
                            }
                        };
                            let decision =
                                allow(flowy_agent_core::PreToolDecision::Allow);
                            if decision
                                == flowy_agent_core::PreToolDecision::Allow
                            {
                                state
                                    .approvals
                                    .grant_irreversible_write_bypass(
                                        &session_id,
                                        bypass_key,
                                    );
                            }
                            return decision;
                        }
                        let rel_norm = rel_str.replace('\\', "/");
                        let task_id = claim
                            .as_ref()
                            .map(|(rid, _)| rid.as_str())
                            .or(submission_id.as_deref())
                            .unwrap_or(session_id.as_str());
                        match issue_scope_confirm_card(ScopeConfirmIssueInput {
                            state: &state,
                            root: &cwd,
                            task_id,
                            tool_name,
                            rel_path: &rel_norm,
                            summary: format!(
                                "{tool_name}: {rel_norm} (exceeds CAS rollback reserve)"
                            ),
                            args_hash,
                            allowed_write_targets: allowed_write_targets
                                .as_ref()
                                .map_or_default(|set| {
                                    set.iter().cloned().collect()
                                }),
                            force_irreversible: true,
                        }) {
                            Ok(card) => {
                                return flowy_agent_core::PreToolDecision::SuspendWithCard {
                                card,
                                reason: format!(
                                    "SCOPE_CONFIRM_REQUIRED: overwriting `{rel_norm}` exceeds local CAS rollback capacity and requires explicit approval"
                                ),
                            };
                            }
                            Err(err) => {
                                return flowy_agent_core::PreToolDecision::Deny {
                                reason: format!(
                                    "IRREVERSIBLE_WRITE_BLOCKED: {err}"
                                ),
                            };
                            }
                        }
                    }
                }
            }
            if matches!(tool_name, "bash" | "powershell")
                && let Some(command) =
                    args.get("command").and_then(serde_json::Value::as_str)
            {
                if let Some(reason) =
                    registry.guard_denial(&flowy_agent_core::ToolCallArgs {
                        call_id: call_id.to_owned(),
                        name: tool_name.to_owned(),
                        arguments: args.clone(),
                    })
                {
                    return PreToolDecision::Deny { reason };
                }
                #[cfg(all(windows, target_arch = "x86_64"))]
                if tool_name == "powershell"
                    && let Some(service) = state.managed.get()
                    && let Err(message) = service.programs(
                        crate::managed_shell::required_component(args),
                    )
                {
                    return PreToolDecision::Deny {
                        reason: format!("RUNTIME_UNAVAILABLE: {message}"),
                    };
                }
                let policy = evaluate_shell_command(command, &cwd);
                let locally_allowed =
                    matches!(policy, ShellPolicyDecision::Allow);
                let explicit = policy.requires_explicit_user();
                let (kind,code,reason) = match policy {
                ShellPolicyDecision::Deny { code,reason } => {
                    return PreToolDecision::Deny { reason:format!("{code}: {reason}") };
                }
                ShellPolicyDecision::Allow if super::readonly_shell_fence::is_verified_readonly_shell_command(command,tool_name=="powershell") => {
                    return allow(PreToolDecision::Allow);
                }
                ShellPolicyDecision::Ask {reason,..} if explicit => (
                    RiskKind::PermanentUserFileDelete,
                    super::tool_policy::CODE_PERMANENT_DELETE_CONFIRM,
                    reason,
                ),
                other => (
                    RiskKind::UnverifiedCommandSideEffects,
                    super::tool_policy::CODE_UNVERIFIED_COMMAND_SIDE_EFFECTS,
                    match other {
                        ShellPolicyDecision::Ask { reason,.. }=>reason,
                        _=>super::tool_policy::CODE_UNVERIFIED_COMMAND_SIDE_EFFECTS.to_owned(),
                    },
                ),
            };
                let inspection = reviewer
                    .as_ref()
                    .filter(|_| locally_allowed)
                    .and_then(|reviewer| {
                        super::shell_review::inspection(
                            tool_name,
                            command,
                            &cwd,
                            reviewer.user_instruction(),
                        )
                    });
                let evidence = inspection.as_deref().map(|target| {
                    (crate::handle::guardian::SHELL_INSPECTION, target)
                });
                #[cfg(all(windows, target_arch = "x86_64"))]
                let (kind, code, reason, evidence) = if tool_name
                    == "powershell"
                    && state.managed.get().is_some()
                {
                    match crate::managed_shell::install_approval_reason(command)
                    {
                        Err(message) => {
                            return PreToolDecision::Deny {
                                reason: message.to_owned(),
                            };
                        }
                        Ok(Some(message)) => {
                            // The managed parser accepts exactly one pinned package.
                            let coordinate = command
                                .split_whitespace()
                                .last()
                                .map(|spec| ("install_pinned_package", spec));
                            (
                            RiskKind::ManagedDependencyInstall,
                            super::tool_policy::CODE_MANAGED_DEPENDENCY_INSTALL,
                            message.to_owned(),
                            coordinate,
                        )
                        }
                        Ok(None) => (kind, code, reason, evidence),
                    }
                } else {
                    (kind, code, reason, evidence)
                };
                let args_hash = canonical_tool_args_hash(tool_name, args);
                if state.approvals.consume_matching_grant(
                    &session_id,
                    tool_name,
                    &args_hash,
                    None,
                ) {
                    return allow(PreToolDecision::Allow);
                }
                let floor = if explicit {
                    ApprovalFloor::ExplicitUser
                } else {
                    ApprovalFloor::SessionMode
                };
                return match risk_route(kind, code, floor, evidence) {
                    Ok(true) => allow(PreToolDecision::Allow),
                    Err(reason) => PreToolDecision::Deny { reason },
                    Ok(false) => PreToolDecision::Ask {
                        args_hash,
                        target_summary: format!(
                            "{tool_name} ({})",
                            cwd.display()
                        ),
                        risk_reason: reason,
                        command_preview: flowy_agent_core::log_preview(
                            command.trim(),
                            512,
                        ),
                    },
                };
            }
            let file_action = |send: bool,
                               binding: Option<ProviderApprovalBinding>,
                               manual: bool| {
                if automation || has_scoped_target_lock || call_id.is_empty() {
                    return invalid();
                }
                let action = match Action::parse(&cwd, args, send) {
                    Ok(action) => action,
                    Err(reason) => return PreToolDecision::Deny { reason },
                };
                if !send
                    && let Some(allowed) = allowed_write_targets.as_ref()
                    && !matches!(
                        classify_target_files_write_scope(
                            &cwd,
                            allowed,
                            "write_file",
                            args
                        ),
                        TargetFilesScopeCheck::Allowed
                    )
                {
                    return PreToolDecision::Deny {
                        reason: "WRITE_SCOPE_RESTRICTED: undeclared deletion"
                            .into(),
                    };
                }
                let mut request =
                    PolicyRequest::new(tool_name, TargetPlatform::current());
                let (code, kind, declared) =
                    if let Some(dest) = action.destination.as_ref() {
                        let declared =
                            reviewer.as_ref().is_some_and(|r| r.declares(dest));
                        request.targets.push(TargetRef::Network {
                            destination: dest.clone(),
                            user_specified: declared,
                        });
                        (
                            super::tool_policy::CODE_DECLARED_EXTERNAL_SEND,
                            "send_file",
                            declared,
                        )
                    } else {
                        let code =
                            super::tool_policy::CODE_RECOVERABLE_TRASH_DELETE;
                        request.extra_risks.push(RiskFinding {
                            kind: RiskKind::RecoverableTrashDelete,
                            code,
                            floor: ApprovalFloor::SessionMode,
                            reviewable: true,
                            target_index: None,
                            reason: code.into(),
                        });
                        (code, TRASH, true)
                    };
                let approved = if manual || !declared {
                    false
                } else {
                    match route(
                        &request,
                        Some((kind, &action.summary)),
                        Some(&action.snapshot),
                    ) {
                        Ok(approved) => approved,
                        Err(reason) => return PreToolDecision::Deny { reason },
                    }
                };
                let outcome = if approved {
                    PreToolDecision::Allow
                } else {
                    consume_or_request_approval(
                        &state,
                        &session_id,
                        tool_name,
                        &action.bound_args(args),
                        &process_nonce,
                        binding,
                        action.summary.clone(),
                        code.into(),
                        action.summary.clone(),
                    )
                };
                if outcome != PreToolDecision::Allow {
                    return outcome;
                }
                let decision = allow(outcome);
                if decision == PreToolDecision::Allow {
                    file_gate.arm(
                        call_id,
                        tool_name,
                        args,
                        action,
                        &root_session_id,
                        &state,
                    );
                }
                decision
            };
            if tool_name == TRASH {
                return if trash_enabled {
                    file_action(false, None, false)
                } else {
                    invalid()
                };
            }
            if let Some(def) = registry.get(tool_name)
                && let ToolSource::Provider(owner_id) = def.source()
                && let Some(entry) = providers
                    .iter()
                    .find(|p| p.provider.id().trim() == owner_id.as_str())
            {
                let policy_ctx = ToolPolicyContext {
                    session_id: &session_id,
                    cwd: &cwd,
                    origin: &origin,
                    active_skill_ids: &active_skill_ids,
                };
                let current_binding =
                    mounted_provenance.get(tool_name).map(|prov| {
                        ProviderApprovalBinding {
                            provider_id: prov.provider_id.clone(),
                            registration_id: prov.registration_id,
                            tool_name: tool_name.to_owned(),
                            tool_fingerprint: prov.tool_fingerprint.clone(),
                            cwd_key: cwd_key.clone(),
                            active_skill_ids: active_skill_ids.clone(),
                        }
                    });
                // A provider can be replaced while its policy callback is running.
                // Never use a suspended mount to bypass the new registration.
                let still_mounted = || {
                    runtime.as_ref().is_none_or(|weak| {
                        weak.upgrade().is_some_and(|host| {
                            lock(&host.providers).iter().any(|live| {
                                live.registration_id == entry.registration_id
                                    && Arc::ptr_eq(
                                        &live.provider,
                                        &entry.provider,
                                    )
                            })
                        })
                    })
                };
                if !still_mounted() {
                    return invalid();
                }
                let decision = entry.provider.evaluate_pre_tool(
                    tool_name,
                    args,
                    &policy_ctx,
                );
                if !still_mounted() {
                    return invalid();
                }
                if is_send(&def) {
                    if let Some(
                        block @ (PreToolDecision::Deny { .. }
                        | PreToolDecision::SuspendWithCard { .. }),
                    ) = decision
                    {
                        return block;
                    }
                    if current_binding.is_none()
                        || matches!(decision, Some(PreToolDecision::Review(_)))
                    {
                        return invalid();
                    }
                    let manual = force_reconfirm_tools.contains(tool_name)
                        || matches!(
                            decision,
                            Some(PreToolDecision::Ask { .. })
                        );
                    let outcome = file_action(true, current_binding, manual);
                    return if still_mounted() { outcome } else { invalid() };
                }
                match decision {
            Some(PreToolDecision::Review(_)) => return invalid(),
            Some(flowy_agent_core::PreToolDecision::Ask {
                target_summary,
                risk_reason,
                command_preview,
                ..
            }) => {
                if current_binding.as_ref().is_some_and(|binding| {
                    binding.registration_id == entry.registration_id && binding.provider_id == *owner_id
                }) && !force_reconfirm_tools.contains(tool_name) && args["share_previews"] != true {
                    let (kind,code)=if tool_name=="skill_run_script" {
                        (RiskKind::ThirdPartyScript,super::tool_policy::CODE_THIRD_PARTY_SCRIPT)
                    }else{(RiskKind::ProviderApproval,super::tool_policy::CODE_PROVIDER_CONFIRM)};
                    match risk_route(kind,code,ApprovalFloor::SessionMode,None) {
                        Ok(true)=>return allow(PreToolDecision::Allow),
                        Err(reason)=>return PreToolDecision::Deny {reason},
                        Ok(false)=>{}
                    }
                }
                return allow(consume_or_request_approval(
                    &state,
                    &session_id,
                    tool_name,
                    args,
                    &process_nonce,
                    current_binding,
                    target_summary,
                    risk_reason,
                    command_preview,
                ));
            }
            Some(
                other @ (flowy_agent_core::PreToolDecision::Deny { .. }
                | flowy_agent_core::PreToolDecision::SuspendWithCard {
                    ..
                }),
            ) => return other,
            Some(flowy_agent_core::PreToolDecision::Allow) | None => {
                if force_reconfirm_tools.contains(tool_name) {
                    let target = tool_target(args);
                    let preview = if target.is_empty() {
                        tool_name.to_owned()
                    } else {
                        flowy_agent_core::log_preview(
                            &format!("{tool_name}({target})"),
                            160,
                        )
                    };
                    return allow(consume_or_request_approval(
                        &state,
                        &session_id,
                        tool_name,
                        args,
                        &process_nonce,
                        current_binding,
                        format!("{tool_name} ({owner_id})"),
                        "previous provider approval expired; user confirmation required"
                            .to_owned(),
                        preview,
                    ));
                }
            }
        }
            }
            allow(flowy_agent_core::PreToolDecision::Allow)
        },
    );
    if !can_review {
        return evaluate;
    }
    Arc::new(move |id, name, args| {
        if !matches!(name, "powershell" | "bash" | TRASH)
            && !send_names.contains(name)
            && !crate::office_write::is_guarded_file_writer(name)
        {
            return evaluate(id, name, args);
        }
        let evaluate = Arc::clone(&evaluate);
        let (id, name, args) = (id.to_owned(), name.to_owned(), args.clone());
        PreToolDecision::Review(flowy_agent_core::ReviewHook::new(move || {
            evaluate(&id, &name, &args)
        }))
    })
}

fn validate_immutable_config_args(
    tool_name: &str,
    args: &serde_json::Value,
) -> Option<String> {
    let obj = args.as_object()?;
    let guard = crate::scope::HostConfigGuard::default();
    let lower_tool = tool_name.to_ascii_lowercase();
    let config_tool = lower_tool.contains("config")
        || lower_tool.contains("setting")
        || lower_tool.contains("policy");
    let candidate_keys: &[&str] = if config_tool {
        &["config_key", "setting_key", "policy_key", "key", "field"]
    } else {
        &["config_key", "setting_key", "policy_key"]
    };
    for field in candidate_keys {
        if let Some(value) = obj.get(*field).and_then(serde_json::Value::as_str)
            && let Err(err) = guard.validate_model_config_key(value)
        {
            return Some(format!(
                "{}: {err}",
                super::tool_policy::CODE_IMMUTABLE_HOST_CONFIG
            ));
        }
    }
    None
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
#[test]
fn managed_shell_approval_is_one_shot_and_denial_stops_retries() {
    use crate::handle::approval_gate::ApprovedToolGrant;
    use flowy_agent_core::PreToolDecision;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_owned();
    let state = Arc::new(HostState::new(cwd.clone(), None));
    let service = flowy_runtime::Environment::for_shell_test(&cwd);
    state.managed.set(service.clone()).unwrap();
    let registry = ToolRegistry::new();
    registry.register(crate::managed_shell::definition(&cwd, &cwd, &service));
    let hook = build_pre_tool_hook(PreToolHookSpec {
        session_id: "test".into(),
        submission_id: None,
        claim: None,
        expected_task_version: None,
        dependency_context: None,
        staging_output: None,
        cwd,
        origin: SessionOrigin::Home,
        active_skill_ids: vec![],
        state: Arc::clone(&state),
        registry,
        providers: vec![],
        mounted_provenance: HashMap::new(),
        process_nonce: "nonce".into(),
        force_reconfirm_tools: BTreeSet::new(),
        allowed_write_targets: None,
        has_scoped_target_lock: false,
    });
    let sequence = std::sync::atomic::AtomicUsize::new(0);
    let invoke = |cmd: &str| {
        hook(
            &format!("call-{}", sequence.fetch_add(1, Ordering::Relaxed)),
            "powershell",
            &serde_json::json!({"command":cmd}),
        )
    };
    assert!(
        matches!(invoke("soffice --headless"), PreToolDecision::Deny { reason } if reason.contains("LibreOffice"))
    );
    let request = "uv pip install demo==1.0.0";
    let PreToolDecision::Ask { args_hash, .. } = invoke(request) else {
        panic!("missing install approval")
    };
    state.approvals.grant_tool_call(
        "test",
        ApprovedToolGrant::host("powershell".into(), args_hash),
    );
    assert_eq!(invoke(request), PreToolDecision::Allow);
    assert!(matches!(invoke(request), PreToolDecision::Ask { .. }));
    assert!(matches!(
        invoke("npm install -g test"),
        PreToolDecision::Deny { .. }
    ));
    assert!(matches!(
        invoke("python report.py"),
        PreToolDecision::Ask { .. }
    ));
    state.set_runtime_permission_mode(
        "test",
        flowy_agent_core::PermissionMode::FullAccess,
    );
    let run = |call: &str, cmd: &str| {
        hook(call, "powershell", &serde_json::json!({"command":cmd}))
    };
    assert_eq!(run("install", request), PreToolDecision::Allow);
    assert!(matches!(
        run("install", request),
        PreToolDecision::Deny { .. }
    ));
    assert_eq!(run("script", "python report.py"), PreToolDecision::Allow);
    assert!(matches!(
        run("reset", "git reset --hard"),
        PreToolDecision::Ask { .. }
    ));
    state.set_runtime_permission_mode(
        "test",
        flowy_agent_core::PermissionMode::Auto,
    );
    assert!(matches!(run("after", request), PreToolDecision::Ask { .. }));
    state
        .approvals
        .record_denied_turn("test", "user declined".into());
    assert!(matches!(invoke(request), PreToolDecision::Deny { .. }));
}
