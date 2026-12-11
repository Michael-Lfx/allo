//! Skill script shell guard enforcing active-skill scope and scripts/ containment.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flowy_agent_core::types::ToolCallArgs;
use flowy_skills::{InstalledSkill, SkillId};

use super::has_reserved_device_component;
use super::skill_path_resolver::{
    ResolvedPathOutcome, ResolvedSkillRoot, find_suspicious_skill_reference,
    is_strictly_within, matching_skill, normalize_local_path,
    resolve_candidate_path, strip_file_uri_prefix,
};
#[cfg(windows)]
use super::skill_path_resolver::{has_disk_prefix, is_rooted_without_prefix};
use super::skill_shell_parser::{
    ShellWord, apply_directory_target, apply_directory_target_text,
    contains_nested_shell_boundary, directory_change_target,
    extract_shell_words, has_colon_outside_drive_root, has_shell_expansion,
    is_directory_change_command, is_directory_option, is_directory_pop_command,
    is_drive_relative_path, is_non_path_powershell_expression,
    starts_with_home_expansion, strip_matching_quotes,
};
use crate::handle::lock;

pub(in crate::handle) fn skill_scope(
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

enum FragmentDecision {
    Unrelated,
    AuthorizedSkillScript,
    Deny(String),
}

pub(in crate::handle) fn shell_guard(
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
        is_powershell,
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
            is_powershell,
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

fn has_reserved_device_name_component(raw: &str) -> bool {
    Path::new(raw)
        .components()
        .any(|component| match component {
            std::path::Component::Normal(part) => {
                part.to_str().is_none_or(|seg| {
                    let stem = seg.split(':').next().unwrap_or(seg);
                    has_reserved_device_component(Path::new(stem))
                })
            }
            _ => false,
        })
}

fn check_candidate_fragment(
    raw: &str,
    is_powershell: bool,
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

    let is_ps_expr =
        is_powershell && is_non_path_powershell_expression(normalized_raw);
    let lexical_invalid = normalized_raw.contains('\0')
        || crate::local_path::has_unc_or_device_prefix(normalized_raw)
        || is_drive_relative_path(normalized_raw)
        || if is_powershell {
            has_reserved_device_name_component(normalized_raw)
                || (has_colon_outside_drive_root(normalized_raw) && !is_ps_expr)
        } else {
            has_reserved_device_component(Path::new(normalized_raw))
        };
    if lexical_invalid || has_expansion || unclosed_quote || is_ps_expr {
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
