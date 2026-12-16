//! Image and video phases, including the crash reconciliation.
//!
//! A process that dies while `submitting` becomes `submit_unknown`. Nothing
//! here submits the request again.

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ImagePhase {
    Submitting,
    SubmitUnknown,
    Stored,
    Failed,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum VideoPhase {
    Submitting,
    Queued,
    Running,
    Cancelled,
    Downloading,
    Stored,
    Failed,
    Expired,
    SubmitUnknown,
}

#[must_use]
pub const fn reconcile_image(phase: ImagePhase) -> ImagePhase {
    if matches!(phase, ImagePhase::Submitting) {
        ImagePhase::SubmitUnknown
    } else {
        phase
    }
}

#[must_use]
pub const fn reconcile_video(phase: VideoPhase) -> VideoPhase {
    if matches!(phase, VideoPhase::Submitting) {
        VideoPhase::SubmitUnknown
    } else {
        phase
    }
}

#[must_use]
pub const fn from_gateway(code: u16) -> Option<VideoPhase> {
    match code {
        1 => Some(VideoPhase::Queued),
        2 => Some(VideoPhase::Running),
        3 => Some(VideoPhase::Cancelled),
        4 => Some(VideoPhase::Downloading),
        5 => Some(VideoPhase::Failed),
        6 => Some(VideoPhase::Expired),
        _ => None,
    }
}
