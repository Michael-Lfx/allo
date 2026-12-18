//! User-position turn builder separating model-facing text, display text, and origin metadata.

use super::message::{ContentBlock, MessageSource};
use super::prompt::PromptSubmission;
use crate::session::{SubmissionAttribution, TurnScope};

/// A host-validated shell call parked by the pre-tool gate. Never built from
/// a command preview. The original staging directory is independent of the
/// new resume message's durable submission ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedShellCall {
    pub tool_name: String,
    pub arguments: serde_json::Value,
    pub output_submission: Option<u128>,
}

/// One user-position turn with separate model-facing text, display text, and origin source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptTurn {
    pub model: String,
    pub approved_shell: Option<ApprovedShellCall>,
    pub display: Option<String>,
    pub source: MessageSource,
    pub dispatch_receipt_id: Option<String>,
    pub attribution: Option<SubmissionAttribution>,
    pub turn_id: Option<String>,
    pub submission: Option<PromptSubmission>,
    /// Authorized raster image metadata blocks (`ContentBlock::Image`) to
    /// persist on the durable user message and lazily prepare for vision turns.
    pub images: Vec<ContentBlock>,
    /// Durable per-turn workspace/origin scope bound at submission acceptance
    /// and persisted into `SessionRecord::submission_scopes` in `Engine::prepare`.
    pub turn_scope: Option<TurnScope>,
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
            approved_shell: None,
            images: Vec::new(),
            turn_scope: None,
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
            approved_shell: None,
            images: Vec::new(),
            turn_scope: None,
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
            approved_shell: None,
            images: Vec::new(),
            turn_scope: None,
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
            approved_shell: None,
            images: Vec::new(),
            turn_scope: None,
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

    #[must_use]
    pub fn with_turn_scope(mut self, turn_scope: TurnScope) -> Self {
        self.turn_scope = Some(turn_scope);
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
