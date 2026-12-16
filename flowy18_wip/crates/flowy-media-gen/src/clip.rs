//! Clip transitions from the production plan.
//!
//! Illegal steps return `None` and leave the caller on the previous state.
//! `auto` cannot adopt a clip. Adopting always needs a separate confirmation.

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ClipState {
    Planned,
    Ready,
    Blocked,
    AwaitingApproval,
    Submitting,
    SubmitUnknown,
    Generating,
    Generated,
    Adopted,
    Rejected,
    Failed,
    Stale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipStep {
    PreflightPassed,
    PreflightFailed,
    Propose,
    TicketRejected,
    SubmitAccepted,
    GatewayTask,
    Crash,
    RetriesExhausted,
    ConfirmResubmit,
    Abandon,
    Stored,
    GenerateFailed,
    Adopt,
    RejectReview,
    Retry,
    PolicyBlock,
    UpstreamChanged,
    Replan,
    KeepStale,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Join {
    Continue,
    Inherit,
    Independent,
}

#[expect(
    clippy::match_same_arms,
    reason = "different steps share a destination in the clip table"
)]
#[must_use]
pub const fn advance(state: ClipState, step: ClipStep) -> Option<ClipState> {
    match (state, step) {
        (ClipState::Planned, ClipStep::PreflightPassed) => {
            Some(ClipState::Ready)
        }
        (ClipState::Planned, ClipStep::PreflightFailed) => {
            Some(ClipState::Blocked)
        }
        (ClipState::Blocked, ClipStep::Replan) => Some(ClipState::Planned),
        (ClipState::Ready, ClipStep::Propose) => {
            Some(ClipState::AwaitingApproval)
        }
        (ClipState::AwaitingApproval, ClipStep::SubmitAccepted) => {
            Some(ClipState::Submitting)
        }
        (ClipState::AwaitingApproval, ClipStep::TicketRejected) => {
            Some(ClipState::Ready)
        }
        (ClipState::Submitting, ClipStep::GatewayTask) => {
            Some(ClipState::Generating)
        }
        (ClipState::Submitting, ClipStep::Crash) => {
            Some(ClipState::SubmitUnknown)
        }
        (ClipState::Submitting, ClipStep::RetriesExhausted) => {
            Some(ClipState::Failed)
        }
        (ClipState::SubmitUnknown, ClipStep::ConfirmResubmit) => {
            Some(ClipState::Submitting)
        }
        (ClipState::SubmitUnknown, ClipStep::Abandon) => Some(ClipState::Ready),
        (ClipState::Generating, ClipStep::Stored) => Some(ClipState::Generated),
        (ClipState::Generating, ClipStep::GenerateFailed) => {
            Some(ClipState::Failed)
        }
        (ClipState::Generated, ClipStep::Adopt) => Some(ClipState::Adopted),
        (ClipState::Generated, ClipStep::RejectReview) => {
            Some(ClipState::Rejected)
        }
        (ClipState::Rejected, ClipStep::Retry) => Some(ClipState::Ready),
        (ClipState::Failed, ClipStep::Retry) => Some(ClipState::Ready),
        (ClipState::Failed, ClipStep::PolicyBlock) => Some(ClipState::Blocked),
        (ClipState::Adopted, ClipStep::UpstreamChanged) => {
            Some(ClipState::Stale)
        }
        (ClipState::Stale, ClipStep::Replan) => Some(ClipState::Planned),
        (ClipState::Stale, ClipStep::KeepStale) => Some(ClipState::Adopted),
        _ => None,
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
pub struct AdoptedFrames {
    pub sheet: bool,
    pub layout: bool,
    pub previous_out: bool,
    pub keyframe: bool,
}

#[must_use]
pub const fn video_may_submit(
    join: Join,
    frames: AdoptedFrames,
    autonomy_auto: bool,
) -> bool {
    if autonomy_auto || !frames.sheet || !frames.layout {
        return false;
    }
    match join {
        Join::Continue => frames.previous_out,
        Join::Inherit | Join::Independent => frames.keyframe,
    }
}
