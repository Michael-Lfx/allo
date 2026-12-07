//! Workspace tool registry, path confinement, skill scoping, and shell guard hooks.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Mutex;

use flowy_agent_core::{
    AttachmentReference, ContextReference, PromptSubmission, SessionOrigin,
    ToolDefinition, ToolPolicyContext, ToolProviderContext, ToolSource,
    WorkAccessMode,
    tools::{ShellPolicyDecision, evaluate_shell_command},
};
use flowy_skills::{InstalledSkill, SkillId};

use super::{
    AgentWorkspace, Arc, Path, PathBuf, ProviderApprovalBinding,
    RegisteredProvider, ToolCallArgs, ToolGuard, ToolRegistry, lock,
    log_storage_io_error, pi_shell_definition_for_host, register_builtin_tools,
};

/// Canonical host / built-in / Router tool names that extension providers may
/// never register or shadow.
const RESERVED_HOST_TOOLS: &[&str] = &[
    "read_file",
    "write_file",
    "edit_file",
    "glob",
    "grep",
    "todo_write",
    "bash",
    "powershell",
    "create_deck",
    "verify_deck",
    "verify_artifact",
    "publish_file",
    "web_search",
    "web_fetch",
    flowy_agent_core::TOOL_SEARCH_NAME,
    "dispatch_work",
    "query_work_status",
    "control_work",
    "ask_user_choice",
];

const MAX_PROVIDER_WORKER_HINT_CHARS: usize = 240;
const MAX_TOTAL_WORKER_HINTS_CHARS: usize = 1_200;

/// Compute a deterministic SHA-256 hex digest over `(tool_name, canonical(args))`
/// so `PendingCard::ToolApproval` approvals are pinned to exact invocation args.
#[must_use]
pub(super) fn canonical_tool_args_hash(
    tool_name: &str,
    args: &serde_json::Value,
) -> String {
    let canonical = flowy_agent_core::canonical_tool_args_json(tool_name, args);
    crate::delivery::hash_bytes(canonical.as_bytes())
}

/// Canonical normalized directory key used for comparing `cwd` across Windows
/// casing and slash styles without mutating filesystems.
#[must_use]
pub(super) fn normalize_cwd_key(cwd: &Path) -> String {
    let resolved = resolve_deepest_ancestor(cwd);
    #[cfg(windows)]
    {
        resolved.to_string_lossy().replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        resolved.to_string_lossy().into_owned()
    }
}

/// Deterministic SHA-256 fingerprint over a provider tool's schema, exposure,
/// read-only metadata, tags, and optional provider version.
#[must_use]
pub(super) fn tool_definition_fingerprint(
    def: &ToolDefinition,
    provider_version: Option<&str>,
) -> String {
    let exposure = match def.exposure() {
        flowy_agent_core::ToolExposure::Eager => "eager",
        flowy_agent_core::ToolExposure::Deferred => "deferred",
    };
    let canonical_params =
        flowy_agent_core::canonical_tool_args_json("__schema", &def.parameters);
    let payload = serde_json::json!({
        "name": def.name,
        "description": def.description,
        "canonical_params": canonical_params,
        "read_only": def.is_read_only(),
        "exposure": exposure,
        "tags": def.tags(),
        "version": provider_version.unwrap_or(""),
    });
    let canonical =
        flowy_agent_core::canonical_tool_args_json("__tool_fp", &payload);
    crate::delivery::hash_bytes(canonical.as_bytes())
}

/// Canonical 64-hex approval digest pinned to process nonce, live provider
/// identity, tool schema/version fingerprint, normalized `cwd`, and invocation args.
#[must_use]
pub(super) fn provider_approval_hash(
    process_nonce: &str,
    binding: &ProviderApprovalBinding,
    args: &serde_json::Value,
) -> String {
    let canonical_args =
        flowy_agent_core::canonical_tool_args_json(&binding.tool_name, args);
    let payload = serde_json::json!({
        "kind": "provider_approval_v1",
        "process_nonce": process_nonce,
        "provider_id": binding.provider_id,
        "registration_id": binding.registration_id,
        "tool_name": binding.tool_name,
        "tool_fingerprint": binding.tool_fingerprint,
        "cwd_key": binding.cwd_key,
        "canonical_args": canonical_args,
    });
    let canonical =
        flowy_agent_core::canonical_tool_args_json("__prov_approval", &payload);
    crate::delivery::hash_bytes(canonical.as_bytes())
}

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
    state: &super::HostState,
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
            super::now_ms(),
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
pub(super) struct PreToolHookSpec {
    pub(super) session_id: String,
    pub(super) submission_id: Option<String>,
    pub(super) claim: Option<(String, String)>,
    pub(super) expected_task_version: Option<u32>,
    pub(super) dependency_context: Option<super::work::DependencyContext>,
    pub(super) staging_output: Option<PathBuf>,
    pub(super) cwd: PathBuf,
    pub(super) origin: SessionOrigin,
    pub(super) active_skill_ids: Vec<String>,
    pub(super) state: Arc<super::HostState>,
    pub(super) registry: ToolRegistry,
    pub(super) providers: Vec<RegisteredProvider>,
    pub(super) mounted_provenance: HashMap<String, MountedToolProvenance>,
    pub(super) process_nonce: String,
    pub(super) force_reconfirm_tools: BTreeSet<String>,
}

#[derive(Clone)]
pub(super) struct StagedProviderTool {
    pub(super) definition: Arc<ToolDefinition>,
    pub(super) provider_id: String,
    pub(super) registration_id: u64,
    pub(super) tool_fingerprint: String,
}

#[derive(Clone, Default)]
pub(super) struct StagedProviders {
    pub(super) tools: Vec<StagedProviderTool>,
    pub(super) hints: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MountedToolProvenance {
    pub(super) provider_id: String,
    pub(super) registration_id: u64,
    pub(super) tool_fingerprint: String,
}

#[derive(Default)]
pub(super) struct MountedProviders {
    pub(super) hints: Vec<String>,
    pub(super) provenance: HashMap<String, MountedToolProvenance>,
}

/// Snapshot of Worker `ToolProvider::register_tools()` collected outside the
/// global `dispatch` lock and reused inside `dispatch` when metadata matches.
pub(super) struct PreStagedWorkerProviders {
    pub(super) session_id: String,
    pub(super) cwd_key: String,
    pub(super) origin: SessionOrigin,
    pub(super) access_mode: WorkAccessMode,
    pub(super) active_skill_ids: Vec<String>,
    pub(super) provider_signatures: Vec<(String, u64)>,
    pub(super) staged: StagedProviders,
}

impl PreStagedWorkerProviders {
    #[must_use]
    pub(super) fn matches(
        &self,
        session_id: &str,
        cwd_key: &str,
        origin: &SessionOrigin,
        access_mode: WorkAccessMode,
        active_skill_ids: &[String],
        providers: &[RegisteredProvider],
    ) -> bool {
        self.session_id == session_id
            && self.cwd_key == cwd_key
            && &self.origin == origin
            && self.access_mode == access_mode
            && self.active_skill_ids == active_skill_ids
            && self.provider_signatures.len() == providers.len()
            && self.provider_signatures.iter().zip(providers.iter()).all(
                |((sid, reg_id), entry)| {
                    *reg_id == entry.registration_id
                        && sid == entry.provider.id().trim()
                },
            )
    }
}

/// Invoke `ToolProvider::register_tools()` and `worker_prompt_hint()` with zero
/// host locks held, deterministically rejecting duplicate tool names registered
/// more than once within the same provider.
pub(super) fn stage_tool_providers(
    providers: &[RegisteredProvider],
    ctx: &ToolProviderContext<'_>,
) -> StagedProviders {
    let mut staged = StagedProviders::default();
    let mut total_hint_chars = 0_usize;
    for entry in providers {
        let provider_id = entry.provider.id().trim();
        if provider_id.is_empty() {
            continue;
        }
        let staging = ToolRegistry::new_rejecting_duplicates();
        entry.provider.register_tools(ctx, &staging);
        let dup_names: HashSet<String> =
            staging.duplicate_tool_names().into_iter().collect();
        for dup in &dup_names {
            tracing::warn!(
                target: "flowy.prompt",
                provider = provider_id,
                tool = %dup,
                "refused duplicate tool name registered multiple times within the same provider"
            );
        }
        let version = entry.provider.version();
        for def in staging.definitions() {
            if dup_names.contains(&def.name) {
                continue;
            }
            let tool_fingerprint = tool_definition_fingerprint(&def, version);
            staged.tools.push(StagedProviderTool {
                definition: def,
                provider_id: provider_id.to_owned(),
                registration_id: entry.registration_id,
                tool_fingerprint,
            });
        }
        if let Some(raw_hint) = entry.provider.worker_prompt_hint(ctx) {
            let cleaned =
                raw_hint.split_whitespace().collect::<Vec<_>>().join(" ");
            if cleaned.is_empty() {
                continue;
            }
            let remaining =
                MAX_TOTAL_WORKER_HINTS_CHARS.saturating_sub(total_hint_chars);
            if remaining == 0 {
                continue;
            }
            let clamped = flowy_agent_core::log_preview(
                &cleaned,
                MAX_PROVIDER_WORKER_HINT_CHARS.min(remaining),
            );
            total_hint_chars =
                total_hint_chars.saturating_add(clamped.chars().count());
            staged.hints.push(clamped);
        }
    }
    staged
}

/// Pure in-memory merge of pre-staged provider tools into `registry` (zero
/// provider callbacks), enforcing `RESERVED_HOST_TOOLS`, cross-provider/host
/// shadowing protection, and stripping `artifact_delivery`.
pub(super) fn merge_staged_providers(
    registry: &ToolRegistry,
    staged: &StagedProviders,
) -> MountedProviders {
    let mut mounted = MountedProviders {
        hints: staged.hints.clone(),
        provenance: HashMap::new(),
    };
    for item in &staged.tools {
        let def = &item.definition;
        let trimmed = def.name.trim();
        if trimmed.is_empty() || trimmed != def.name {
            tracing::warn!(
                target: "flowy.prompt",
                provider = %item.provider_id,
                tool = %def.name,
                "refused provider tool with empty or whitespace-padded name"
            );
            continue;
        }
        if RESERVED_HOST_TOOLS.contains(&def.name.as_str())
            || registry.get(&def.name).is_some()
        {
            tracing::warn!(
                target: "flowy.prompt",
                provider = %item.provider_id,
                tool = %def.name,
                "refused provider tool shadowing reserved host tool or duplicate name"
            );
            continue;
        }
        let sanitized: ToolDefinition = (**def)
            .clone()
            .without_artifact_delivery()
            .with_source(ToolSource::Provider(item.provider_id.clone()));
        registry.register(Arc::new(sanitized));
        mounted.provenance.insert(
            def.name.clone(),
            MountedToolProvenance {
                provider_id: item.provider_id.clone(),
                registration_id: item.registration_id,
                tool_fingerprint: item.tool_fingerprint.clone(),
            },
        );
    }
    mounted
}

/// Mount all registered extension [`ToolProvider`]s into `registry` for a
/// `Worker (ReadWrite)` or legacy `Standard` turn.
pub(super) fn mount_tool_providers(
    registry: &ToolRegistry,
    providers: &[RegisteredProvider],
    ctx: &ToolProviderContext<'_>,
) -> MountedProviders {
    let staged = stage_tool_providers(providers, ctx);
    merge_staged_providers(registry, &staged)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal approval consumer shares shell and provider Ask paths"
)]
fn consume_or_request_approval(
    state: &super::HostState,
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
pub(super) fn build_pre_tool_hook(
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
    } = spec;
    let cwd_key = normalize_cwd_key(&cwd);
    Arc::new(move |call_id: &str, tool_name: &str, args| {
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
                        if !matches!(
                            tool_name,
                            "write_file" | "edit_file" | "create_deck"
                        ) {
                            return false;
                        }
                        args.get("path")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|raw| {
                                let path = cwd.join(raw);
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
        }
        if matches!(tool_name, "bash" | "powershell")
            && let Some(command) =
                args.get("command").and_then(serde_json::Value::as_str)
        {
            match evaluate_shell_command(command, &cwd) {
                ShellPolicyDecision::Allow => {
                    return allow(flowy_agent_core::PreToolDecision::Allow);
                }
                ShellPolicyDecision::Deny { code, reason } => {
                    return flowy_agent_core::PreToolDecision::Deny {
                        reason: format!("{code}: {reason}"),
                    };
                }
                ShellPolicyDecision::Ask { reason, .. } => {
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

pub(super) fn ensure_tool_cwd(root: &Path) -> PathBuf {
    let dir = root.join("sessions").join("cwd");
    if let Err(error) = std::fs::create_dir_all(&dir) {
        log_storage_io_error("create tool working directory", &dir, &error);
    }
    dir
}

pub(super) fn session_working_directory(
    root: &Path,
    workspace: Option<&AgentWorkspace>,
) -> PathBuf {
    workspace.map_or_else(|| ensure_tool_cwd(root), |item| item.root.clone())
}

/// Validated read-only file whitelist for outside-workspace attachments
/// (including `composer_staged/` files) authorized for one Worker turn.
#[derive(Clone, Debug, Default)]
pub(super) struct AuthorizedReadAttachments {
    canonical_keys: HashSet<String>,
}

fn normalize_safe_file_key(path: &Path) -> String {
    #[cfg(windows)]
    {
        path.to_string_lossy().replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

impl AuthorizedReadAttachments {
    pub(super) fn from_submission(
        data_root: &Path,
        owner_session_id: &str,
        submission: Option<&PromptSubmission>,
    ) -> Self {
        let Some(submission) = submission else {
            return Self::default();
        };
        Self::from_parts(
            data_root,
            owner_session_id,
            &submission.attachments,
            &submission.references,
        )
    }

    fn from_parts(
        data_root: &Path,
        owner_session_id: &str,
        attachments: &[AttachmentReference],
        references: &[ContextReference],
    ) -> Self {
        let mut canonical_keys = HashSet::new();
        let mut admit = |path: &Path, require_staged: bool| {
            let Some(raw) = path.to_str() else {
                return;
            };
            let Some(safe) = crate::local_path::resolve_safe_local_file(raw)
            else {
                tracing::warn!(
                    target: "flowy.sandbox",
                    path = %path.display(),
                    staged = require_staged,
                    "rejected unsafe or non-regular attachment path from worker whitelist"
                );
                return;
            };
            if require_staged {
                if !crate::session_attachments::is_authorized_managed_attachment(
                    data_root,
                    owner_session_id,
                    &safe,
                ) {
                    tracing::warn!(
                        target: "flowy.sandbox",
                        path = %path.display(),
                        resolved = %safe.display(),
                        owner = %owner_session_id,
                        "rejected staged attachment escaping composer_staged or owner session_attachments"
                    );
                    return;
                }
            } else if crate::session_attachments::is_under_managed_attachment_dir(
                data_root, &safe,
            ) {
                tracing::warn!(
                    target: "flowy.sandbox",
                    path = %path.display(),
                    resolved = %safe.display(),
                    owner = %owner_session_id,
                    "rejected non-staged attachment targeting managed attachment storage"
                );
                return;
            }
            canonical_keys.insert(normalize_safe_file_key(&safe));
        };
        for attachment in attachments {
            admit(&attachment.path, attachment.staged);
        }
        for reference in references {
            if let ContextReference::PastedSnippet {
                staged_path: Some(path),
                ..
            } = reference
            {
                admit(path, true);
            }
        }
        Self { canonical_keys }
    }

    pub(super) fn permits(&self, root: &Path, raw: &str) -> bool {
        if self.canonical_keys.is_empty() {
            return false;
        }
        let candidate = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            root.join(raw)
        };
        let Some(candidate_str) = candidate.to_str() else {
            return false;
        };
        let Some(safe) =
            crate::local_path::resolve_safe_local_file(candidate_str)
        else {
            return false;
        };
        self.canonical_keys
            .contains(&normalize_safe_file_key(&safe))
    }
}

pub fn tool_registry(
    cwd: &Path,
    data_root: &Path,
    skills: &[InstalledSkill],
    active_skills: Vec<SkillId>,
) -> ToolRegistry {
    tool_registry_with_attachments(
        cwd,
        data_root,
        skills,
        active_skills,
        AuthorizedReadAttachments::default(),
    )
}

pub(super) fn tool_registry_with_attachments(
    cwd: &Path,
    data_root: &Path,
    skills: &[InstalledSkill],
    active_skills: Vec<SkillId>,
    authorized_attachments: AuthorizedReadAttachments,
) -> ToolRegistry {
    let registry = ToolRegistry::new();
    register_builtin_tools(&registry);
    crate::office_read::install_office_read_file(&registry);
    registry.register(crate::pptx::definition());
    registry.register(pi_shell_definition_for_host(cwd, data_root));
    // The app has no todo surface yet; expose only tools whose results the
    // host can satisfy instead of advertising one that always fails.
    registry.unregister("todo_write");
    let root = cwd.to_path_buf();
    let active = Arc::new(Mutex::new(skill_scope(skills, active_skills)));
    let skills_for_paths = skills.to_vec();
    let path_active = Arc::clone(&active);
    let file_guard: ToolGuard = Arc::new(move |args: &ToolCallArgs| {
        path_guard(
            &root,
            &skills_for_paths,
            &path_active,
            &authorized_attachments,
            args,
        )
    });
    registry.add_guard(file_guard);
    let shell_root = cwd.to_path_buf();
    let policy_guard: ToolGuard = Arc::new(move |args: &ToolCallArgs| {
        shell_policy_guard(&shell_root, args)
    });
    registry.add_guard(policy_guard);
    let skills_for_shell = skills.to_vec();
    let skill_shell_root = cwd.to_path_buf();
    let skill_shell_guard: ToolGuard = Arc::new(move |args: &ToolCallArgs| {
        shell_guard(&skill_shell_root, &skills_for_shell, &active, args)
    });
    registry.add_guard(skill_shell_guard);
    registry
}

/// File-inspection registry for `WorkAccessMode::ReadOnly` Workers.
/// Exposes the built-in inspection tools (`read_file`, `glob`, `grep`)
/// confined by `path_guard`, with zero shell, write, deck, or publish tools.
/// Callers add the built-in `web_search` and `web_fetch` tools on top.
#[cfg(test)]
pub fn read_only_tool_registry(
    cwd: &Path,
    skills: &[InstalledSkill],
    active_skills: Vec<SkillId>,
) -> ToolRegistry {
    read_only_tool_registry_with_attachments(
        cwd,
        skills,
        active_skills,
        AuthorizedReadAttachments::default(),
    )
}

pub(super) fn read_only_tool_registry_with_attachments(
    cwd: &Path,
    skills: &[InstalledSkill],
    active_skills: Vec<SkillId>,
    authorized_attachments: AuthorizedReadAttachments,
) -> ToolRegistry {
    let registry = ToolRegistry::new();
    register_builtin_tools(&registry);
    crate::office_read::install_office_read_file(&registry);
    registry.unregister("write_file");
    registry.unregister("edit_file");
    registry.unregister("todo_write");
    let root = cwd.to_path_buf();
    let active = Arc::new(Mutex::new(skill_scope(skills, active_skills)));
    let skills_for_paths = skills.to_vec();
    let file_guard: ToolGuard = Arc::new(move |args: &ToolCallArgs| {
        path_guard(
            &root,
            &skills_for_paths,
            &active,
            &authorized_attachments,
            args,
        )
    });
    registry.add_guard(file_guard);
    registry
}

/// Static cross-platform safety guard for shell commands (`powershell` / `bash`).
///
/// Complements `path_guard` by blocking host-wide destructive operations,
/// credential store exfiltration, OS privilege escalation, and macOS privacy
/// dialog tampering before `pi_shell` spawns any subprocess.
pub(super) fn shell_policy_guard(
    root: &Path,
    args: &ToolCallArgs,
) -> Option<String> {
    if !matches!(args.name.as_str(), "powershell" | "bash") {
        return None;
    }
    let command = args
        .arguments
        .get("command")
        .and_then(serde_json::Value::as_str)?;
    let decision = evaluate_shell_command(command, root);
    if let Some(reason) = decision.denial_message() {
        tracing::warn!(
            target: "flowy.sandbox",
            tool = %args.name,
            reason = %reason,
            "blocked shell command by static safety policy"
        );
        return Some(reason);
    }
    None
}

/// Host policy for file tools. The platform shell is handled by dedicated
/// guards because it executes commands rather than host file paths.
///
/// `read_file` may open an absolute local regular file outside the task
/// workspace. Writes, globs, and greps stay inside the workspace or an
/// installed skill root. UNC, device, and symlink paths stay refused.
pub(super) fn path_guard(
    root: &Path,
    skills: &[InstalledSkill],
    active: &Arc<Mutex<HashSet<SkillId>>>,
    authorized_attachments: &AuthorizedReadAttachments,
    args: &ToolCallArgs,
) -> Option<String> {
    let key = match args.name.as_str() {
        "read_file" | "write_file" | "edit_file" | "glob" | "grep"
        | "create_deck" | "verify_deck" | "verify_artifact" => "path",
        _ => return None,
    };
    let raw = args.arguments.get(key).and_then(|value| value.as_str())?;
    if raw.trim().is_empty() {
        return None;
    }
    if crate::local_path::has_unc_or_device_prefix(raw) {
        return Some(format!("path escapes the working directory: {raw}"));
    }
    if confined_to(root, raw) {
        return None;
    }
    let writable = matches!(
        args.name.as_str(),
        "write_file" | "edit_file" | "create_deck"
    );
    if writable {
        return Some(format!("path escapes the working directory: {raw}"));
    }
    if matches!(args.name.as_str(), "read_file" | "grep")
        && authorized_attachments.permits(root, raw)
    {
        return None;
    }
    let path = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    };
    let Some(skill) = skills
        .iter()
        .find(|skill| confined_to(&skill.root, &path.to_string_lossy()))
    else {
        if args.name == "read_file" && host_file_read_allowed(raw) {
            return None;
        }
        return Some(format!("path escapes the working directory: {raw}"));
    };
    if matches!(args.name.as_str(), "read_file" | "grep") {
        lock(active).insert(skill.id.clone());
    }
    None
}

/// An absolute local regular file outside any private `composer_staged` or
/// `session_attachments` directory, after UNC, device, and symlink checks.
fn host_file_read_allowed(raw: &str) -> bool {
    if is_under_managed_attachment_dir(Path::new(raw)) {
        return false;
    }
    let Some(safe) = crate::local_path::resolve_safe_local_file(raw) else {
        return false;
    };
    !is_under_managed_attachment_dir(&safe)
}

fn is_under_managed_attachment_dir(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            std::path::Component::Normal(name)
                if crate::session_attachments::is_managed_attachment_dir_component(name)
        )
    })
}

pub(super) fn skill_scope(
    skills: &[InstalledSkill],
    explicit: Vec<SkillId>,
) -> HashSet<SkillId> {
    let mut active = explicit.into_iter().collect::<HashSet<_>>();
    active.extend(
        skills
            .iter()
            .filter(|skill| skill.model_auto_invocable())
            .map(|skill| skill.id.clone()),
    );
    active
}

const MAX_SHELL_FRAGMENT_DEPTH: usize = 4;

struct ResolvedSkillRoot<'a> {
    skill: &'a InstalledSkill,
    resolved_root: PathBuf,
    resolved_scripts: PathBuf,
    root_markers: Vec<String>,
}

impl<'a> ResolvedSkillRoot<'a> {
    fn new(skill: &'a InstalledSkill) -> Self {
        let resolved_root = normalize_local_path(&skill.root);
        let resolved_scripts =
            normalize_local_path(&skill.root.join("scripts"));
        let mut root_markers = Vec::with_capacity(2);
        for candidate in [skill.root.as_path(), resolved_root.as_path()] {
            let marker = normalized_path_marker(candidate);
            if !marker.is_empty() && !root_markers.contains(&marker) {
                root_markers.push(marker);
            }
        }
        Self {
            skill,
            resolved_root,
            resolved_scripts,
            root_markers,
        }
    }
}

struct ShellWord {
    text: String,
    unclosed_quote: bool,
    has_expansion: bool,
    /// Set when this word was separated from the previous one by whitespace
    /// rather than by `;`, `|`, `&`, or another command boundary. A directory
    /// change and its path argument arrive as two words in that case.
    continues_command: bool,
}

enum FragmentDecision {
    Unrelated,
    AuthorizedSkillScript,
    Deny(String),
}

enum ResolvedPathOutcome<'a> {
    Clean {
        final_path: PathBuf,
        touched_skill: Option<&'a ResolvedSkillRoot<'a>>,
    },
    UnresolvableSkill(&'a InstalledSkill),
    /// The shell can resolve this path to a place the guard cannot see.
    Unresolvable,
    Ignored,
}

pub(super) fn shell_guard(
    cwd: &Path,
    skills: &[InstalledSkill],
    active: &Arc<Mutex<HashSet<SkillId>>>,
    args: &ToolCallArgs,
) -> Option<String> {
    if !matches!(args.name.as_str(), "bash" | "powershell") || skills.is_empty()
    {
        return None;
    }
    let command = args
        .arguments
        .get("command")
        .and_then(serde_json::Value::as_str)?;
    let is_powershell = args.name == "powershell";
    let resolved_cwd = normalize_local_path(cwd);
    let resolved_skills: Vec<ResolvedSkillRoot<'_>> =
        skills.iter().map(ResolvedSkillRoot::new).collect();
    let active_ids = lock(active);

    check_shell_command_skill_paths(
        command,
        is_powershell,
        &resolved_cwd,
        &resolved_skills,
        &active_ids,
        0,
    )
}

fn check_shell_command_skill_paths(
    command: &str,
    is_powershell: bool,
    resolved_cwd: &Path,
    resolved_skills: &[ResolvedSkillRoot<'_>],
    active: &HashSet<SkillId>,
    depth: usize,
) -> Option<String> {
    // Relative words are resolved against the directory that is current when
    // that word runs. A later `cd` / `Set-Location` does not rewind earlier
    // words: those already ran from the directory that was current then.
    let mut bases = vec![resolved_cwd.to_path_buf()];
    let mut pending_directory_change = false;
    let mut pop_on_command_boundary = false;
    for word in extract_shell_words(command, is_powershell) {
        // `popd` takes effect at the next command. An argument (`popd +1`)
        // makes the restored directory ambiguous, so the pushed directory
        // stays current and later relative paths are still judged from it.
        if pop_on_command_boundary && !word.continues_command {
            pop_on_command_boundary = false;
            if bases.len() > 1 {
                bases.pop();
            }
        }
        let takes_directory_argument =
            pending_directory_change && word.continues_command;
        if takes_directory_argument
            && is_directory_option(&word.text, is_powershell)
        {
            continue;
        }

        let current_base = bases.last().cloned().unwrap_or_default();
        if let Some(reason) = evaluate_shell_word(
            &word,
            is_powershell,
            std::slice::from_ref(&current_base),
            resolved_skills,
            active,
            depth,
        ) {
            return Some(reason);
        }

        if word.has_expansion || word.unclosed_quote {
            pending_directory_change = false;
            pop_on_command_boundary = false;
            continue;
        }
        // The target is judged from the directory the command starts in, and
        // only then becomes the directory later words run from. An argument
        // that merely happens to be named `cd` does not move that directory.
        if takes_directory_argument {
            pending_directory_change = false;
            apply_directory_target(&word, &mut bases);
            continue;
        }
        pending_directory_change = false;
        if word.continues_command {
            continue;
        }
        if is_directory_pop_command(&word.text, is_powershell) {
            pop_on_command_boundary = true;
        } else if is_directory_change_command(&word.text, is_powershell) {
            pending_directory_change = true;
        } else if let Some(target) =
            directory_change_target(&word.text, is_powershell)
        {
            apply_directory_target_text(target, &mut bases);
        }
    }
    None
}

fn evaluate_shell_word(
    word: &ShellWord,
    is_powershell: bool,
    bases: &[PathBuf],
    resolved_skills: &[ResolvedSkillRoot<'_>],
    active: &HashSet<SkillId>,
    depth: usize,
) -> Option<String> {
    match check_candidate_fragment(
        &word.text,
        word.has_expansion,
        word.unclosed_quote,
        bases,
        resolved_skills,
        active,
    ) {
        FragmentDecision::Deny(reason) => return Some(reason),
        FragmentDecision::AuthorizedSkillScript
        | FragmentDecision::Unrelated => {}
    }

    if let Some((_, rhs)) = word.text.split_once('=')
        && !rhs.is_empty()
    {
        let rhs_trimmed = strip_matching_quotes(rhs);
        match check_candidate_fragment(
            rhs_trimmed,
            word.has_expansion || has_shell_expansion(rhs_trimmed),
            word.unclosed_quote,
            bases,
            resolved_skills,
            active,
        ) {
            FragmentDecision::Deny(reason) => return Some(reason),
            FragmentDecision::AuthorizedSkillScript
            | FragmentDecision::Unrelated => {}
        }
    }

    // Quote removal leaves command separators inside the word. An authorized
    // script path must not skip that nested command: `python "scripts/run.py;
    // cat ../SKILL.md"` is still one quoted word. Once the nesting bound is
    // reached the remainder is denied, so another quote layer cannot hide a
    // skill path.
    if contains_nested_shell_boundary(&word.text) {
        if depth >= MAX_SHELL_FRAGMENT_DEPTH {
            return Some(nested_shell_depth_error());
        }
        return check_shell_command_skill_paths(
            &word.text,
            is_powershell,
            bases.last().map_or_else(|| Path::new(""), PathBuf::as_path),
            resolved_skills,
            active,
            depth + 1,
        );
    }

    None
}

/// Appends the directory a `cd` / `pushd` / `Set-Location` argument names.
///
/// The new base is the lexical join of the path onto the directory that is
/// current when the command runs. Canonicalization happens later, per
/// candidate, so a directory the command itself creates (`mkdir scripts &&
/// cd scripts`) is still tracked. A target that cannot be one directory is
/// ignored and the previous base stays current.
fn apply_directory_target(word: &ShellWord, bases: &mut Vec<PathBuf>) {
    if word.has_expansion || word.unclosed_quote {
        return;
    }
    apply_directory_target_text(&word.text, bases);
}

fn apply_directory_target_text(target: &str, bases: &mut Vec<PathBuf>) {
    let current = bases.last().cloned().unwrap_or_default();
    let raw = strip_file_uri_prefix(target.trim());
    if raw.is_empty()
        || raw.contains('\0')
        || crate::local_path::has_unc_or_device_prefix(raw)
        || has_reserved_device_component(Path::new(raw))
        || is_drive_relative_path(raw)
        || raw.contains(char::is_whitespace)
    {
        return;
    }
    // Normalize so a rooted target (`/work/...`, `\work\...`) picks up the same
    // drive prefix as the skill roots. A purely lexical join leaves the root
    // without that prefix, and later relative paths then compare unequal.
    let joined = normalize_local_path(&lexical_join(&current, Path::new(raw)));
    if let Some(previous) = bases.last()
        && same_local_path(previous, &joined)
    {
        return;
    }
    bases.push(joined);
}

/// Returns the path argument of a directory-changing command word.
///
/// Only a command and one path inside the same word are recognized. Options
/// and extra arguments make the target ambiguous, so those words are skipped;
/// a bare command is handled by [`is_directory_change_command`] and consumes
/// the next word instead.
fn directory_change_target(text: &str, is_powershell: bool) -> Option<&str> {
    let (command, rest) = text.split_once(char::is_whitespace)?;
    let rest = rest.trim();
    if rest.is_empty() || rest.contains(char::is_whitespace) {
        return None;
    }
    is_directory_change_command(command, is_powershell).then_some(rest)
}

fn command_name(text: &str) -> &str {
    let name = text
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(text)
        .trim_matches('"')
        .trim_matches('\'');
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name)
}

fn is_directory_change_command(text: &str, is_powershell: bool) -> bool {
    if text.contains(char::is_whitespace) {
        return false;
    }
    let name = command_name(text);
    if is_powershell {
        name.eq_ignore_ascii_case("cd")
            || name.eq_ignore_ascii_case("chdir")
            || name.eq_ignore_ascii_case("pushd")
            || name.eq_ignore_ascii_case("set-location")
            || name.eq_ignore_ascii_case("sl")
    } else {
        name == "cd" || name == "pushd"
    }
}

fn is_directory_pop_command(text: &str, is_powershell: bool) -> bool {
    if text.contains(char::is_whitespace) {
        return false;
    }
    let name = command_name(text);
    if is_powershell {
        name.eq_ignore_ascii_case("popd")
            || name.eq_ignore_ascii_case("pop-location")
    } else {
        name == "popd"
    }
}

/// Options whose following argument is the directory, not another flag.
fn is_directory_option(text: &str, is_powershell: bool) -> bool {
    if is_powershell {
        text.eq_ignore_ascii_case("-path")
            || text.eq_ignore_ascii_case("-literalpath")
    } else {
        text == "-P" || text == "-L" || text == "--"
    }
}

fn lexical_join(base: &Path, path: &Path) -> PathBuf {
    let mut components = path.components().peekable();
    let starts_with_prefix =
        matches!(components.peek(), Some(std::path::Component::Prefix(_)));
    let has_root_dir = path
        .components()
        .any(|component| matches!(component, std::path::Component::RootDir));
    let mut current = if starts_with_prefix || has_root_dir {
        PathBuf::new()
    } else {
        base.to_path_buf()
    };
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
            }
            std::path::Component::RootDir => {
                current.push(component.as_os_str());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if matches!(
                    current.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    current.pop();
                }
            }
            std::path::Component::Normal(part) => current.push(part),
        }
    }
    current
}

fn check_candidate_fragment(
    raw: &str,
    has_expansion: bool,
    unclosed_quote: bool,
    bases: &[PathBuf],
    resolved_skills: &[ResolvedSkillRoot<'_>],
    active: &HashSet<SkillId>,
) -> FragmentDecision {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return FragmentDecision::Unrelated;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return FragmentDecision::Unrelated;
    }
    let normalized_raw = strip_file_uri_prefix(trimmed);

    // `~` and `~/...` expand to the user profile in both bash and PowerShell,
    // and installed skills live under that profile. The expansion has an
    // empty static prefix, so it never reaches the marker check below.
    if starts_with_home_expansion(normalized_raw) {
        return FragmentDecision::Deny(home_relative_skill_path_error());
    }

    let lexical_invalid = normalized_raw.contains('\0')
        || crate::local_path::has_unc_or_device_prefix(normalized_raw)
        || has_reserved_device_component(Path::new(normalized_raw))
        || is_drive_relative_path(normalized_raw);
    if lexical_invalid || has_expansion || unclosed_quote {
        if let Some(skill) = find_suspicious_skill_reference(
            normalized_raw,
            bases,
            resolved_skills,
        ) {
            return FragmentDecision::Deny(unresolvable_skill_path_error(
                skill,
            ));
        }
        if lexical_invalid {
            return FragmentDecision::Deny(unresolved_shell_path_error(
                normalized_raw,
            ));
        }
        return FragmentDecision::Unrelated;
    }

    let path = Path::new(normalized_raw);
    let mut attempts = Vec::with_capacity(bases.len().saturating_add(1));
    for base in bases {
        attempts.push(resolve_candidate_path(
            path,
            base,
            resolved_skills,
            false,
        ));
        #[cfg(windows)]
        if is_rooted_without_prefix(path) && has_disk_prefix(base) {
            attempts.push(resolve_candidate_path(
                path,
                base,
                resolved_skills,
                true,
            ));
        }
    }

    let mut authorized = false;
    for outcome in attempts {
        match evaluate_resolved_outcome(outcome, resolved_skills, active) {
            FragmentDecision::Deny(reason) => {
                return FragmentDecision::Deny(reason);
            }
            FragmentDecision::AuthorizedSkillScript => {
                authorized = true;
            }
            FragmentDecision::Unrelated => {}
        }
    }

    if authorized {
        FragmentDecision::AuthorizedSkillScript
    } else {
        FragmentDecision::Unrelated
    }
}

fn evaluate_resolved_outcome<'a>(
    outcome: ResolvedPathOutcome<'a>,
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
    active: &HashSet<SkillId>,
) -> FragmentDecision {
    match outcome {
        ResolvedPathOutcome::Ignored => FragmentDecision::Unrelated,
        ResolvedPathOutcome::Unresolvable => {
            FragmentDecision::Deny(unresolved_shell_path_error(""))
        }
        ResolvedPathOutcome::UnresolvableSkill(skill) => {
            FragmentDecision::Deny(unresolvable_skill_path_error(skill))
        }
        ResolvedPathOutcome::Clean {
            final_path,
            touched_skill,
        } => {
            if let Some(entry) = matching_skill(&final_path, resolved_skills) {
                if !is_strictly_within(&entry.resolved_scripts, &final_path) {
                    return FragmentDecision::Deny(
                        outside_scripts_skill_error(entry.skill),
                    );
                }
                if !entry.skill.scripts_enabled {
                    return FragmentDecision::Deny(
                        script_permission_disabled_error(entry.skill),
                    );
                }
                if !active.contains(&entry.skill.id) {
                    return FragmentDecision::Deny(
                        inactive_skill_script_error(entry.skill),
                    );
                }
                return FragmentDecision::AuthorizedSkillScript;
            }
            if let Some(entry) = touched_skill {
                return FragmentDecision::Deny(unresolvable_skill_path_error(
                    entry.skill,
                ));
            }
            FragmentDecision::Unrelated
        }
    }
}

fn resolve_candidate_path<'a>(
    path: &Path,
    resolved_cwd: &Path,
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
    anchor_rooted_to_cwd_prefix: bool,
) -> ResolvedPathOutcome<'a> {
    let mut components = path.components().peekable();
    let starts_with_prefix =
        matches!(components.peek(), Some(std::path::Component::Prefix(_)));
    let has_root_dir = path
        .components()
        .any(|component| matches!(component, std::path::Component::RootDir));

    // PowerShell drive-qualified relative form (`C:foo`, `C:..\skills`). The
    // shell resolves it from the process's current directory on that drive,
    // which this guard cannot know. Fail closed instead of ignoring it.
    if starts_with_prefix && !has_root_dir {
        if let Some(skill) =
            find_marker_skill(&path.to_string_lossy(), resolved_skills)
        {
            return ResolvedPathOutcome::UnresolvableSkill(skill);
        }
        return ResolvedPathOutcome::Unresolvable;
    }

    let mut current = if starts_with_prefix {
        PathBuf::new()
    } else if has_root_dir {
        if anchor_rooted_to_cwd_prefix {
            match resolved_cwd.components().next() {
                Some(std::path::Component::Prefix(prefix)) => {
                    PathBuf::from(prefix.as_os_str())
                }
                _ => PathBuf::new(),
            }
        } else {
            PathBuf::new()
        }
    } else {
        resolved_cwd.to_path_buf()
    };

    let mut missing_depth: usize = 0;
    let mut touched_skill = matching_skill(&current, resolved_skills);

    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
            }
            std::path::Component::RootDir => {
                current.push(component.as_os_str());
                if missing_depth == 0
                    && let Ok(canon) = std::fs::canonicalize(&current)
                {
                    current = crate::local_path::strip_verbatim_prefix(&canon);
                }
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if missing_depth > 0 {
                    current.pop();
                    missing_depth -= 1;
                } else if matches!(
                    current.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    current.pop();
                    if let Ok(canon) = std::fs::canonicalize(&current) {
                        current =
                            crate::local_path::strip_verbatim_prefix(&canon);
                    }
                }
            }
            std::path::Component::Normal(part) => {
                current.push(part);
                if missing_depth == 0 {
                    match std::fs::symlink_metadata(&current) {
                        Ok(meta) => {
                            if let Ok(canon) = std::fs::canonicalize(&current) {
                                current =
                                    crate::local_path::strip_verbatim_prefix(
                                        &canon,
                                    );
                            } else if meta.file_type().is_symlink()
                                || is_windows_reparse_point(&meta)
                            {
                                if let Some(entry) =
                                    touched_skill.or_else(|| {
                                        matching_skill(
                                            &current,
                                            resolved_skills,
                                        )
                                    })
                                {
                                    return ResolvedPathOutcome::UnresolvableSkill(
                                        entry.skill,
                                    );
                                }
                                return ResolvedPathOutcome::Ignored;
                            } else {
                                missing_depth = 1;
                            }
                        }
                        Err(_) => {
                            missing_depth = 1;
                        }
                    }
                } else {
                    missing_depth += 1;
                }
            }
        }
        if touched_skill.is_none() {
            touched_skill = matching_skill(&current, resolved_skills);
        }
    }

    ResolvedPathOutcome::Clean {
        final_path: current,
        touched_skill,
    }
}

fn find_suspicious_skill_reference<'a>(
    raw: &str,
    bases: &[PathBuf],
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
) -> Option<&'a InstalledSkill> {
    if let Some(skill) = find_marker_skill(raw, resolved_skills) {
        return Some(skill);
    }
    let prefix = static_prefix_before_expansion(raw);
    if prefix.is_empty() {
        return None;
    }
    let path = Path::new(prefix);
    bases.iter().find_map(|base| {
        match resolve_candidate_path(path, base, resolved_skills, false) {
            ResolvedPathOutcome::UnresolvableSkill(skill) => Some(skill),
            ResolvedPathOutcome::Clean {
                final_path,
                touched_skill,
            } => matching_skill(&final_path, resolved_skills)
                .or(touched_skill)
                .map(|entry| entry.skill),
            ResolvedPathOutcome::Unresolvable
            | ResolvedPathOutcome::Ignored => None,
        }
    })
}

fn find_marker_skill<'a>(
    raw: &str,
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
) -> Option<&'a InstalledSkill> {
    let normalized = normalize_marker_text(raw);
    resolved_skills
        .iter()
        .find(|entry| {
            entry
                .root_markers
                .iter()
                .any(|marker| contains_path_marker(&normalized, marker))
        })
        .map(|entry| entry.skill)
}

fn matching_skill<'a>(
    candidate: &Path,
    resolved_skills: &'a [ResolvedSkillRoot<'a>],
) -> Option<&'a ResolvedSkillRoot<'a>> {
    resolved_skills
        .iter()
        .filter(|entry| within(&entry.resolved_root, candidate))
        .max_by_key(|entry| entry.resolved_root.as_os_str().len())
}

fn normalize_local_path(path: &Path) -> PathBuf {
    crate::local_path::strip_verbatim_prefix(&resolve_deepest_ancestor(path))
}

fn normalized_path_marker(path: &Path) -> String {
    normalize_marker_text(&path.to_string_lossy())
        .trim_end_matches('/')
        .to_owned()
}

fn normalize_marker_text(raw: &str) -> String {
    let slash = raw.replace('\\', "/");
    #[cfg(windows)]
    {
        slash.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        slash
    }
}

fn contains_path_marker(haystack: &str, marker: &str) -> bool {
    if marker.is_empty() {
        return false;
    }
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(marker) {
        let start = offset + pos;
        let end = start + marker.len();
        let before_ok = haystack[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_ascii_alphanumeric() && ch != '_');
        let after_ok = haystack[end..].chars().next().is_none_or(|ch| {
            matches!(
                ch,
                '/' | ' '
                    | '\t'
                    | '\n'
                    | '\r'
                    | '"'
                    | '\''
                    | ';'
                    | '|'
                    | '&'
                    | ')'
                    | ','
                    | '$'
                    | '*'
                    | '?'
                    | '%'
                    | '{'
                    | '['
            )
        });
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
        while !haystack.is_char_boundary(offset) {
            offset += 1;
        }
    }
    false
}

fn static_prefix_before_expansion(raw: &str) -> &str {
    let cut = raw
        .find(['$', '*', '?', '`', '{', '['])
        .into_iter()
        .chain(env_percent_expansion_start(raw))
        .min();
    let prefix = cut.map_or(raw, |idx| &raw[..idx]);
    prefix.trim_end_matches(['/', '\\'])
}

fn env_percent_expansion_start(raw: &str) -> Option<usize> {
    let first = raw.find('%')?;
    let rest = &raw[first + 1..];
    let second = rest.find('%')?;
    (second > 0).then_some(first)
}

fn has_shell_expansion(raw: &str) -> bool {
    raw.contains(['$', '*', '?', '`', '{', '}', '[', ']'])
        || raw.contains('~')
        || env_percent_expansion_start(raw).is_some()
}

/// A path the shell expands from a home directory before this guard can see it.
///
/// `~` and `~/...` do that in both bash and PowerShell. `$HOME`, `${HOME}`,
/// `$env:USERPROFILE`, and `%USERPROFILE%` do it through the environment.
/// Installed skills live under that profile, and the expanded text has no
/// static prefix, so the marker check never sees it. A tilde later in a name
/// (`file~1`) is a literal character and is not matched here.
fn starts_with_home_expansion(raw: &str) -> bool {
    if let Some(rest) = raw.strip_prefix('~') {
        // `~+` and `~-` are bash's current and previous directories.
        if rest.starts_with(['+', '-']) {
            return false;
        }
        return true;
    }
    const HOME_PREFIXES: &[&str] = &[
        "$home",
        "${home}",
        "$env:userprofile",
        "$env:home",
        "%userprofile%",
        "%home%",
    ];
    let lower = raw.to_ascii_lowercase();
    HOME_PREFIXES.iter().any(|prefix| {
        let Some(rest) = lower.strip_prefix(prefix) else {
            return false;
        };
        rest.is_empty() || rest.starts_with(['/', '\\'])
    })
}

/// PowerShell drive-qualified relative path (`C:foo`, `C:..\skills`).
///
/// The shell resolves it from the process's current directory on that drive,
/// which is not the workspace directory this guard tracked.
fn is_drive_relative_path(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !matches!(bytes.get(2), Some(b'\\' | b'/'))
}

fn contains_nested_shell_boundary(raw: &str) -> bool {
    raw.chars().any(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '\'' | '"' | ';' | '|' | '&' | '(' | ')' | '<' | '>' | ','
            )
    })
}

fn strip_matching_quotes(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &raw[1..raw.len() - 1]
    } else {
        raw
    }
}

fn strip_file_uri_prefix(raw: &str) -> &str {
    let Some(prefix) = raw.get(..7) else {
        return raw;
    };
    if !prefix.eq_ignore_ascii_case("file://") {
        return raw;
    }
    let rest = &raw[7..];
    #[cfg(windows)]
    {
        if let Some(after_slash) = rest.strip_prefix('/') {
            let bytes = after_slash.as_bytes();
            if bytes.len() >= 2
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
            {
                return after_slash;
            }
        }
    }
    rest
}

#[cfg(windows)]
fn is_rooted_without_prefix(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(std::path::Component::RootDir)
    )
}

#[cfg(windows)]
fn has_disk_prefix(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(_))
    )
}

fn same_local_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        let left = left
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase();
        let right = right
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase();
        left == right
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn is_strictly_within(root: &Path, candidate: &Path) -> bool {
    within(root, candidate) && !same_local_path(root, candidate)
}

fn extract_shell_words(command: &str, is_powershell: bool) -> Vec<ShellWord> {
    let mut words = Vec::new();
    let mut chars = command.chars().peekable();
    let mut current = String::new();
    let mut quoted = false;
    let mut unclosed_quote = false;
    let mut has_expansion = false;
    let mut continues_command = false;

    let flush = |words: &mut Vec<ShellWord>,
                 current: &mut String,
                 quoted: &mut bool,
                 unclosed_quote: &mut bool,
                 has_expansion: &mut bool,
                 continues_command: &mut bool| {
        if !current.is_empty() || *quoted {
            let text = std::mem::take(current);
            let expansion =
                *has_expansion || env_percent_expansion_start(&text).is_some();
            words.push(ShellWord {
                text,
                unclosed_quote: *unclosed_quote,
                has_expansion: expansion,
                continues_command: *continues_command,
            });
            *quoted = false;
            *unclosed_quote = false;
            *has_expansion = false;
            *continues_command = false;
        }
    };

    while let Some(ch) = chars.next() {
        if ch.is_whitespace()
            || matches!(ch, ';' | '|' | '&' | '(' | ')' | '<' | '>' | ',')
        {
            // Whitespace keeps the next word in the same simple command, so
            // `cd scripts` can be told apart from `cd; scripts`.
            let continues_next =
                ch.is_whitespace() && (!current.is_empty() || quoted);
            flush(
                &mut words,
                &mut current,
                &mut quoted,
                &mut unclosed_quote,
                &mut has_expansion,
                &mut continues_command,
            );
            continues_command = continues_next;
            continue;
        }
        match ch {
            '\'' => {
                quoted = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '\'' {
                        if is_powershell && chars.peek() == Some(&'\'') {
                            chars.next();
                            current.push('\'');
                        } else {
                            closed = true;
                            break;
                        }
                    } else {
                        if matches!(inner, '*' | '?') {
                            has_expansion = true;
                        }
                        current.push(inner);
                    }
                }
                if !closed {
                    unclosed_quote = true;
                }
            }
            '"' => {
                quoted = true;
                let mut closed = false;
                while let Some(inner) = chars.next() {
                    if inner == '"' {
                        closed = true;
                        break;
                    }
                    if is_powershell && inner == '`' {
                        if let Some(escaped) = chars.next() {
                            current.push(escaped);
                        }
                        continue;
                    }
                    if !is_powershell && inner == '\\' {
                        if let Some(&next) = chars.peek()
                            && matches!(next, '"' | '\\' | '$' | '`')
                        {
                            chars.next();
                            current.push(next);
                            continue;
                        }
                        current.push('\\');
                        continue;
                    }
                    if matches!(inner, '$' | '`' | '*' | '?') {
                        has_expansion = true;
                    }
                    current.push(inner);
                }
                if !closed {
                    unclosed_quote = true;
                }
            }
            '`' if is_powershell => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                } else {
                    has_expansion = true;
                }
            }
            '\\' if !is_powershell => {
                if let Some(escaped) = chars.next() {
                    current.push(escaped);
                } else {
                    current.push('\\');
                }
            }
            other => {
                if matches!(
                    other,
                    '$' | '*' | '?' | '`' | '{' | '}' | '[' | ']'
                ) {
                    has_expansion = true;
                }
                current.push(other);
            }
        }
    }

    flush(
        &mut words,
        &mut current,
        &mut quoted,
        &mut unclosed_quote,
        &mut has_expansion,
        &mut continues_command,
    );
    words
}

fn script_permission_disabled_error(skill: &InstalledSkill) -> String {
    format!(
        "skill \"{}\" does not have script permission; enable it in My Skills before running skill scripts",
        skill.name
    )
}

fn inactive_skill_script_error(skill: &InstalledSkill) -> String {
    format!(
        "skill \"{}\" is not active in this turn; activate it and enable script permission in My Skills before running skill scripts",
        skill.name
    )
}

fn outside_scripts_skill_error(skill: &InstalledSkill) -> String {
    if !skill.scripts_enabled {
        return script_permission_disabled_error(skill);
    }
    format!(
        "skill \"{}\" only allows shell execution under scripts/; enable script permission in My Skills and target a file inside scripts/",
        skill.name
    )
}

fn unresolvable_skill_path_error(skill: &InstalledSkill) -> String {
    format!(
        "skill \"{}\" path could not be safely resolved to an authorized scripts/ file; enable script permission in My Skills and pass an explicit path inside scripts/",
        skill.name
    )
}

fn unresolved_shell_path_error(raw: &str) -> String {
    let detail = if raw.is_empty() {
        String::new()
    } else {
        format!(" ({raw})")
    };
    format!(
        "shell path{detail} could not be safely resolved; pass an explicit path inside the workspace or an authorized skill scripts/ directory"
    )
}

fn home_relative_skill_path_error() -> String {
    "shell path expands from the home directory, where installed skills are stored; pass an explicit path inside the workspace or an authorized skill scripts/ directory".to_owned()
}

fn nested_shell_depth_error() -> String {
    "shell command nests quoted commands too deeply to scan for skill paths; pass the skill script path directly instead of wrapping it in nested quotes".to_owned()
}

pub use flowy_agent_core::tools::{
    has_reserved_device_component, is_windows_reparse_point,
};

pub fn confined_to(root: &Path, raw: &str) -> bool {
    if raw.trim().is_empty()
        || raw.contains('\0')
        || crate::local_path::has_unc_or_device_prefix(raw)
    {
        return false;
    }
    let path = Path::new(raw);
    if has_reserved_device_component(path) {
        return false;
    }
    // Reject Windows drive-relative (`C:foo`) or rooted-without-drive (`\foo`)
    // paths on Windows, and walk component-by-component canonicalizing existing
    // symlinks/junctions BEFORE folding `..` so `link/../outside` can never
    // lexically collapse inside `root` while the OS follows `link` outside.
    let resolved_root = resolve_deepest_ancestor(root);
    let mut current = if path.is_absolute() {
        PathBuf::new()
    } else {
        let has_prefix_or_root = path.components().any(|c| {
            matches!(
                c,
                std::path::Component::Prefix(_) | std::path::Component::RootDir
            )
        });
        if has_prefix_or_root {
            return false;
        }
        resolved_root.clone()
    };
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
            }
            std::path::Component::RootDir => {
                current.push(component.as_os_str());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !current.pop() {
                    return false;
                }
                if let Ok(canon) = std::fs::canonicalize(&current) {
                    current = canon;
                }
            }
            std::path::Component::Normal(part) => {
                current.push(part);
                if let Ok(meta) = std::fs::symlink_metadata(&current) {
                    if let Ok(canon) = std::fs::canonicalize(&current) {
                        current = canon;
                    } else if meta.file_type().is_symlink()
                        || is_windows_reparse_point(&meta)
                    {
                        // Dangling symlink or NTFS junction: fail closed
                        // rather than trusting a lexical target.
                        return false;
                    }
                }
            }
        }
    }
    let candidate = resolve_deepest_ancestor(&current);
    within(&resolved_root, &candidate)
}

pub(super) fn resolve_deepest_ancestor(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    // Walk top-down component by component, canonicalizing every existing prefix
    // BEFORE folding `.` / `..`. Once a non-existent segment begins
    // (`missing_depth > 0`), track suffix depth explicitly so trailing or
    // intermediate `..` never abort ancestor canonicalization (unlike
    // `Path::file_name()`, which returns `None` when ending in `..`) and still
    // re-enable canonicalization if `..` climbs back to the existing ancestor.
    let mut current = PathBuf::new();
    let mut missing_depth: usize = 0;
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
            }
            std::path::Component::RootDir => {
                current.push(component.as_os_str());
                if missing_depth == 0
                    && let Ok(canon) = std::fs::canonicalize(&current)
                {
                    current = canon;
                }
            }
            std::path::Component::CurDir => {
                if current.as_os_str().is_empty()
                    && missing_depth == 0
                    && let Ok(canon) = std::fs::canonicalize(".")
                {
                    current = canon;
                }
            }
            std::path::Component::Normal(part) => {
                current.push(part);
                if missing_depth == 0 {
                    if let Ok(canon) = std::fs::canonicalize(&current) {
                        current = canon;
                    } else {
                        missing_depth = 1;
                    }
                } else {
                    missing_depth += 1;
                }
            }
            std::path::Component::ParentDir => {
                if missing_depth > 0 {
                    current.pop();
                    missing_depth -= 1;
                } else if matches!(
                    current.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    current.pop();
                    if let Ok(canon) = std::fs::canonicalize(&current) {
                        current = canon;
                    }
                } else if !matches!(
                    current.components().next_back(),
                    Some(
                        std::path::Component::Prefix(_)
                            | std::path::Component::RootDir
                    )
                ) {
                    current.push(component.as_os_str());
                }
            }
        }
    }
    if current.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        current
    }
}

pub(super) fn within(root: &Path, candidate: &Path) -> bool {
    crate::local_path::is_within_local_dir(root, candidate)
}

pub(super) fn tool_target(args: &serde_json::Value) -> String {
    for key in [
        "description",
        "path",
        "file_path",
        "command",
        "query",
        "pattern",
        "target",
    ] {
        if let Some(value) = args.get(key).and_then(serde_json::Value::as_str) {
            return value.to_owned();
        }
    }
    String::new()
}
