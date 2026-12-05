//! Inline composer token metadata catalog, Skill pill insertion/deduplication,
//! token-preserving range removal, and pure-visual pill rendering delegated to
//! [`crate::context_chips`].

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use flowy_agent::{
    AttachmentReference, ContextReference, MAX_SKILL_INVOCATIONS,
    SkillInvocationRef,
};
use flowy_ui::{
    InlineToken, InlineTokenAppearance, InlineTokenContext, InputContent,
    ResolvedTheme, RichTextarea,
};
use gpui::{App, Div, Entity, Window};
use gpui_kit::base::input::TextareaState;
use serde::{Deserialize, Serialize};

use crate::context_chips::{
    ContextChipAction, ContextChipKind, ContextChipStyle, render_context_chip,
    resolve_context_reference_action, resolve_context_reference_tooltip,
};
use crate::ports::SkillChip;

/// Outcome of inserting or deduplicating an inline Skill pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillInsertOutcome {
    Inserted,
    FocusedExisting(String),
    LimitReached,
    DeferredByEditor,
    Failed,
}

/// Structured metadata associated with one `InlineToken::id()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerTokenMetadata {
    pub kind: ContextChipKind,
    pub display_label: String,
    pub canonical_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillInvocationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<ContextReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<AttachmentReference>,
}

/// Lookup table mapping `InlineToken::id()` to structured composer metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposerTokenCatalog {
    entries: HashMap<String, ComposerTokenMetadata>,
}

impl ComposerTokenCatalog {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        token_id: impl Into<String>,
        metadata: ComposerTokenMetadata,
    ) {
        self.entries.insert(token_id.into(), metadata);
    }

    #[must_use]
    pub fn get(&self, token_id: &str) -> Option<&ComposerTokenMetadata> {
        self.entries.get(token_id)
    }

    /// Retains metadata referenced by `content` (plus up to `max_retained`
    /// recent entries so `Ctrl+Z` undo revives metadata cleanly).
    pub fn prune_for_content(
        &mut self,
        content: &InputContent,
        max_retained: usize,
    ) {
        if self.entries.len() <= max_retained {
            return;
        }
        let live: HashSet<&str> = content
            .tokens()
            .iter()
            .map(|span| span.token().id().as_ref())
            .collect();
        self.entries.retain(|id, _| live.contains(id.as_str()));
    }

    /// Builds a `gpui-base` [`InlineToken`] from registered metadata.
    #[must_use]
    pub fn build_inline_token(
        token_id: &str,
        metadata: &ComposerTokenMetadata,
    ) -> InlineToken {
        InlineToken::new(token_id.to_owned(), metadata.canonical_text.clone())
            .with_label(metadata.display_label.clone())
    }

    /// Returns unique mounted inline Skill IDs from `tokens` in document order.
    #[must_use]
    pub fn mounted_skill_ids(
        &self,
        tokens: &[flowy_ui::InlineTokenSpan],
    ) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for span in tokens {
            if let Some(id) = skill_id_for_token(span.token(), self)
                && seen.insert(id.clone())
            {
                out.push(id);
            }
        }
        out
    }

    /// Shared inline Skill insertion path for `/` completion, `+` menu,
    /// Starters, and skill-launcher handoffs. Deduplicates by exact `skill_id`
    /// (focusing any existing pill instead of duplicating) and caps at
    /// `MAX_SKILL_INVOCATIONS` (`5`).
    pub fn insert_or_focus_skill(
        &mut self,
        skill: &SkillInvocationRef,
        replace_range: Option<Range<usize>>,
        prompt: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) -> SkillInsertOutcome {
        let content = RichTextarea::read_content(prompt, cx);
        if let Some((token_id, existing_range)) =
            find_mounted_skill_span(&content, self, &skill.skill_id)
        {
            let caret_after = existing_range.end..existing_range.end;
            if let Some(range) = replace_range {
                remove_byte_range_preserving_tokens(
                    prompt,
                    range,
                    Some(caret_after),
                    window,
                    cx,
                );
            } else {
                prompt.update(cx, |editor, cx| {
                    editor.set_selected_range(caret_after, cx);
                });
            }
            return SkillInsertOutcome::FocusedExisting(token_id);
        }

        if self.mounted_skill_ids(content.tokens()).len()
            >= MAX_SKILL_INVOCATIONS
        {
            if let Some(range) = replace_range {
                remove_byte_range_preserving_tokens(
                    prompt, range, None, window, cx,
                );
            }
            return SkillInsertOutcome::LimitReached;
        }

        let (token_id, meta) =
            skill_token_metadata(&skill.skill_id, &skill.display_label);
        let token = Self::build_inline_token(&token_id, &meta);
        match RichTextarea::insert_token(
            prompt,
            replace_range,
            token,
            window,
            cx,
        ) {
            Ok(true) => {
                self.register(token_id, meta);
                SkillInsertOutcome::Inserted
            }
            Ok(false) => SkillInsertOutcome::DeferredByEditor,
            Err(err) => {
                tracing::debug!(
                    target: "flowy.composer",
                    error = ?err,
                    "inline skill token insertion skipped"
                );
                SkillInsertOutcome::Failed
            }
        }
    }

    /// Builds an [`InputContent`] pre-populated with a mounted Skill inline
    /// token followed by optional `prompt_body` (used for windowless queued
    /// handoffs like `new_task_with_installed_skill` and Home Starters).
    pub fn prepare_skill_prefill_content(
        &mut self,
        skill: &SkillChip,
        prompt_body: &str,
    ) -> InputContent {
        let (token_id, meta) = skill_token_metadata(&skill.id, &skill.title);
        let token = Self::build_inline_token(&token_id, &meta);
        let canonical_len = meta.canonical_text.len();
        let text = if prompt_body.trim().is_empty() {
            format!("{} ", meta.canonical_text)
        } else {
            format!("{} {prompt_body}", meta.canonical_text)
        };
        self.register(token_id, meta);
        InputContent::new(text)
            .with_token(0..canonical_len, token)
            .unwrap_or_else(|_| InputContent::new(prompt_body.to_owned()))
    }
}

/// Canonical token ID and metadata for an inline Skill invocation pill.
#[must_use]
pub fn skill_token_metadata(
    skill_id: &str,
    display_label: &str,
) -> (String, ComposerTokenMetadata) {
    let trimmed_label = display_label.trim();
    let label = if trimmed_label.is_empty() {
        skill_id.to_owned()
    } else {
        trimmed_label.to_owned()
    };
    (
        format!("skill:{skill_id}"),
        ComposerTokenMetadata {
            kind: ContextChipKind::Skill,
            display_label: label.clone(),
            canonical_text: format!("/skill:{skill_id}"),
            skill: Some(SkillInvocationRef {
                skill_id: skill_id.to_owned(),
                display_label: label,
            }),
            reference: None,
            attachment: None,
        },
    )
}

/// Infers a fallback chip kind from token id prefixes when metadata is absent
/// (for example after external programmatic injection).
#[must_use]
pub fn infer_token_kind(token_id: &str) -> ContextChipKind {
    if token_id.starts_with("skill:") {
        ContextChipKind::Skill
    } else if token_id.starts_with("artifact:") {
        ContextChipKind::DeliverableArtifact
    } else if token_id.starts_with("thread:") {
        ContextChipKind::ConversationThread
    } else if token_id.starts_with("url:") {
        ContextChipKind::ExternalUrl
    } else if token_id.starts_with("pasted:") {
        ContextChipKind::PastedSnippet
    } else if token_id.starts_with("connector:") {
        ContextChipKind::ConnectorResource
    } else if token_id.starts_with("knowledge:") {
        ContextChipKind::KnowledgeEntry
    } else {
        ContextChipKind::WorkspaceFile
    }
}

/// Pure visual inline token pill renderer for [`flowy_ui::RichTextarea`].
#[must_use]
pub fn render_composer_token(
    ctx: &InlineTokenContext,
    appearance: InlineTokenAppearance,
    metadata: Option<&ComposerTokenMetadata>,
    theme: ResolvedTheme,
) -> Div {
    let kind = metadata.map_or_else(
        || infer_token_kind(ctx.token().id().as_ref()),
        |meta| meta.kind,
    );
    let is_dir = metadata.is_some_and(|meta| {
        matches!(
            meta.reference,
            Some(ContextReference::WorkspaceFile { is_dir: true, .. })
        )
    });
    let file_path = metadata.and_then(|meta| match &meta.reference {
        Some(ContextReference::WorkspaceFile { path, .. }) => {
            Some(path.to_string_lossy().into_owned())
        }
        _ => None,
    });
    let style = ContextChipStyle::from_inline_appearance(
        appearance,
        ctx.is_selected(),
        ctx.is_disabled(),
        theme,
    );
    render_context_chip(
        kind,
        is_dir,
        file_path.as_deref(),
        ctx.token().label().clone(),
        style,
        theme,
    )
}

/// Resolves the domain action triggered when a user clicks an inline token.
#[must_use]
pub fn resolve_token_click(
    token: &InlineToken,
    catalog: &ComposerTokenCatalog,
) -> Option<ContextChipAction> {
    let meta = catalog.get(token.id().as_ref())?;
    if let Some(reference) = &meta.reference {
        return resolve_context_reference_action(reference);
    }
    meta.skill
        .as_ref()
        .map(|skill| ContextChipAction::InspectSkill(skill.skill_id.clone()))
}

/// Resolves the full-target tooltip string shown when hovering an inline pill.
#[must_use]
pub fn resolve_token_tooltip(
    token: &InlineToken,
    catalog: &ComposerTokenCatalog,
) -> Option<String> {
    let Some(meta) = catalog.get(token.id().as_ref()) else {
        let canonical = token.text().as_ref();
        return (canonical != token.label().as_ref())
            .then(|| canonical.to_owned());
    };
    if let Some(reference) = &meta.reference {
        return Some(resolve_context_reference_tooltip(reference));
    }
    meta.skill
        .as_ref()
        .map(|skill| format!("/skill:{}", skill.skill_id))
}

/// Removes `remove_range` from `prompt` while keeping all non-overlapping
/// `InlineToken` spans cleanly shifted by the removed byte delta.
pub fn remove_byte_range_preserving_tokens(
    prompt: &Entity<TextareaState>,
    remove_range: Range<usize>,
    focus_after: Option<Range<usize>>,
    window: &mut Window,
    cx: &mut App,
) {
    replace_byte_range_preserving_tokens(
        prompt,
        remove_range,
        "",
        focus_after,
        window,
        cx,
    );
}

/// Replaces `replace_range` with plain `replacement` text while preserving all
/// non-overlapping `InlineToken` spans shifted by the exact UTF-8 byte delta.
pub fn replace_byte_range_preserving_tokens(
    prompt: &Entity<TextareaState>,
    replace_range: Range<usize>,
    replacement: &str,
    focus_after: Option<Range<usize>>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    prompt.update(cx, |editor, cx| {
        let current = editor.content();
        let text = current.text();
        let start = replace_range.start.min(text.len());
        let end = replace_range.end.min(text.len());
        if start > end
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            return false;
        }
        let removed_len = end - start;
        let inserted_len = replacement.len();
        let mut next_text =
            String::with_capacity(text.len() - removed_len + inserted_len);
        next_text.push_str(&text[..start]);
        next_text.push_str(replacement);
        next_text.push_str(&text[end..]);

        let mut next_content = InputContent::new(next_text);
        for span in current.tokens() {
            let sr = span.range();
            if sr.end <= start {
                if let Ok(updated) =
                    next_content.clone().with_token(sr, span.token().clone())
                {
                    next_content = updated;
                }
            } else if sr.start >= end {
                let shifted_start = sr.start - removed_len + inserted_len;
                let shifted_end = sr.end - removed_len + inserted_len;
                if let Ok(updated) = next_content.clone().with_token(
                    shifted_start..shifted_end,
                    span.token().clone(),
                ) {
                    next_content = updated;
                }
            }
        }
        editor.set_value(next_content, window, cx);
        let sel = if let Some(target) = focus_after {
            if target.start >= end {
                let s = target.start - removed_len + inserted_len;
                let e = target.end - removed_len + inserted_len;
                s..e
            } else {
                target
            }
        } else {
            let caret = start + inserted_len;
            caret..caret
        };
        editor.set_selected_range(sel, cx);
        true
    })
}

fn skill_id_for_token(
    token: &InlineToken,
    catalog: &ComposerTokenCatalog,
) -> Option<String> {
    if let Some(meta) = catalog.get(token.id().as_ref()) {
        if meta.kind == ContextChipKind::Skill {
            return meta.skill.as_ref().map(|s| s.skill_id.clone()).or_else(
                || token.id().strip_prefix("skill:").map(str::to_owned),
            );
        }
        return None;
    }
    token.id().strip_prefix("skill:").map(str::to_owned)
}

fn find_mounted_skill_span(
    content: &InputContent,
    catalog: &ComposerTokenCatalog,
    target_skill_id: &str,
) -> Option<(String, Range<usize>)> {
    let target = target_skill_id.trim();
    content.tokens().iter().find_map(|span| {
        let id = skill_id_for_token(span.token(), catalog)?;
        (id == target).then(|| (span.token().id().to_string(), span.range()))
    })
}
