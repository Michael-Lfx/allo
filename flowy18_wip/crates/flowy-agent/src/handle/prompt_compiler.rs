//! Lock-free skill resolution, submission context compilation, and prompt assembly.
//!
//! Pure transformation helpers invoked by `handle::submit`, `handle::router`,
//! and `handle::observer`; never acquires any `HostState` or `Engine` lock.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use flowy_agent_core::{
    ContextReference, MAX_SKILL_INVOCATIONS, ModelRoute, OpenaiThinkingFormat,
    PromptSubmission, PromptTurn, SkillInvocationRef,
    types::{ContentBlock, Message, MessageSource, Role},
};
use flowy_skills::{
    InstalledSkill, SkillId, format_available_skills, format_skill_invocation,
};

use crate::config::LlmConfig;

pub(super) const BASE_BEHAVIOR_PROMPT: &str = "Always respond in the same language as the user's latest message unless explicitly asked otherwise.";

/// Compose the full literal brief for L3 semantic verification across turns so
/// narrow follow-ups (e.g. "只改日期为 2026-12-01") preserve earlier turns'
/// unrevoked requirements while explicitly prioritizing the latest revision.
pub(super) fn compose_semantic_brief(
    messages: &[Message],
    current_prompt: &str,
) -> String {
    const MAX_BRIEF_CHARS: usize = 2_000;
    let prior: Vec<String> = messages
        .iter()
        .filter(|msg| {
            msg.role == Role::User
                && matches!(msg.source, MessageSource::User)
                && msg.display_text.as_deref() != Some("")
        })
        .map(|msg| msg.text().trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect();
    if current_prompt.trim().is_empty() {
        let start = prior.len().saturating_sub(4);
        return prior[start..]
            .join("\n\n")
            .chars()
            .take(MAX_BRIEF_CHARS)
            .collect();
    }
    if prior.is_empty() {
        return current_prompt.to_owned();
    }
    // Always place the latest user instruction FIRST so L3's 2,000-char prompt
    // cap never chops off the newest override/modification request; fill the
    // remaining budget with prior turns (preserving original turn order).
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = write!(
        out,
        "当前最新修改要求（与前序要求冲突时以本轮为准）：\n{current_prompt}"
    );
    let header = "\n\n原始与前序用户要求（未在本轮修改的部分仍须满足）：\n";
    let used = out.chars().count();
    let remaining_for_prior =
        MAX_BRIEF_CHARS.saturating_sub(used + header.chars().count());
    if remaining_for_prior == 0 {
        return out;
    }
    let mut selected: Vec<(usize, String)> = Vec::new();
    let mut budget = remaining_for_prior;
    for (idx, text) in prior.iter().enumerate().rev() {
        if budget < 16 {
            break;
        }
        let prefix = format!("[Turn {}] ", idx + 1);
        let overhead = prefix.chars().count() + 1;
        if budget <= overhead {
            break;
        }
        let take_chars = budget - overhead;
        let snippet: String = text.chars().take(take_chars).collect();
        budget = budget.saturating_sub(overhead + snippet.chars().count());
        selected.push((idx + 1, snippet));
    }
    if !selected.is_empty() {
        selected.reverse();
        out.push_str(header);
        for (turn_no, snippet) in selected {
            let _ = writeln!(out, "[Turn {turn_no}] {snippet}");
        }
    }
    out
}

pub(super) fn model_route(config: &LlmConfig) -> ModelRoute {
    let provider = if config.provider.is_empty() {
        "flowy".to_owned()
    } else {
        config.provider.clone()
    };
    // Only the Flowy gateway speaks the DeepSeek-style `thinking` switch;
    // BYOK endpoints get no switch so they keep their own defaults.
    let thinking_wire = provider
        .eq_ignore_ascii_case("flowy")
        .then_some(OpenaiThinkingFormat::Deepseek);
    ModelRoute {
        provider,
        model: if config.model.is_empty() {
            "mock".into()
        } else {
            config.model.clone()
        },
        base_url: config.base_url.clone(),
        context_window: config.context_window,
        max_tokens: config.max_tokens,
        turn_id: None,
        session_id: None,
        supports_vision: config.effective_supports_vision(),
        thinking: None,
        thinking_wire,
    }
}

pub(super) struct CompiledSkillPrompt {
    pub(super) prompt: PromptTurn,
    pub(super) active_skills: Vec<SkillId>,
    pub(super) inherited_skills: Vec<SkillInvocationRef>,
}

fn resolve_installed_skill<'a>(
    reference: &str,
    skills: &'a [InstalledSkill],
) -> Result<&'a InstalledSkill, &'static str> {
    let name = reference.trim();
    if name.is_empty() {
        return Err("notice.skill_not_found");
    }
    let mut matches: Vec<&InstalledSkill> = skills
        .iter()
        .filter(|skill| {
            skill.name == name
                || format!("{}/{}", skill.id.owner_handle, skill.id.slug)
                    == name
                || format!(
                    "{}/{}@{}",
                    skill.id.owner_handle, skill.id.slug, skill.id.version
                ) == name
        })
        .collect();
    match matches.len() {
        0 => Err("notice.skill_not_found"),
        1 => Ok(matches.remove(0)),
        _ => Err("notice.skill_ambiguous"),
    }
}

pub(super) fn normalize_skill_invocations(
    refs: &[SkillInvocationRef],
) -> Vec<SkillInvocationRef> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in refs {
        let skill_id = item.skill_id.trim();
        if skill_id.is_empty() || !seen.insert(skill_id.to_owned()) {
            continue;
        }
        if out.len() >= MAX_SKILL_INVOCATIONS {
            tracing::warn!(
                target: "flowy.prompt",
                max = MAX_SKILL_INVOCATIONS,
                omitted = skill_id,
                "capped explicit skill invocations at MAX_SKILL_INVOCATIONS"
            );
            break;
        }
        let label = item.display_label.trim();
        out.push(SkillInvocationRef {
            skill_id: skill_id.to_owned(),
            display_label: if label.is_empty() {
                skill_id.to_owned()
            } else {
                label.to_owned()
            },
        });
    }
    out
}

fn synthesize_submission_display(submission: &PromptSubmission) -> String {
    let mut parts = Vec::new();
    for att in &submission.attachments {
        let name = att.display_name.trim();
        if name.is_empty() {
            let path_text = att.path.display().to_string();
            if !path_text.trim().is_empty() {
                parts.push(format!("[{path_text}]"));
            }
        } else {
            parts.push(format!("[{name}]"));
        }
    }
    if parts.is_empty() {
        for reference in &submission.references {
            let label = reference.summary_label();
            let label = label.trim();
            if !label.is_empty() {
                parts.push(format!("@{label}"));
            }
        }
    }
    if parts.is_empty()
        && let Some(quote) = submission.quote.as_ref()
    {
        let excerpt = quote.excerpt.trim();
        if !excerpt.is_empty() {
            parts.push(format!("> {excerpt}"));
        } else if let Some(summary) = quote
            .attachment_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("> {summary}"));
        } else if let Some(preview_name) = quote
            .preview_image
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty())
        {
            parts.push(format!("> [{preview_name}]"));
        }
    }
    parts.join(" ")
}

pub(super) fn followup_display_text(
    text: &str,
    submission: Option<&PromptSubmission>,
) -> String {
    let Some(sub) = submission else {
        return text.to_owned();
    };
    if let Some(display) = sub
        .display_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return display.to_owned();
    }
    let body = sub.text.trim();
    if !sub.skills.is_empty() {
        let badges: Vec<String> = sub
            .skills
            .iter()
            .take(MAX_SKILL_INVOCATIONS)
            .filter_map(|skill| {
                let label = skill.display_label.trim();
                if label.is_empty() {
                    let id = skill.skill_id.trim();
                    (!id.is_empty()).then(|| format!("/skill:{id}"))
                } else {
                    Some(format!("/{label}"))
                }
            })
            .collect();
        if !badges.is_empty() {
            let prefix = badges.join(" ");
            return if body.is_empty() {
                prefix
            } else {
                format!("{prefix} {body}")
            };
        }
    }
    if !body.is_empty() {
        return body.to_owned();
    }
    let synthesized = synthesize_submission_display(sub);
    if !synthesized.is_empty() {
        return synthesized;
    }
    text.to_owned()
}

pub(super) fn prepare_skill_prompt(
    text: &str,
    structured: Option<&PromptSubmission>,
    skills: &[InstalledSkill],
) -> Result<CompiledSkillPrompt, &'static str> {
    let raw_text =
        structured.map_or_else(|| text.trim(), |sub| sub.text.trim());
    let (legacy_ref, body_text) =
        if let Some(command) = raw_text.strip_prefix("/skill:") {
            let (name, args) = command
                .split_once(char::is_whitespace)
                .map_or((command, ""), |(n, a)| (n, a.trim()));
            let name = name.trim();
            if name.is_empty() {
                return Err("notice.skill_not_found");
            }
            (Some(name), args)
        } else {
            (None, raw_text)
        };

    let mut requested: Vec<(&str, Option<&str>)> = Vec::new();
    if let Some(name) = legacy_ref {
        requested.push((name, None));
    }
    if let Some(sub) = structured {
        for skill_ref in &sub.skills {
            let label = skill_ref.display_label.trim();
            requested.push((
                skill_ref.skill_id.as_str(),
                (!label.is_empty()).then_some(label),
            ));
        }
    }

    let mut resolved: Vec<(&InstalledSkill, String)> = Vec::new();
    let mut seen_ids = HashSet::new();
    for (reference, explicit_label) in requested {
        let skill = resolve_installed_skill(reference, skills)?;
        if !seen_ids.insert(skill.id.clone()) {
            continue;
        }
        if resolved.len() >= MAX_SKILL_INVOCATIONS {
            tracing::warn!(
                target: "flowy.prompt",
                max = MAX_SKILL_INVOCATIONS,
                omitted = %skill.name,
                "capped compiled prompt skills at MAX_SKILL_INVOCATIONS"
            );
            continue;
        }
        let label =
            explicit_label.map_or_else(|| skill.name.clone(), str::to_owned);
        resolved.push((skill, label));
    }

    let active_skills: Vec<SkillId> =
        resolved.iter().map(|(skill, _)| skill.id.clone()).collect();
    let inherited_skills: Vec<SkillInvocationRef> = resolved
        .iter()
        .map(|(skill, label)| SkillInvocationRef {
            skill_id: format!(
                "{}/{}@{}",
                skill.id.owner_handle, skill.id.slug, skill.id.version
            ),
            display_label: label.clone(),
        })
        .collect();

    let model = if resolved.is_empty() {
        body_text.to_owned()
    } else {
        let mut blocks: Vec<String> = resolved
            .iter()
            .map(|(skill, _)| format_skill_invocation(skill, None))
            .collect();
        if !body_text.is_empty() {
            blocks.push(body_text.to_owned());
        }
        blocks.join("\n\n")
    };

    let explicit_display = structured
        .and_then(|sub| sub.display_text.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let display = if let Some(explicit) = explicit_display {
        Some(explicit)
    } else if resolved.is_empty() {
        structured
            .filter(|_| body_text.is_empty())
            .map(synthesize_submission_display)
            .filter(|s| !s.is_empty())
    } else if legacy_ref.is_some()
        && structured.is_none_or(|sub| sub.skills.is_empty())
    {
        Some(raw_text.to_owned())
    } else {
        let badges = resolved
            .iter()
            .map(|(_, label)| format!("/{label}"))
            .collect::<Vec<_>>()
            .join(" ");
        if body_text.is_empty() {
            Some(badges)
        } else {
            Some(format!("{badges} {body_text}"))
        }
    };

    let prompt = match display {
        Some(display_text) => PromptTurn::with_display(model, display_text),
        None => PromptTurn::plain(model),
    };
    Ok(CompiledSkillPrompt {
        prompt,
        active_skills,
        inherited_skills,
    })
}

pub(super) fn append_submission_context_to_prompt(
    prompt: &mut PromptTurn,
    data_root: &Path,
    owner_session_id: &str,
    submission: &PromptSubmission,
    knowledge_bodies: &HashMap<String, String>,
) -> Result<(), &'static str> {
    let mut lines = Vec::new();
    for reference in &submission.references {
        match reference {
            ContextReference::WorkspaceFile {
                path,
                display_label,
                is_dir,
            } => {
                let kind = if *is_dir { "directory" } else { "file" };
                let label = display_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(label) = label {
                    lines.push(format!(
                        "- workspace_{kind}: {} (label: {label})",
                        path.display()
                    ));
                } else {
                    lines.push(format!(
                        "- workspace_{kind}: {}",
                        path.display()
                    ));
                }
            }
            ContextReference::DeliverableArtifact {
                artifact_id,
                display_name,
            } => {
                let name = display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(artifact_id.as_str());
                lines.push(format!(
                    "- deliverable_artifact: id={artifact_id} name={name}"
                ));
            }
            ContextReference::ConversationThread { session_id, title } => {
                let label = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(session_id.as_str());
                lines.push(format!(
                    "- conversation_thread: session_id={session_id} title={label}"
                ));
            }
            ContextReference::ExternalUrl { url, display_label } => {
                let label = display_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(label) = label {
                    lines.push(format!(
                        "- external_url: {url} (label: {label})"
                    ));
                } else {
                    lines.push(format!("- external_url: {url}"));
                }
            }
            ContextReference::PastedSnippet {
                staging_id,
                staged_path,
                byte_len,
                line_count,
                preview,
            } => {
                let safe_path = staged_path
                    .as_ref()
                    .and_then(|p| p.to_str())
                    .and_then(crate::local_path::resolve_safe_local_file)
                    .filter(|safe| {
                        crate::session_attachments::is_authorized_managed_attachment(
                            data_root,
                            owner_session_id,
                            safe,
                        )
                    });
                let preview_note = preview
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_default(|p| {
                        format!(
                            " preview=\"{}\"",
                            flowy_agent_core::log_preview(p, 120)
                        )
                    });
                if let Some(safe) = safe_path {
                    lines.push(format!(
                        "- pasted_snippet (read_only): staging_id={staging_id} bytes={byte_len} lines={line_count} path={}{preview_note}",
                        safe.display()
                    ));
                } else {
                    lines.push(format!(
                        "- pasted_snippet: staging_id={staging_id} bytes={byte_len} lines={line_count}{preview_note}"
                    ));
                }
            }
            ContextReference::ConnectorResource {
                connector_id,
                resource_id,
                display_label,
            } => {
                let label = display_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(resource_id.as_str());
                lines.push(format!(
                    "- connector_resource: connector={connector_id} resource={resource_id} label={label}"
                ));
            }
            ContextReference::KnowledgeEntry {
                entry_id,
                source_kind,
                name,
                usage,
                excerpt: _,
            } => {
                // Fail closed strictly by stable `entry_id`: a deleted or
                // unknown entry must NEVER fall back to a stale excerpt or a
                // same-name peer entry.
                let Some(raw_body) = knowledge_bodies.get(entry_id) else {
                    return Err("notice.knowledge_not_found");
                };
                let sanitize_inline = |s: &str| {
                    s.split_whitespace().collect::<Vec<_>>().join(" ")
                };
                let inline_opt = |opt: &Option<String>| {
                    opt.as_deref()
                        .map(sanitize_inline)
                        .filter(|s| !s.is_empty())
                };
                let safe_id = sanitize_inline(entry_id);
                let label = inline_opt(name).unwrap_or_else(|| safe_id.clone());
                let source = inline_opt(source_kind)
                    .unwrap_or_else(|| "knowledge".to_owned());
                let mut line = format!(
                    "- knowledge_entry: id={safe_id} source={source} name={label}"
                );
                if let Some(u) = inline_opt(usage) {
                    line.push_str(" usage=");
                    line.push_str(&u);
                }
                let body = raw_body.trim();
                if !body.is_empty() {
                    let bounded: String = body.chars().take(2000).collect();
                    line.push_str("\n  ");
                    line.push_str(&bounded.replace('\n', "\n  "));
                }
                lines.push(line);
            }
            ContextReference::Opus { opus_id, title } => {
                let sanitize_inline = |s: &str| {
                    s.split_whitespace().collect::<Vec<_>>().join(" ")
                };
                let safe_id = sanitize_inline(opus_id);
                let label = title
                    .as_deref()
                    .map(sanitize_inline)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| safe_id.clone());
                lines.push(format!("- opus: id={safe_id} title={label}"));
            }
        }
    }
    for attachment in &submission.attachments {
        let Some(raw) = attachment.path.to_str() else {
            continue;
        };
        let Some(safe) = crate::local_path::resolve_safe_local_file(raw) else {
            continue;
        };
        if attachment.staged {
            if !crate::session_attachments::is_authorized_managed_attachment(
                data_root,
                owner_session_id,
                &safe,
            ) {
                continue;
            }
        } else if crate::session_attachments::is_under_managed_attachment_dir(
            data_root, &safe,
        ) {
            continue;
        }
        lines.push(format!(
            "- attachment (read_only): name={} mime={} bytes={} staged={} path={}",
            attachment.display_name,
            attachment.mime,
            attachment.byte_len,
            attachment.staged,
            safe.display()
        ));
    }
    if lines.is_empty() {
        return Ok(());
    }
    if !prompt.model.trim().is_empty() {
        prompt.model.push_str("\n\n");
    }
    prompt.model.push_str("[SubmissionContext]\n");
    prompt.model.push_str(&lines.join("\n"));
    Ok(())
}

pub(super) fn extract_authorized_image_blocks(
    data_root: &Path,
    owner_session_id: &str,
    submission: &PromptSubmission,
) -> Vec<ContentBlock> {
    let mut seen = HashSet::new();
    let mut images = Vec::new();
    for attachment in &submission.attachments {
        let Some(mime_type) = flowy_agent_core::normalize_vision_image_mime(
            &attachment.mime,
            Some(&attachment.path),
        ) else {
            continue;
        };
        let Some(raw) = attachment.path.to_str() else {
            continue;
        };
        let Some(safe) = crate::local_path::resolve_safe_local_file(raw) else {
            continue;
        };
        if attachment.staged {
            if !crate::session_attachments::is_authorized_managed_attachment(
                data_root,
                owner_session_id,
                &safe,
            ) {
                continue;
            }
        } else if crate::session_attachments::is_under_managed_attachment_dir(
            data_root, &safe,
        ) {
            continue;
        }
        #[cfg(windows)]
        let dedup_key =
            safe.to_string_lossy().replace('/', "\\").to_lowercase();
        #[cfg(not(windows))]
        let dedup_key = safe.to_string_lossy().into_owned();
        if !seen.insert(dedup_key) {
            continue;
        }
        images.push(ContentBlock::Image {
            path: crate::local_path::strip_verbatim_prefix(&safe),
            mime_type: mime_type.to_owned(),
            display_name: attachment.display_name.clone(),
            byte_len: attachment.byte_len,
            width: None,
            height: None,
            sha256: None,
        });
    }
    images
}

/// Returns `true` when `dir` contains at least one user-visible file or folder
/// outside the current turn's `outputs/<current_submission>` directory and
/// dot-prefixed metadata (including deliverables from earlier turns).
pub(super) fn workspace_has_user_files(
    dir: &Path,
    current_submission: &str,
) -> bool {
    let Ok(entries) = flowy_core::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return true;
        };
        if name.starts_with('.') {
            continue;
        }
        if name == "outputs" {
            if let Ok(sub_entries) = flowy_core::fs::read_dir(entry.path())
                && sub_entries.flatten().any(|sub| {
                    sub.file_name().to_str() != Some(current_submission)
                })
            {
                return true;
            }
            continue;
        }
        return true;
    }
    false
}

pub(super) fn append_skill_listing(
    base: &str,
    skills: &[InstalledSkill],
) -> String {
    let listing = format_available_skills(skills);
    match (base.trim().is_empty(), listing.is_empty()) {
        (true, true) => String::new(),
        (false, true) => base.to_owned(),
        (true, false) => listing,
        (false, false) => format!("{base}\n\n{listing}"),
    }
}

#[cfg(test)]
mod workspace_probe_tests {
    use super::workspace_has_user_files;

    #[test]
    fn ignores_internal_outputs_and_dotfiles_but_detects_user_files() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-ws-probe-{}", super::super::next_stamp()));
        std::fs::create_dir_all(dir.join("outputs/submission-1")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        assert!(
            !workspace_has_user_files(&dir, "submission-1"),
            "workspace with only current submission dir and dotfiles must be treated as empty"
        );
        std::fs::create_dir_all(dir.join("outputs/submission-0")).unwrap();
        std::fs::write(
            dir.join("outputs/submission-0/index.html"),
            "<h1>prev</h1>",
        )
        .unwrap();
        assert!(
            workspace_has_user_files(&dir, "submission-1"),
            "prior turn deliverables under outputs/ must be detected as non-empty"
        );
        let _ = std::fs::remove_dir_all(dir.join("outputs/submission-0"));
        std::fs::write(dir.join("index.html"), "<h1>hi</h1>").unwrap();
        assert!(
            workspace_has_user_files(&dir, "submission-1"),
            "workspace with user-visible files must be detected as non-empty"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod thinking_wire_route_tests {
    use super::model_route;
    use crate::config::LlmConfig;
    use flowy_agent_core::OpenaiThinkingFormat;

    #[test]
    fn only_flowy_gateway_routes_declare_the_thinking_wire() {
        let flowy = LlmConfig {
            provider: "flowy".into(),
            model: "AIPC-qwen3.8-flash".into(),
            ..LlmConfig::default()
        };
        let route = model_route(&flowy);
        assert_eq!(route.thinking_wire, Some(OpenaiThinkingFormat::Deepseek));
        assert_eq!(route.thinking, None, "no business intent by default");

        let byok = LlmConfig {
            provider: "openai".into(),
            model: "gpt-test".into(),
            ..LlmConfig::default()
        };
        assert_eq!(model_route(&byok).thinking_wire, None);
    }
}
