//! Structured prompt submission vocabulary (skill refs, context refs, attachments, quotes).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Hard upper bound on explicitly invoked skills attached to a single prompt
/// submission (both in the Composer UI and in host prompt compilation).
pub const MAX_SKILL_INVOCATIONS: usize = 5;

/// Reference to an explicitly selected skill attached to a prompt submission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillInvocationRef {
    pub skill_id: String,
    pub display_label: String,
}

/// Structured context reference attached to a prompt via `@` mentions, inline
/// links, folded long pastes, or external connector resources.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextReference {
    WorkspaceFile {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_label: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_dir: bool,
    },
    DeliverableArtifact {
        artifact_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
    },
    ConversationThread {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    ExternalUrl {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_label: Option<String>,
    },
    PastedSnippet {
        staging_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        staged_path: Option<PathBuf>,
        #[serde(default)]
        byte_len: u64,
        #[serde(default)]
        line_count: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
    },
    ConnectorResource {
        connector_id: String,
        resource_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_label: Option<String>,
    },
    /// Lightweight metadata reference to an explicitly `@`-mentioned personal
    /// knowledge entry; full body is never persisted inside drafts or history
    /// and is resolved only at turn compilation time by `entry_id`.
    KnowledgeEntry {
        entry_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
    },
    /// One indexed opus. The manuscript stays on disk; this only names it.
    Opus {
        opus_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
}

impl ContextReference {
    /// Human-readable short label for fallback display and receipt summaries.
    #[must_use]
    pub fn summary_label(&self) -> String {
        match self {
            Self::WorkspaceFile {
                path,
                display_label,
                ..
            } => display_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(|| path.display().to_string(), str::to_owned),
            Self::DeliverableArtifact {
                artifact_id,
                display_name,
            } => display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(artifact_id.as_str())
                .to_owned(),
            Self::ConversationThread { session_id, title } => title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(session_id.as_str())
                .to_owned(),
            Self::ExternalUrl { url, display_label } => display_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(url.as_str())
                .to_owned(),
            Self::PastedSnippet { staging_id, .. } => {
                format!("pasted:{staging_id}")
            }
            Self::ConnectorResource {
                connector_id,
                resource_id,
                display_label,
            } => display_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || format!("{connector_id}:{resource_id}"),
                    str::to_owned,
                ),
            Self::KnowledgeEntry { entry_id, name, .. } => name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(entry_id.as_str())
                .to_owned(),
            Self::Opus { opus_id, title } => title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(opus_id.as_str())
                .to_owned(),
        }
    }
}

/// External or staged file attachment authorized for read-only inspection
/// during the originating turn and any Workers dispatched from it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentReference {
    pub path: PathBuf,
    pub mime: String,
    pub display_name: String,
    pub byte_len: u64,
    #[serde(default)]
    pub staged: bool,
}

/// Role of the message cited by a [`PromptQuote`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptQuoteRole {
    User,
    Assistant,
}

/// Snapshot of a prior message cited when composing a follow-up turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptQuote {
    pub role: PromptQuoteRole,
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_image: Option<PathBuf>,
}

/// Structured prompt submission produced by the Composer and persisted across
/// durable queue receipts and Router-to-Worker handoffs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSubmission {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_text: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillInvocationRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ContextReference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<PromptQuote>,
}

impl PromptSubmission {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.skills.is_empty()
            && self.references.is_empty()
            && self.attachments.is_empty()
            && self.quote.is_none()
    }
}
