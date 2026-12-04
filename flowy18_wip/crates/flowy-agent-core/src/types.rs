//! Message and tool vocabulary owned by the client, not by a kernel crate.
//!
//! Shapes mirror the wire format previously used by `dsh-rs` so existing
//! projections and adapters can migrate without a second serialization dialect.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

use crate::session::SubmissionAttribution;

pub type MessageId = String;
pub type CallId = String;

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

/// A host-verified file delivered by the current turn. This is a reference,
/// not a storage path; the artifact store owns the bytes and their lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactReceipt {
    pub artifact_id: String,
    pub delivery_key: String,
    pub session_id: String,
    pub submission_id: String,
    pub tool_call_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    pub size_bytes: u64,
    pub sha256: String,
    pub created_at_ms: u64,
    #[serde(default)]
    pub origin_title_snapshot: String,
}

/// Cooperative cancellation for one turn, tool call, or provider request.
///
/// Thin wrapper over `tokio_util` so the loop can pass the same token to a
/// provider request; `race` keeps the tool-side helper shape.
#[derive(Clone, Default)]
pub struct CancelToken {
    inner: tokio_util::sync::CancellationToken,
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancelToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl CancelToken {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: tokio_util::sync::CancellationToken::new(),
        }
    }

    /// Fire the cancellation; idempotent.
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    /// Derive a child token cancelled automatically when `self` is cancelled.
    ///
    /// Propagates synchronously if `self` is already cancelled while still
    /// allowing independent child cancellation (e.g. for per-call timeouts).
    #[must_use]
    pub fn child_token(&self) -> Self {
        Self {
            inner: self.inner.child_token(),
        }
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }

    /// Resolve as soon as the token is cancelled.
    pub async fn cancelled(&self) {
        self.inner.cancelled().await;
    }

    /// Run `fut` until the token fires; `None` means cancelled first.
    pub async fn race<T>(
        &self,
        fut: impl std::future::Future<Output = T>,
    ) -> Option<T> {
        tokio::select! {
            () = self.cancelled() => None,
            value = fut => Some(value),
        }
    }

    /// The underlying token, for crates that speak `tokio_util` directly.
    #[must_use]
    pub fn inner(&self) -> tokio_util::sync::CancellationToken {
        self.inner.clone()
    }

    /// Adopt a token owned by another component (for example a loop signal).
    #[must_use]
    pub const fn from_inner(
        inner: tokio_util::sync::CancellationToken,
    ) -> Self {
        Self { inner }
    }
}

/// One typed content block in a stored or model-facing message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    /// Durable reference to an authorized local raster image attached to a user
    /// turn. Raw bytes and base64 encodings are NEVER persisted here; they are
    /// loaded lazily at outbound model dispatch time.
    Image {
        path: PathBuf,
        mime_type: String,
        display_name: String,
        #[serde(default)]
        byte_len: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sha256: Option<String>,
    },
    ToolCall {
        id: CallId,
        name: String,
        /// Raw JSON string exactly as the model produced it.
        arguments: String,
    },
    ToolResult {
        tool_call_id: CallId,
        content: Vec<Self>,
        #[serde(skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
        /// Present only when the host's registered `publish_file` tool
        /// produced a verified receipt. Legacy tool results deserialize as
        /// having no artifact.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact: Option<Box<ArtifactReceipt>>,
    },
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    System,
    User,
    Assistant,
}

/// Where a message came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MessageSource {
    User,
    CardResume,
    SystemEvent { event_kind: String },
    Model { provider: String, model: String },
    Tool { tool: String },
}

/// One immutable stored message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    pub source: MessageSource,
    /// Optional compact text for UI projection. Model history always uses
    /// `content`; skill invocation prompts use this to keep the chat bubble
    /// readable while retaining the full injected body for later turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_text: Option<String>,
    /// Acceptance queue receipt id that dispatched this user turn into a
    /// Worker session (if any). Preserved in `history.json` so projected
    /// Worker cards stay anchored to their originating Router turn across
    /// revisions and cold index rebuilds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_receipt_id: Option<String>,
    /// Client-generated Flowy turn identifier (`X-Flowy-Turn-Id`) persisted
    /// per turn so Board views can query `/credits/usageByTurn` honestly
    /// without guessing on legacy pre-tracking histories.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Structured Composer submission persisted on durable user turns so
    /// session reloads and cold index rebuilds preserve chips and quotes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission: Option<PromptSubmission>,
}

impl Message {
    #[must_use]
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect()
    }
}

/// One user-position turn with separate model-facing text, display text, and origin source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptTurn {
    pub model: String,
    pub display: Option<String>,
    pub source: MessageSource,
    pub dispatch_receipt_id: Option<String>,
    pub attribution: Option<SubmissionAttribution>,
    pub turn_id: Option<String>,
    pub submission: Option<PromptSubmission>,
    /// Authorized raster image metadata blocks (`ContentBlock::Image`) to
    /// persist on the durable user message and lazily prepare for vision turns.
    pub images: Vec<ContentBlock>,
}

impl PromptTurn {
    #[must_use]
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            model: text.into(),
            display: None,
            source: MessageSource::User,
            dispatch_receipt_id: None,
            attribution: None,
            turn_id: None,
            submission: None,
            images: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_display(
        model: impl Into<String>,
        display: impl Into<String>,
    ) -> Self {
        Self {
            model: model.into(),
            display: Some(display.into()),
            source: MessageSource::User,
            dispatch_receipt_id: None,
            attribution: None,
            turn_id: None,
            submission: None,
            images: Vec::new(),
        }
    }

    #[must_use]
    pub fn card_resume(
        model: impl Into<String>,
        display: Option<String>,
    ) -> Self {
        Self {
            model: model.into(),
            display,
            source: MessageSource::CardResume,
            dispatch_receipt_id: None,
            attribution: None,
            turn_id: None,
            submission: None,
            images: Vec::new(),
        }
    }

    #[must_use]
    pub fn system_event(
        event_kind: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            model: model.into(),
            display: Some(String::new()),
            source: MessageSource::SystemEvent {
                event_kind: event_kind.into(),
            },
            dispatch_receipt_id: None,
            attribution: None,
            turn_id: None,
            submission: None,
            images: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_attribution(
        mut self,
        attribution: SubmissionAttribution,
    ) -> Self {
        if !attribution.is_empty() {
            self.attribution = Some(attribution);
        }
        self
    }

    #[must_use]
    pub fn with_turn_id(mut self, turn_id: impl Into<String>) -> Self {
        let trimmed = turn_id.into().trim().to_owned();
        if !trimmed.is_empty() {
            self.turn_id = Some(trimmed);
        }
        self
    }

    #[must_use]
    pub fn with_submission(mut self, submission: PromptSubmission) -> Self {
        if !submission.is_empty() {
            self.submission = Some(submission);
        }
        self
    }

    #[must_use]
    pub fn with_images(mut self, images: Vec<ContentBlock>) -> Self {
        self.images = images
            .into_iter()
            .filter(|block| matches!(block, ContentBlock::Image { .. }))
            .collect();
        self
    }
}

impl From<&str> for PromptTurn {
    fn from(value: &str) -> Self {
        Self::plain(value)
    }
}

impl From<String> for PromptTurn {
    fn from(value: String) -> Self {
        Self::plain(value)
    }
}

/// Model-facing tool schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// Parsed arguments for one tool call.
#[derive(Debug, Clone)]
pub struct ToolCallArgs {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

/// The model-facing outcome of one tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ToolExecutionResult {
    Success {
        content: Vec<ContentBlock>,
        value: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        meta: Option<Value>,
        /// Typed host-only result. The registry strips this from tools that
        /// were not explicitly registered as an artifact publisher.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<Box<ArtifactReceipt>>,
    },
    Error {
        message: String,
        code: String,
        content: Vec<ContentBlock>,
    },
}

impl ToolExecutionResult {
    pub fn success_text(text: impl Into<String>, value: Value) -> Self {
        Self::Success {
            content: vec![ContentBlock::text(text)],
            value,
            meta: None,
            delivery: None,
        }
    }

    pub fn success_value(value: Value) -> Self {
        let text = serde_json::to_string_pretty(&value)
            .unwrap_or_else(|_| value.to_string());
        Self::success_text(text, value)
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        let message: String = message.into();
        let code: String = code.into();
        Self::Error {
            content: vec![ContentBlock::text(format!("Error: {message}"))],
            message,
            code,
        }
    }

    #[must_use]
    pub const fn is_error(&self) -> bool {
        matches!(self, Self::Error { .. })
    }

    #[must_use]
    pub fn content(&self) -> Vec<ContentBlock> {
        match self {
            Self::Success { content, .. } | Self::Error { content, .. } => {
                content.clone()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

/// Host-owned sink for the `todo_write` tool.
///
/// The core crate never touches a session service or event bus; the embedding
/// host decides where todos live.
pub trait TodoSink: Send + Sync {
    fn replace_todos(&self, agent_id: Option<&str>, todos: Vec<TodoItem>);
}

/// Runtime context handed to a tool body.
#[derive(Clone)]
pub struct ToolRunContext {
    pub signal: CancelToken,
    pub agent_id: Option<String>,
    pub cwd: Option<String>,
    pub todos: Option<Arc<dyn TodoSink>>,
    /// Stable identifier created and persisted by the host before the turn.
    pub submission_id: Option<String>,
    pub session_origin: crate::session::SessionOrigin,
    /// Dedicated output directory for this submission, if the host assigned
    /// one. It is never inferred from the session's general working directory.
    pub output_root: Option<std::path::PathBuf>,
    /// True only when this engine run has a durable marker committer wired.
    pub artifact_delivery_available: bool,
}

impl std::fmt::Debug for ToolRunContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRunContext")
            .field("cancelled", &self.signal.is_cancelled())
            .field("agent_id", &self.agent_id)
            .field("cwd", &self.cwd)
            .field("has_todo_sink", &self.todos.is_some())
            .field("submission_id", &self.submission_id)
            .field("session_origin", &self.session_origin)
            .field("output_root", &self.output_root)
            .field(
                "artifact_delivery_available",
                &self.artifact_delivery_available,
            )
            .finish()
    }
}
