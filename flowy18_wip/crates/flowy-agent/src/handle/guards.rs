//! Workspace tool registry facade, path confinement, skill scoping, and shell guard hooks.

use std::sync::Mutex;

use crate::skill_tools::{SkillCatalog, SkillSnapshot, same_script_authority};
use flowy_agent_core::tools::{
    GuardedWriteHook, evaluate_shell_command,
    register_builtin_tools_with_guarded_write,
};
#[cfg(test)]
use flowy_skills::InstalledSkill;
use flowy_skills::SkillId;

use super::{
    AgentWorkspace, Arc, Path, PathBuf, ToolCallArgs, ToolGuard, ToolRegistry,
    log_storage_io_error, pi_shell_definition_for_host, register_builtin_tools,
};

#[cfg(test)]
mod file_action_tests;
mod file_actions;
pub(super) use file_actions::{TRASH, trash_hash};
mod path_guard;
mod powershell_expr_fence;
mod pre_tool_hook;
mod provider_staging;
mod readonly_shell_fence;
mod scope_confirm_gate;
pub(super) mod shell_review;
mod skill_guard;
mod skill_path_resolver;
mod skill_shell_parser;
pub(in crate::handle) mod tool_policy;

pub(super) use self::path_guard::check_target_files_write_scope;
pub(super) use self::path_guard::{
    AuthorizedReadAttachments, path_guard, resolve_deepest_ancestor,
};
pub use self::path_guard::{confined_to, host_local_write_allowed};
#[cfg(test)]
pub(super) use self::pre_tool_hook::build_pre_tool_hook;
pub(super) use self::pre_tool_hook::{PreToolHookSpec, build_reviewed_hook};
pub(super) use self::provider_staging::canonical_tool_args_hash;
pub(super) use self::provider_staging::{
    MountedProviders, PreStagedWorkerProviders, merge_staged_providers,
    mount_tool_providers, normalize_cwd_key, stage_tool_providers,
};
pub(super) use self::scope_confirm_gate::{
    burn_scope_ticket, consume_scope_ticket,
    verify_scope_confirm_targets_unchanged,
};
pub(super) use self::skill_guard::{shell_guard, skill_scope};

/// In Home turns, a second shell copy of a staged Office deliverable has no
/// path-bound verification. Keep the original staged and the terminal audit intact.
pub(super) fn staged_office_guard(
    intents: crate::publish_tool::StagedIntentLog,
) -> ToolGuard {
    Arc::new(move |args| {
        staged_office_denial(&intents, &args.name, &args.arguments)
    })
}

fn staged_office_denial(
    intents: &crate::publish_tool::StagedIntentLog,
    name: &str,
    arguments: &serde_json::Value,
) -> Option<String> {
    let powershell = match name {
        "powershell" => true,
        "bash" => false,
        _ => return None,
    };
    let command = arguments.get("command")?.as_str()?;
    let names: Vec<_> = super::lock(intents)
        .iter()
        .filter_map(|(_, path, _)| {
            let path = Path::new(path);
            if !super::work::is_deterministic_office_extension(path) {
                return None;
            }
            Some(path.file_name()?.to_str()?.to_owned())
        })
        .collect();
    if names.is_empty() {
        return None;
    }
    // Match literal filenames, not substrings such as report.docx in other-report.docx.
    let references_staged_file =
        skill_shell_parser::extract_shell_words(command, powershell)
            .iter()
            .any(|word| {
                let name = word
                    .text
                    .rsplit(['/', '\\', '='])
                    .next()
                    .unwrap_or_default();
                names.iter().any(|staged| name.eq_ignore_ascii_case(staged))
            });
    if !references_staged_file
        || readonly_shell_fence::is_verified_readonly_shell_command(
            command, powershell,
        )
    {
        return None;
    }
    Some("OFFICE_ALREADY_STAGED: The verified file is already staged for delivery. Do not copy or modify it. Finish the turn if all requested files are staged.".to_owned())
}

pub(super) fn ensure_tool_cwd(root: &Path) -> PathBuf {
    let dir = root.join("sessions").join("cwd");
    if let Err(error) = flowy_core::fs::create_dir_all(&dir) {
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

#[cfg(test)]
pub fn tool_registry(
    cwd: &Path,
    data_root: &Path,
    skills: &[InstalledSkill],
    active_skills: Vec<SkillId>,
) -> ToolRegistry {
    tool_registry_with_attachments_and_hooks(
        cwd,
        data_root,
        &Arc::from(skills),
        None,
        active_skills,
        AuthorizedReadAttachments::default(),
        None,
    )
}

pub(super) fn scoped_write_tool_registry(
    business_write: &flowy_agent_store::ScopedBusinessWrite,
    data_root: &Path,
    skills: &SkillSnapshot,
    live: SkillCatalog,
    active_skills: Vec<SkillId>,
    authorized_attachments: AuthorizedReadAttachments,
    guarded_write: Option<GuardedWriteHook>,
) -> ToolRegistry {
    tool_registry_with_attachments_and_hooks(
        business_write.workspace_root(),
        data_root,
        skills,
        Some(live),
        active_skills,
        authorized_attachments,
        guarded_write,
    )
}

fn tool_registry_with_attachments_and_hooks(
    cwd: &Path,
    data_root: &Path,
    skills: &SkillSnapshot,
    live: Option<SkillCatalog>,
    active_skills: Vec<SkillId>,
    authorized_attachments: AuthorizedReadAttachments,
    guarded_write: Option<GuardedWriteHook>,
) -> ToolRegistry {
    let registry = ToolRegistry::new();
    register_builtin_tools_with_guarded_write(&registry, guarded_write);
    crate::office_read::install_office_read_file(&registry);
    registry.register(pi_shell_definition_for_host(cwd, data_root));
    // The app has no todo surface yet; expose only tools whose results the
    // host can satisfy instead of advertising one that always fails.
    registry.unregister("todo_write");
    let root = cwd.to_path_buf();
    let active = Arc::new(Mutex::new(skill_scope(skills, active_skills)));
    let skills_for_paths = Arc::clone(skills);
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
    let skills_for_shell = Arc::clone(skills);
    let skill_shell_root = cwd.to_path_buf();
    let skill_shell_guard: ToolGuard = Arc::new(move |args: &ToolCallArgs| {
        shell_guard_for_turn(
            &skill_shell_root,
            &skills_for_shell,
            live.as_ref(),
            &active,
            args,
        )
    });
    registry.add_guard(skill_shell_guard);
    registry
}

pub(super) fn shell_guard_for_turn(
    cwd: &Path,
    skills: &SkillSnapshot,
    live: Option<&SkillCatalog>,
    active: &Arc<Mutex<std::collections::HashSet<SkillId>>>,
    args: &ToolCallArgs,
) -> Option<String> {
    if matches!(args.name.as_str(), "powershell" | "bash")
        && let Some(catalog) = live
    {
        let current = super::lock(catalog).clone();
        if !Arc::ptr_eq(skills, &current) {
            let mut ids = super::lock(active).clone();
            ids.retain(|id| {
                skills.iter().any(|skill| {
                    &skill.id == id
                        && current
                            .iter()
                            .any(|new| same_script_authority(skill, new))
                })
            });
            let allowed = Arc::new(Mutex::new(ids));
            return shell_guard(cwd, skills, &allowed, args)
                .or_else(|| shell_guard(cwd, &current, &allowed, args));
        }
    }
    shell_guard(cwd, skills, active, args)
}

/// File-inspection registry for `WorkAccessMode::ReadOnly` Workers.
/// Exposes the built-in inspection tools (`read_file`, `glob`, `grep`)
/// confined by `path_guard`, with zero shell, write, Office, or publish tools.
/// Callers add the built-in `web_search` and `web_fetch` tools on top.
#[cfg(test)]
pub fn read_only_tool_registry(
    cwd: &Path,
    skills: &[InstalledSkill],
    active_skills: Vec<SkillId>,
) -> ToolRegistry {
    read_only_tool_registry_with_attachments(
        cwd,
        &Arc::from(skills),
        active_skills,
        AuthorizedReadAttachments::default(),
    )
}

pub(super) fn read_only_tool_registry_with_attachments(
    cwd: &Path,
    skills: &SkillSnapshot,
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
    let skills_for_paths = Arc::clone(skills);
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

pub use flowy_agent_core::tools::{
    has_reserved_device_component, is_windows_reparse_point,
};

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
