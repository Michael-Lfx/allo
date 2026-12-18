//! Worker pre-tool hook enforcing stale revisions, dependency drift, and approval bindings.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use flowy_agent_core::{
    SessionOrigin, ToolPolicyContext, ToolRegistry, ToolSource,
    tools::{ShellPolicyDecision, evaluate_shell_command},
};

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
use super::tool_target;
use crate::handle::workspace_lock::{WorkspaceAccessMode, WorkspaceLockScope};
use crate::handle::{
    HostState, ProviderApprovalBinding, RegisteredProvider, lock,
};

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
pub(in crate::handle) fn build_pre_tool_hook(
    spec: PreToolHookSpec,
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
    let root_session_id = lock(&state.live)
        .get(&session_id)
        .and_then(|s| s.root_session_id.clone())
        .unwrap_or_else(|| session_id.clone());
    Arc::new(move |call_id: &str, tool_name: &str, args| {
        let effective_mode = state.effective_permission_mode(&root_session_id);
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
                record_dispatched_mutating_effect(
                    &state,
                    claim.as_ref(),
                    call_id,
                    tool_name,
                    args,
                    isolated_staging,
                )
            } else {
                decision
            }
        };
        if !is_read_only {
            let denied = state.approvals.denied_turn_reason(&session_id);
            if let Some(reason) = denied {
                return flowy_agent_core::PreToolDecision::Deny {
                    reason: format!(
                        "USER_DENIED: user denied a risky action in this turn ({reason}); bypassing with {tool_name} is forbidden"
                    ),
                };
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
                            WorkspaceLockScope::TargetFiles(BTreeSet::from([
                                key,
                            ]));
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
                        let args_hash =
                            canonical_tool_args_hash(tool_name, args);
                        let task_id = claim
                            .as_ref()
                            .map(|(rid, _)| rid.as_str())
                            .or(submission_id.as_deref())
                            .unwrap_or(session_id.as_str());
                        let summary = format!("{tool_name}: {rel_path}");
                        match issue_scope_confirm_card(ScopeConfirmIssueInput {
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
                        }) {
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
                match has_symlink_or_unsafe_reparse_under_root(&cwd, raw_path) {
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
                let joined = if std::path::Path::new(raw_path).is_absolute() {
                    PathBuf::from(raw_path)
                } else {
                    cwd.join(raw_path)
                };
                let resolved = resolve_deepest_ancestor(&joined);
                let rollback_limit = effective_rollback_reserve_bytes(&state);
                if let Ok(meta) = flowy_core::fs::symlink_metadata(&resolved)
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
                    let args_hash = canonical_tool_args_hash(tool_name, args);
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
                        if decision == flowy_agent_core::PreToolDecision::Allow
                        {
                            state.approvals.grant_irreversible_write_bypass(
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
            let policy = evaluate_shell_command(command, &cwd);
            #[cfg(all(windows, target_arch = "x86_64"))]
            if tool_name == "powershell"
                && state.managed.get().is_some()
                && !matches!(policy, ShellPolicyDecision::Deny { .. })
                && !super::readonly_shell_fence::is_verified_readonly_shell_command(command, true)
            {
                match crate::managed_shell::install_approval_reason(command) {
                    Err(reason) => {
                        return flowy_agent_core::PreToolDecision::Deny {
                            reason: reason.to_owned(),
                        };
                    }
                    Ok(Some(reason)) => {
                        if effective_mode.is_full_access() {
                            return allow(
                                flowy_agent_core::PreToolDecision::Allow,
                            );
                        }
                        return allow(consume_or_request_approval(
                            &state,
                            &session_id,
                            tool_name,
                            args,
                            &process_nonce,
                            None,
                            format!("{tool_name} ({})", cwd.display()),
                            reason.to_owned(),
                            flowy_agent_core::log_preview(command.trim(), 512),
                        ));
                    }
                    Ok(None) => {}
                }
            }
            match policy {
                ShellPolicyDecision::Allow => {
                    return allow(flowy_agent_core::PreToolDecision::Allow);
                }
                ShellPolicyDecision::Deny { code, reason } => {
                    return flowy_agent_core::PreToolDecision::Deny {
                        reason: format!("{code}: {reason}"),
                    };
                }
                ShellPolicyDecision::Ask { reason, .. } => {
                    if effective_mode.is_full_access() {
                        return allow(flowy_agent_core::PreToolDecision::Allow);
                    }
                    let preview =
                        flowy_agent_core::log_preview(command.trim(), 160);
                    return allow(consume_or_request_approval(
                        &state,
                        &session_id,
                        tool_name,
                        args,
                        &process_nonce,
                        None,
                        format!("{tool_name} ({})", cwd.display()),
                        reason,
                        preview,
                    ));
                }
            }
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
            let decision =
                entry
                    .provider
                    .evaluate_pre_tool(tool_name, args, &policy_ctx);
            match decision {
            Some(flowy_agent_core::PreToolDecision::Ask {
                target_summary,
                risk_reason,
                command_preview,
                ..
            }) => {
                if effective_mode.is_full_access() && current_binding.is_some()
                {
                    return allow(flowy_agent_core::PreToolDecision::Allow);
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
            return Some(format!("IMMUTABLE_HOST_CONFIG: {err}"));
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
    let service = flowy_runtime::Environment::new(&cwd);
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
    let invoke = |cmd: &str| {
        hook("call", "powershell", &serde_json::json!({"command":cmd}))
    };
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
    assert!(matches!(invoke("python report.py"), PreToolDecision::Allow));
    state
        .approvals
        .record_denied_turn("test", "user declined".into());
    assert!(matches!(invoke(request), PreToolDecision::Deny { .. }));
}
