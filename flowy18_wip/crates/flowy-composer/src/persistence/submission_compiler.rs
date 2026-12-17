//! Compiles composer [`InputContent`] + inline tokens + quote + attachments
//! into [`flowy_agent::PromptSubmission`], and serializes inline-token
//! selections into canonical clipboard text for `Copy` / `Cut`.

use std::collections::HashSet;
use std::ops::Range;

use flowy_agent::{
    AttachmentReference, ContextReference, MAX_SKILL_INVOCATIONS,
    PromptSubmission, SkillInvocationRef,
};
use flowy_ui::InputContent;

use crate::completion::KnowledgeMentionSeed;
use crate::context_chips::ContextChipKind;
use crate::input::inline_tokens::ComposerTokenCatalog;
use crate::quote::{ActiveQuote, compose_quoted_prompt};

/// Compiles live editor [`InputContent`] and attached metadata into a
/// structured [`PromptSubmission`] ready for `flowy-agent`.
#[must_use]
pub fn compile_prompt_submission(
    content: &InputContent,
    catalog: &ComposerTokenCatalog,
    active_quote: Option<&ActiveQuote>,
    attachments: &[AttachmentReference],
) -> PromptSubmission {
    let raw_text = content.text();
    let mut skills: Vec<SkillInvocationRef> = Vec::new();
    let mut seen_skills: HashSet<String> = HashSet::new();
    let mut references: Vec<ContextReference> = Vec::new();
    let mut seen_refs: HashSet<String> = HashSet::new();
    let mut merged_attachments: Vec<AttachmentReference> = Vec::new();
    let mut seen_attachment_keys: HashSet<String> = HashSet::new();

    let mut body_buf = String::with_capacity(raw_text.len());
    let mut display_body_buf = String::with_capacity(raw_text.len());
    let mut cursor = 0_usize;
    let mut has_structured_tokens = false;

    for span in content.tokens() {
        let range = span.range();
        if range.start < cursor || range.end > raw_text.len() {
            continue;
        }
        has_structured_tokens = true;
        body_buf.push_str(&raw_text[cursor..range.start]);
        display_body_buf.push_str(&raw_text[cursor..range.start]);

        let token = span.token();
        let meta = catalog.get(token.id().as_ref());
        let is_skill = meta.is_some_and(|m| m.kind == ContextChipKind::Skill)
            || token.id().starts_with("skill:");

        if is_skill {
            let skill_ref =
                meta.and_then(|m| m.skill.clone()).unwrap_or_else(|| {
                    SkillInvocationRef {
                        skill_id: token
                            .id()
                            .strip_prefix("skill:")
                            .unwrap_or_else(|| token.id().as_ref())
                            .to_owned(),
                        display_label: token.label().to_string(),
                    }
                });
            push_skill_unique(&mut skills, &mut seen_skills, skill_ref);
        } else {
            let canonical = meta.map_or_else(
                || token.text().to_string(),
                |m| m.canonical_text.clone(),
            );
            body_buf.push_str(&canonical);
            let label = token.label();
            if !label.starts_with('@') && !label.starts_with("http") {
                display_body_buf.push('@');
            }
            display_body_buf.push_str(label.as_ref());
            if let Some(meta) = meta {
                if let Some(reference) = &meta.reference {
                    push_reference_unique(
                        &mut references,
                        &mut seen_refs,
                        reference.clone(),
                    );
                }
                if let Some(att) = &meta.attachment {
                    push_attachment_unique(
                        &mut merged_attachments,
                        &mut seen_attachment_keys,
                        att.clone(),
                    );
                }
            } else if let Some(entry_id) =
                token.id().as_ref().strip_prefix("knowledge:")
            {
                // Preserve orphaned knowledge token IDs so downstream
                // validation fails closed instead of silently dropping them.
                push_reference_unique(
                    &mut references,
                    &mut seen_refs,
                    ContextReference::KnowledgeEntry {
                        entry_id: entry_id.to_owned(),
                        source_kind: None,
                        name: Some(token.label().to_string()),
                        usage: None,
                        excerpt: None,
                    },
                );
            }
        }
        cursor = range.end;
    }

    if cursor < raw_text.len() {
        body_buf.push_str(&raw_text[cursor..]);
        display_body_buf.push_str(&raw_text[cursor..]);
    }

    for att in attachments {
        push_attachment_unique(
            &mut merged_attachments,
            &mut seen_attachment_keys,
            att.clone(),
        );
    }

    let (cleaned_body, cleaned_display_body) =
        if !has_structured_tokens && active_quote.is_none() {
            if body_buf.trim().is_empty() {
                (String::new(), String::new())
            } else {
                (body_buf, display_body_buf)
            }
        } else {
            (
                normalize_post_token_body(&body_buf),
                normalize_post_token_body(&display_body_buf),
            )
        };
    let text = if cleaned_body.is_empty() {
        String::new()
    } else {
        compose_quoted_prompt(active_quote, &cleaned_body)
    };

    let display_text = build_display_text(
        &skills,
        &cleaned_display_body,
        active_quote,
        has_structured_tokens || !skills.is_empty(),
    );

    let quote = active_quote
        .filter(|q| !q.excerpt.trim().is_empty())
        .map(ActiveQuote::to_prompt_quote);

    PromptSubmission {
        text,
        display_text,
        skills,
        references,
        attachments: merged_attachments,
        quote,
    }
}

/// Returns every `KnowledgeEntry` `entry_id` in `submission` that is missing
/// from `live_entries`.
///
/// Resolution is strictly by stable `entry_id` — NEVER by `name`, `usage`, or
/// array position — so a draft referencing deleted entry A fails cleanly
/// without ever falling back to same-name entry B.
#[must_use]
pub fn find_missing_knowledge_references<'a>(
    submission: &'a PromptSubmission,
    live_entries: &[KnowledgeMentionSeed],
) -> Vec<&'a str> {
    let live_ids: HashSet<&str> = live_entries
        .iter()
        .map(|entry| entry.entry_id.trim())
        .filter(|id| !id.is_empty())
        .collect();
    let mut missing = Vec::new();
    for reference in &submission.references {
        if let ContextReference::KnowledgeEntry { entry_id, .. } = reference {
            let trimmed = entry_id.trim();
            if trimmed.is_empty() || !live_ids.contains(trimmed) {
                missing.push(entry_id.as_str());
            }
        }
    }
    missing
}

/// Serializes `selected_range` from `content` into canonical clipboard text so
/// copying or cutting inline tokens produces clean, paste-safe strings
/// (`@path/to/file`, `/skill:owner/slug`, etc.).
#[must_use]
pub fn serialize_selection_for_clipboard(
    content: &InputContent,
    selected_range: Range<usize>,
    catalog: &ComposerTokenCatalog,
) -> String {
    let raw = content.text();
    let start = raw.floor_char_boundary(selected_range.start);
    let end = raw.floor_char_boundary(selected_range.end);
    if start >= end {
        return String::new();
    }

    let mut out = String::with_capacity(end - start);
    let mut cursor = start;
    for span in content.tokens() {
        let range = span.range();
        if range.end <= start {
            continue;
        }
        if range.start >= end {
            break;
        }
        if range.start > cursor {
            out.push_str(&raw[cursor..range.start]);
        }
        let canonical = catalog.get(span.token().id().as_ref()).map_or_else(
            || span.token().text().as_ref(),
            |meta| meta.canonical_text.as_str(),
        );
        out.push_str(canonical);
        cursor = range.end.max(cursor);
    }
    if cursor < end {
        out.push_str(&raw[cursor..end]);
    }
    out
}

fn push_skill_unique(
    skills: &mut Vec<SkillInvocationRef>,
    seen: &mut HashSet<String>,
    skill: SkillInvocationRef,
) {
    let key = skill.skill_id.trim();
    if key.is_empty() || skills.len() >= MAX_SKILL_INVOCATIONS {
        return;
    }
    if seen.insert(key.to_owned()) {
        skills.push(skill);
    }
}

fn push_reference_unique(
    references: &mut Vec<ContextReference>,
    seen: &mut HashSet<String>,
    reference: ContextReference,
) {
    let dedup_key = serde_json::to_string(&reference)
        .unwrap_or_else(|_| reference.summary_label());
    if seen.insert(dedup_key) {
        references.push(reference);
    }
}

fn push_attachment_unique(
    attachments: &mut Vec<AttachmentReference>,
    seen: &mut HashSet<String>,
    attachment: AttachmentReference,
) {
    let key =
        flowy_studio_ports::workspaces::lexical_path_key(&attachment.path);
    if seen.insert(key) {
        attachments.push(attachment);
    }
}

/// Trims outer whitespace and collapses consecutive ASCII spaces per line.
#[must_use]
pub fn normalize_post_token_body(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = trimmed
        .split('\n')
        .map(|line| {
            let mut out = String::with_capacity(line.len());
            let mut prev_space = false;
            for ch in line.trim_matches(' ').chars() {
                if ch == ' ' {
                    if !prev_space {
                        out.push(' ');
                    }
                    prev_space = true;
                } else {
                    prev_space = false;
                    out.push(ch);
                }
            }
            out
        })
        .collect();
    lines.join("\n")
}

fn build_display_text(
    skills: &[SkillInvocationRef],
    display_body: &str,
    active_quote: Option<&ActiveQuote>,
    emit_explicit_display: bool,
) -> Option<String> {
    if !emit_explicit_display {
        return None;
    }
    let quoted_body = if display_body.is_empty() {
        String::new()
    } else {
        compose_quoted_prompt(active_quote, display_body)
    };
    let badges: Vec<String> = skills
        .iter()
        .map(|s| {
            let label = s.display_label.trim();
            if label.is_empty() {
                format!("/skill:{}", s.skill_id)
            } else {
                format!("/{label}")
            }
        })
        .collect();
    let combined = match (badges.is_empty(), quoted_body.is_empty()) {
        (true, true) => String::new(),
        (true, false) => quoted_body,
        (false, true) => badges.join(" "),
        (false, false) => format!("{} {quoted_body}", badges.join(" ")),
    };
    (!combined.is_empty()).then_some(combined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::inline_tokens::ComposerTokenMetadata;
    use crate::quote::QuoteRole;
    use std::path::PathBuf;

    #[test]
    fn compiles_skills_references_attachments_quote_and_canonical_clipboard() {
        let mut catalog = ComposerTokenCatalog::new();
        let skill_meta = ComposerTokenMetadata {
            kind: ContextChipKind::Skill,
            display_label: "Code Review".into(),
            canonical_text: "/skill:flowy/code-review".into(),
            skill: Some(SkillInvocationRef {
                skill_id: "flowy/code-review".into(),
                display_label: "Code Review".into(),
            }),
            reference: None,
            attachment: None,
        };
        let file_meta = ComposerTokenMetadata {
            kind: ContextChipKind::WorkspaceFile,
            display_label: "spec.md".into(),
            canonical_text: "@docs/spec.md".into(),
            skill: None,
            reference: Some(ContextReference::WorkspaceFile {
                path: PathBuf::from("docs/spec.md"),
                display_label: Some("spec.md".into()),
                is_dir: false,
            }),
            attachment: None,
        };
        catalog.register("skill:flowy/code-review", skill_meta.clone());
        catalog.register("file:docs/spec.md", file_meta.clone());

        let raw = "/skill:flowy/code-review Check @docs/spec.md please";
        let skill_end = "/skill:flowy/code-review".len();
        let file_start = raw.find("@docs/spec.md").expect("file offset");
        let file_end = file_start + "@docs/spec.md".len();
        let content = InputContent::new(raw)
            .with_token(
                0..skill_end,
                ComposerTokenCatalog::build_inline_token(
                    "skill:flowy/code-review",
                    &skill_meta,
                ),
            )
            .expect("skill token")
            .with_token(
                file_start..file_end,
                ComposerTokenCatalog::build_inline_token(
                    "file:docs/spec.md",
                    &file_meta,
                ),
            )
            .expect("file token");

        let quote = ActiveQuote {
            role: QuoteRole::Assistant,
            excerpt: "Earlier point".into(),
            source_message_id: Some("msg-earlier-1".into()),
            attachment_summary: Some("1 image".into()),
            preview_image: Some(PathBuf::from("C:/tmp/quoted-only.png")),
        };
        let attachment = AttachmentReference {
            path: PathBuf::from("C:/tmp/sample.png"),
            mime: "image/png".into(),
            display_name: "sample.png".into(),
            byte_len: 1024,
            staged: false,
        };
        let submission = compile_prompt_submission(
            &content,
            &catalog,
            Some(&quote),
            std::slice::from_ref(&attachment),
        );

        assert_eq!(submission.skills.len(), 1);
        assert_eq!(submission.skills[0].skill_id, "flowy/code-review");
        assert_eq!(submission.references.len(), 1);
        // Locked Q3-A: quoting a message with images must NOT auto-reattach
        // `quote.preview_image` into the follow-up turn's `attachments`.
        assert_eq!(submission.attachments, vec![attachment]);
        let persisted_quote = submission
            .quote
            .as_ref()
            .expect("structured quote persisted");
        assert_eq!(
            persisted_quote.source_message_id.as_deref(),
            Some("msg-earlier-1")
        );
        assert_eq!(
            persisted_quote.attachment_summary.as_deref(),
            Some("1 image")
        );
        assert_eq!(
            persisted_quote.preview_image.as_deref(),
            Some(std::path::Path::new("C:/tmp/quoted-only.png"))
        );
        assert!(
            submission
                .text
                .starts_with("> \u{275d} Flowy: Earlier point")
        );
        assert!(submission.text.contains("Check @docs/spec.md please"));
        assert!(
            !submission.text.contains("/skill:flowy/code-review"),
            "inline skill token span must not leak raw protocol prefix into text body: {}",
            submission.text
        );
        let display = submission.display_text.expect("explicit display text");
        assert!(display.starts_with("/Code Review "));
        assert!(display.contains("@spec.md"));

        // Canonical clipboard serialization expands covered tokens cleanly.
        let copied =
            serialize_selection_for_clipboard(&content, 0..raw.len(), &catalog);
        assert_eq!(copied, raw);

        // Partial selection intersecting a token expands to canonical text.
        let partial = serialize_selection_for_clipboard(
            &content,
            (file_start + 2)..raw.len(),
            &catalog,
        );
        assert_eq!(partial, "@docs/spec.md please");
    }

    #[test]
    fn deduplicates_and_caps_skills_at_five() {
        let mut catalog = ComposerTokenCatalog::new();
        let mut raw = String::new();
        let mut spans = Vec::new();
        for idx in 0..7 {
            let id = format!("flowy/skill-{idx}");
            let canonical = format!("/skill:{id}");
            let start = raw.len();
            raw.push_str(&canonical);
            let end = raw.len();
            raw.push(' ');
            let meta = ComposerTokenMetadata {
                kind: ContextChipKind::Skill,
                display_label: format!("Skill {idx}"),
                canonical_text: canonical,
                skill: Some(SkillInvocationRef {
                    skill_id: id.clone(),
                    display_label: format!("Skill {idx}"),
                }),
                reference: None,
                attachment: None,
            };
            let key = format!("skill:{id}");
            catalog.register(key.clone(), meta.clone());
            spans.push((start..end, key, meta));
        }
        raw.push_str("run now");

        let mut content = InputContent::new(raw);
        for (range, key, meta) in spans {
            content = content
                .with_token(
                    range,
                    ComposerTokenCatalog::build_inline_token(&key, &meta),
                )
                .expect("token span");
        }
        let compiled = compile_prompt_submission(&content, &catalog, None, &[]);
        assert_eq!(compiled.skills.len(), MAX_SKILL_INVOCATIONS);
        assert_eq!(compiled.text, "run now");
    }

    #[test]
    fn deleted_knowledge_draft_reference_fails_strictly_by_id_without_same_name_fallback()
     {
        use crate::persistence::draft_store::ComposerDraftSnapshot;

        let mut catalog = ComposerTokenCatalog::new();
        let meta_a = ComposerTokenMetadata {
            kind: ContextChipKind::KnowledgeEntry,
            display_label: "Tone".into(),
            canonical_text: "@Tone".into(),
            skill: None,
            reference: Some(ContextReference::KnowledgeEntry {
                entry_id: "kb-entry-a".into(),
                source_kind: Some("profile_local".into()),
                name: Some("Tone".into()),
                usage: Some("Engineering".into()),
                excerpt: Some("Old excerpt A".into()),
            }),
            attachment: None,
        };
        catalog.register("knowledge:kb-entry-a", meta_a.clone());
        let content = InputContent::new("Apply @Tone guidelines")
            .with_token(
                6..11,
                ComposerTokenCatalog::build_inline_token(
                    "knowledge:kb-entry-a",
                    &meta_a,
                ),
            )
            .expect("knowledge token");

        // Round-trip through persistent draft snapshot.
        let snapshot =
            ComposerDraftSnapshot::from_parts(&content, &catalog, None, vec![]);
        let mut restored_catalog = ComposerTokenCatalog::new();
        let restored_content =
            snapshot.restore_into_content(&mut restored_catalog);
        let submission = compile_prompt_submission(
            &restored_content,
            &restored_catalog,
            None,
            &[],
        );

        // Only same-name, same-usage entry B remains live after A was deleted.
        let live_after_delete = vec![KnowledgeMentionSeed {
            entry_id: "kb-entry-b".into(),
            source_kind: "profile_local".into(),
            name: "Tone".into(),
            usage: Some("Engineering".into()),
            excerpt: "Entry B body".into(),
        }];
        assert_eq!(
            find_missing_knowledge_references(&submission, &live_after_delete),
            vec!["kb-entry-a"],
            "deleted entry A must fail cleanly without matching same-name peer B"
        );

        // When entry A IS present, resolution succeeds strictly by ID.
        let live_with_a = vec![
            KnowledgeMentionSeed {
                entry_id: "kb-entry-a".into(),
                source_kind: "profile_local".into(),
                name: "Renamed Tone".into(),
                usage: None,
                excerpt: "Updated body A".into(),
            },
            live_after_delete[0].clone(),
        ];
        assert_eq!(
            find_missing_knowledge_references(&submission, &live_with_a),
            Vec::<String>::new()
        );
    }

    #[test]
    fn plain_text_without_tokens_preserves_exact_spaces_newlines_and_emoji() {
        let catalog = ComposerTokenCatalog::new();
        let raw = "总价 32万  只供试算，\n不要报价 🚫";
        let content = InputContent::new(raw);
        let submission =
            compile_prompt_submission(&content, &catalog, None, &[]);
        assert_eq!(submission.text, raw);
        assert_eq!(submission.display_text, None);
        assert!(submission.skills.is_empty(), "{:?}", submission.skills);
        assert!(
            submission.references.is_empty(),
            "{:?}",
            submission.references
        );
        assert!(
            submission.attachments.is_empty(),
            "{:?}",
            submission.attachments
        );
        assert!(submission.quote.is_none());

        let blank = compile_prompt_submission(
            &InputContent::new("   \n\t  "),
            &catalog,
            None,
            &[],
        );
        assert_eq!(blank.text, "");
    }
}
