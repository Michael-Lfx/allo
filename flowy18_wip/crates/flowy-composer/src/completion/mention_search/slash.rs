//! Slash (`/`) completion matching combining installed skills and built-in
//! composer commands (`/new`, `/clear`).

use flowy_studio_ports::SkillChip;

use crate::context_chips::ContextChipKind;
use crate::input::inline_tokens::skill_token_metadata;

use super::{
    BuiltinSlashAction, MentionCandidate, MentionCategory, match_rank,
};

/// Builds `/` completion candidates combining installed skills and optional
/// built-in composer commands (`/new`, `/clear`).
///
/// Built-in commands are emitted ONLY when `allow_commands` is true (leading `/`
/// at prompt start). Skills and commands always remain in contiguous category
/// groups (never interleaved, preventing split headers in the popover). On empty
/// query, skills precede destructive/session commands so pressing `Enter`
/// immediately never clears or replaces the active draft.
#[must_use]
pub fn search_slash_candidates(
    query: &str,
    allow_commands: bool,
    installed_skills: &[SkillChip],
    new_label: &str,
    clear_label: &str,
) -> Vec<MentionCandidate> {
    let needle = query.trim().to_lowercase();
    let mut skill_scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
    for (idx, skill) in installed_skills.iter().enumerate() {
        let rank = match_rank(&needle, &skill.title, &skill.id)
            .or_else(|| match_rank(&needle, &skill.summary, ""));
        let Some(rank) = rank else {
            continue;
        };
        let (id, meta) = skill_token_metadata(&skill.id, &skill.title);
        skill_scored.push((
            rank + 1,
            idx,
            MentionCandidate {
                id,
                category: MentionCategory::SlashSkill,
                title: meta.display_label.clone(),
                hint: skill.argument_hint.clone(),
                subtitle: (!skill.summary.trim().is_empty())
                    .then(|| skill.summary.clone()),
                token_kind: meta.kind,
                display_label: meta.display_label,
                canonical_text: meta.canonical_text,
                reference: None,
                skill: meta.skill,
                builtin_action: None,
            },
        ));
    }
    skill_scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut cmd_scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
    if allow_commands {
        let builtins = [
            ("cmd:new", "/new", new_label, BuiltinSlashAction::NewTask),
            (
                "cmd:clear",
                "/clear",
                clear_label,
                BuiltinSlashAction::ClearDraft,
            ),
        ];
        for (idx, (id, cmd, desc, action)) in builtins.into_iter().enumerate() {
            let cmd_name = cmd.trim_start_matches('/');
            if let Some(rank) = match_rank(&needle, cmd_name, desc) {
                let score = if !needle.is_empty() && cmd_name == needle {
                    0
                } else {
                    rank + 1
                };
                cmd_scored.push((
                    score,
                    idx,
                    MentionCandidate {
                        id: id.to_owned(),
                        category: MentionCategory::SlashCommand,
                        title: cmd.to_owned(),
                        hint: None,
                        subtitle: Some(desc.to_owned()),
                        token_kind: ContextChipKind::Skill,
                        display_label: cmd.to_owned(),
                        canonical_text: cmd.to_owned(),
                        reference: None,
                        skill: None,
                        builtin_action: Some(action),
                    },
                ));
            }
        }
        cmd_scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    }

    let commands_first = !needle.is_empty()
        && cmd_scored.first().is_some_and(|best_cmd| {
            skill_scored
                .first()
                .is_none_or(|best_skill| best_cmd.0 < best_skill.0)
        });

    let mut out = Vec::with_capacity(skill_scored.len() + cmd_scored.len());
    if commands_first {
        out.extend(cmd_scored.into_iter().map(|(_, _, item)| item));
        out.extend(skill_scored.into_iter().map(|(_, _, item)| item));
    } else {
        out.extend(skill_scored.into_iter().map(|(_, _, item)| item));
        out.extend(cmd_scored.into_iter().map(|(_, _, item)| item));
    }
    out
}
