//! `ToolProvider` staging, shadowing/duplicate guards, and approval fingerprints.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use flowy_agent_core::{
    SessionOrigin, ToolDefinition, ToolProviderContext, ToolRegistry,
    ToolSource, WorkAccessMode,
};

use super::path_guard::resolve_deepest_ancestor;
use crate::handle::{ProviderApprovalBinding, RegisteredProvider};

/// Canonical host / built-in / Router tool names that extension providers may
/// never register or shadow.
const RESERVED_HOST_TOOLS: &[&str] = &[
    super::file_actions::TRASH,
    "read_file",
    "write_file",
    "edit_file",
    "glob",
    "grep",
    "todo_write",
    "bash",
    "powershell",
    "web_search",
    "web_fetch",
    flowy_agent_core::TOOL_SEARCH_NAME,
    "dispatch_work",
    "query_work_status",
    "control_work",
    "ask_user_choice",
    "inspect_file",
    "schedule_plan",
    "search_history",
    "read_history",
    "write_plan",
];

const MAX_PROVIDER_WORKER_HINT_CHARS: usize = 240;
const MAX_TOTAL_WORKER_HINTS_CHARS: usize = 1_200;

/// Compute a deterministic SHA-256 hex digest over `(tool_name, canonical(args))`
/// so `PendingCard::ToolApproval` approvals are pinned to exact invocation args.
#[must_use]
pub(in crate::handle) fn canonical_tool_args_hash(
    tool_name: &str,
    args: &serde_json::Value,
) -> String {
    let canonical = flowy_agent_core::canonical_tool_args_json(tool_name, args);
    crate::delivery::hash_bytes(canonical.as_bytes())
}

/// Canonical normalized directory key used for comparing `cwd` across Windows
/// casing and slash styles without mutating filesystems.
#[must_use]
pub(in crate::handle) fn normalize_cwd_key(cwd: &Path) -> String {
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
fn tool_definition_fingerprint(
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
        "active_skill_ids": binding.active_skill_ids,
        "canonical_args": canonical_args,
    });
    let canonical =
        flowy_agent_core::canonical_tool_args_json("__prov_approval", &payload);
    crate::delivery::hash_bytes(canonical.as_bytes())
}

#[derive(Clone)]
struct StagedProviderTool {
    definition: Arc<ToolDefinition>,
    provider_id: String,
    registration_id: u64,
    tool_fingerprint: String,
}

#[derive(Clone, Default)]
pub(in crate::handle) struct StagedProviders {
    tools: Vec<StagedProviderTool>,
    hints: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::handle) struct MountedToolProvenance {
    pub(in crate::handle) provider_id: String,
    pub(in crate::handle) registration_id: u64,
    pub(in crate::handle) tool_fingerprint: String,
}

#[derive(Default)]
pub(in crate::handle) struct MountedProviders {
    pub(in crate::handle) hints: Vec<String>,
    pub(in crate::handle) provenance: HashMap<String, MountedToolProvenance>,
}

/// Snapshot of Worker `ToolProvider::register_tools()` collected outside the
/// global `dispatch` lock and reused inside `dispatch` when metadata matches.
pub(in crate::handle) struct PreStagedWorkerProviders {
    pub(in crate::handle) skills: crate::skill_tools::SkillSnapshot,
    pub(in crate::handle) session_id: String,
    pub(in crate::handle) cwd_key: String,
    pub(in crate::handle) origin: SessionOrigin,
    pub(in crate::handle) access_mode: WorkAccessMode,
    pub(in crate::handle) active_skill_ids: Vec<String>,
    pub(in crate::handle) provider_signatures: Vec<(String, u64)>,
    pub(in crate::handle) staged: StagedProviders,
}

impl PreStagedWorkerProviders {
    #[must_use]
    pub(in crate::handle) fn matches(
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
pub(in crate::handle) fn stage_tool_providers(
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
pub(in crate::handle) fn merge_staged_providers(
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
            || crate::office::lookup(&def.name).is_some()
            || crate::office::tracked_writer(&def.name).is_some()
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
pub(in crate::handle) fn mount_tool_providers(
    registry: &ToolRegistry,
    providers: &[RegisteredProvider],
    ctx: &ToolProviderContext<'_>,
) -> MountedProviders {
    let staged = stage_tool_providers(providers, ctx);
    merge_staged_providers(registry, &staged)
}
