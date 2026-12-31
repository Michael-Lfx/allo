//! Run status mirrored by the short-drama workspace.

use serde::{Deserialize, Serialize};

pub const INTERRUPTED_SUMMARY: &str = "已暂停，可继续生成";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Planning,
    Rendering,
    AwaitingReview,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
    #[default]
    #[serde(other)]
    Idle,
}

impl RunStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Planning => "planning",
            Self::Rendering => "rendering",
            Self::AwaitingReview => "awaiting_review",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }

    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Planning | Self::Rendering | Self::AwaitingReview
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentMessage {
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PendingShotReview {
    pub shot_idx: i32,
    pub video_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunStatusFile {
    pub status: RunStatus,
    pub stage: String,
    pub message: String,
    pub credits: i64,
    pub messages: Vec<AgentMessage>,
    pub pending_review: Option<PendingShotReview>,
    pub error: Option<String>,
}

impl Default for RunStatusFile {
    fn default() -> Self {
        Self {
            status: RunStatus::Idle,
            stage: String::new(),
            message: String::new(),
            credits: 0,
            messages: Vec::new(),
            pending_review: None,
            error: None,
        }
    }
}
