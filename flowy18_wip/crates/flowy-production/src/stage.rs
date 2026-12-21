#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Image,
    Video,
    Speech,
}

impl TaskKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Speech => "speech",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "image" => Some(Self::Image),
            "video" => Some(Self::Video),
            "speech" => Some(Self::Speech),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStage {
    Queued,
    Submitting,
    Polling,
    Downloading,
    Saving,
    Completed,
    Failed,
    Dismissed,
}

impl TaskStage {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Submitting => "submitting",
            Self::Polling => "polling",
            Self::Downloading => "downloading",
            Self::Saving => "saving",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Dismissed => "dismissed",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "queued" => Some(Self::Queued),
            "submitting" => Some(Self::Submitting),
            "polling" => Some(Self::Polling),
            "downloading" => Some(Self::Downloading),
            "saving" => Some(Self::Saving),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskFault {
    GenerationFailed,
    DeliveryFailed,
    SubmissionUnknown,
    RecoveryFailed,
    Interrupted,
}

impl TaskFault {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GenerationFailed => "generation_failed",
            Self::DeliveryFailed => "delivery_failed",
            Self::SubmissionUnknown => "submission_unknown",
            Self::RecoveryFailed => "recovery_failed",
            Self::Interrupted => "interrupted",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "generation_failed" => Some(Self::GenerationFailed),
            "delivery_failed" => Some(Self::DeliveryFailed),
            "submission_unknown" => Some(Self::SubmissionUnknown),
            "recovery_failed" => Some(Self::RecoveryFailed),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }
}
