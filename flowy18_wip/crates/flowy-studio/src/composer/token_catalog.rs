//! Inline composer token kinds, metadata catalog, pure-visual pill renderer,
//! and click/hover action dispatch.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use flowy_agent::{AttachmentReference, ContextReference, SkillInvocationRef};
use flowy_ui::{
    InlineToken, InlineTokenAppearance, InlineTokenContext, InputContent,
    ResolvedTheme, icons,
};
use gpui::{Div, FontWeight, ParentElement, Styled, div, px};
use serde::{Deserialize, Serialize};

/// Semantic category of an inline atomic token inside `RichTextarea`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComposerTokenKind {
    Skill,
    WorkspaceFile,
    DeliverableArtifact,
    ConversationThread,
    ExternalUrl,
    PastedSnippet,
    ConnectorResource,
}

/// Structured metadata associated with one `InlineToken::id()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComposerTokenMetadata {
    pub kind: ComposerTokenKind,
    pub display_label: String,
    pub canonical_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<SkillInvocationRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<ContextReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<AttachmentReference>,
}

/// Action dispatched when the user clicks a rendered inline token pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenVisualAction {
    RevealWorkspaceFile(PathBuf),
    PreviewArtifact(String),
    OpenConversation(String),
    OpenExternalUrl(String),
    InspectSkill(String),
    InspectPastedSnippet(String),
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
            kind: ComposerTokenKind::Skill,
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

/// Infers a fallback token kind from token id prefixes when metadata is absent
/// (for example after external programmatic injection).
#[must_use]
pub fn infer_token_kind(token_id: &str) -> ComposerTokenKind {
    if token_id.starts_with("skill:") {
        ComposerTokenKind::Skill
    } else if token_id.starts_with("artifact:") {
        ComposerTokenKind::DeliverableArtifact
    } else if token_id.starts_with("thread:") {
        ComposerTokenKind::ConversationThread
    } else if token_id.starts_with("url:") {
        ComposerTokenKind::ExternalUrl
    } else if token_id.starts_with("pasted:") {
        ComposerTokenKind::PastedSnippet
    } else if token_id.starts_with("connector:") {
        ComposerTokenKind::ConnectorResource
    } else {
        ComposerTokenKind::WorkspaceFile
    }
}

/// Pure visual inline token pill renderer for [`flowy_ui::RichTextarea`].
///
/// Enforces:
/// - Fixed height `line_height - 2px` (`19px` / `21px`), `radius 6px`
/// - Uniform warm-ink `soft()` pill background; identity color ONLY on the
///   small leading icon
/// - ZERO nested `theme::interactive`, `Button`, `Role::Button`, or
///   `.aria_expanded(...)` (`gpui-base` already owns button role + click)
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
    let file_tint = |path: &str| match crate::file_kind::from_path(path) {
        Some(crate::file_kind::FileKind::Spreadsheet) => {
            theme.file_kind_sheet()
        }
        Some(crate::file_kind::FileKind::Presentation) => {
            theme.file_kind_slides()
        }
        Some(crate::file_kind::FileKind::Document) => theme.file_kind_doc(),
        Some(crate::file_kind::FileKind::Pdf) => theme.file_kind_pdf(),
        Some(
            crate::file_kind::FileKind::Code | crate::file_kind::FileKind::Java,
        ) => theme.file_kind_code(),
        _ => theme.status_active(),
    };
    let (icon, icon_color) = match kind {
        ComposerTokenKind::Skill => {
            (icons::sparkles().size(px(11.)), theme.status_active())
        }
        ComposerTokenKind::WorkspaceFile if is_dir => {
            (icons::folder().size(px(11.)), theme.status_active())
        }
        ComposerTokenKind::WorkspaceFile => {
            let tint = metadata
                .and_then(|meta| match &meta.reference {
                    Some(ContextReference::WorkspaceFile { path, .. }) => {
                        Some(file_tint(&path.to_string_lossy()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| theme.status_active());
            (icons::file_text().size(px(11.)), tint)
        }
        ComposerTokenKind::DeliverableArtifact => {
            (icons::file_text().size(px(11.)), theme.status_verified())
        }
        ComposerTokenKind::ConversationThread => {
            (icons::quote().size(px(11.)), theme.muted())
        }
        ComposerTokenKind::ExternalUrl => {
            (icons::external_link().size(px(11.)), theme.status_active())
        }
        ComposerTokenKind::PastedSnippet => {
            (icons::file_text().size(px(11.)), theme.status_attention())
        }
        ComposerTokenKind::ConnectorResource => {
            (icons::plug().size(px(11.)), theme.muted())
        }
    };
    let pill_height = appearance.pill_height(theme.multiline_line_height());
    let border = if ctx.is_selected() {
        appearance.selected_border
    } else {
        appearance.border
    };
    let label = ctx.token().label().clone();
    let mut pill = div()
        .h(pill_height)
        .px(appearance.horizontal_padding)
        .rounded(appearance.corner_radius)
        .border_1()
        .border_color(border)
        .bg(appearance.background)
        .text_color(appearance.foreground)
        .font(flowy_ui::ui_font())
        .text_size(theme.helper_size())
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .gap(px(4.))
        .max_w(px(220.))
        .child(icon.flex_none().text_color(icon_color))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(label),
        );
    if ctx.is_disabled() {
        pill = pill.opacity(0.5);
    }
    pill
}

/// Resolves the domain action triggered when a user clicks an inline token.
#[must_use]
pub fn resolve_token_click(
    token: &InlineToken,
    catalog: &ComposerTokenCatalog,
) -> Option<TokenVisualAction> {
    let meta = catalog.get(token.id().as_ref())?;
    if let Some(reference) = &meta.reference {
        return match reference {
            ContextReference::WorkspaceFile { path, .. } => {
                Some(TokenVisualAction::RevealWorkspaceFile(path.clone()))
            }
            ContextReference::DeliverableArtifact { artifact_id, .. } => {
                Some(TokenVisualAction::PreviewArtifact(artifact_id.clone()))
            }
            ContextReference::ConversationThread { session_id, .. } => {
                Some(TokenVisualAction::OpenConversation(session_id.clone()))
            }
            ContextReference::ExternalUrl { url, .. } => {
                Some(TokenVisualAction::OpenExternalUrl(url.clone()))
            }
            ContextReference::PastedSnippet { staging_id, .. } => Some(
                TokenVisualAction::InspectPastedSnippet(staging_id.clone()),
            ),
            ContextReference::ConnectorResource { .. } => None,
        };
    }
    meta.skill
        .as_ref()
        .map(|skill| TokenVisualAction::InspectSkill(skill.skill_id.clone()))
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
        return Some(match reference {
            ContextReference::WorkspaceFile { path, .. } => {
                path.display().to_string()
            }
            ContextReference::DeliverableArtifact {
                artifact_id,
                display_name,
            } => display_name.as_deref().map_or_else(
                || artifact_id.clone(),
                |name| format!("{name} ({artifact_id})"),
            ),
            ContextReference::ConversationThread { session_id, title } => {
                title.clone().unwrap_or_else(|| session_id.clone())
            }
            ContextReference::ExternalUrl { url, .. } => url.clone(),
            ContextReference::PastedSnippet {
                line_count,
                byte_len,
                ..
            } => format!("{line_count} lines · {byte_len} B"),
            ContextReference::ConnectorResource { resource_id, .. } => {
                resource_id.clone()
            }
        });
    }
    meta.skill
        .as_ref()
        .map(|skill| format!("/skill:{}", skill.skill_id))
}
