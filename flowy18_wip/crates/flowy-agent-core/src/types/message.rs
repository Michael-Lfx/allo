//! Stored and model-facing message blocks, roles, sources, and artifact receipts.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use super::prompt::PromptSubmission;

pub type MessageId = String;
pub type CallId = String;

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

/// Terminal outcome recorded on a persisted scheduled automation run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationRunOutcome {
    Succeeded,
    Failed,
    Interrupted,
    Partial,
    ScheduleExpired,
}

/// Structured metadata persisted on scheduled automation result messages so
/// UI cards and cold index rebuilds preserve exact run attribution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationResultMetadata {
    pub automation_id: String,
    pub run_id: String,
    pub title: String,
    pub outcome: AutomationRunOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    #[serde(default)]
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_body: Option<String>,
}

/// Where a message came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MessageSource {
    User,
    CardResume,
    SystemEvent {
        event_kind: String,
    },
    AutomationResult(Box<AutomationResultMetadata>),
    Reminder {
        automation_id: String,
        run_id: String,
        title: String,
    },
    Model {
        provider: String,
        model: String,
    },
    Tool {
        tool: String,
    },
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
