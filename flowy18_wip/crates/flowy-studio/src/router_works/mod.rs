//! Event-driven cached Router active child-Works status pill, queued follow-up
//! badge, and two-section (`This conversation` / `Other conversations`)
//! background popover (PR-2B Q2 / Q5 / Q6).

mod pills;
mod rows;
mod snapshot;

use flowy_agent::{
    AcceptedMessage, ChildWorkState, ChildWorkSummary, ReceiptState,
};

use crate::panel::StudioPanel;

/// Visual tone for the compact `bg-tasks-slot` and Home resume pills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgPillTone {
    Active,
    Attention,
}

/// Compact summary rendered in `chat.rs::bg_tasks_dock_slot` and `home.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgPillSummary {
    pub label: String,
    pub tone: BgPillTone,
    pub count: usize,
    pub detail: Option<String>,
}

/// Cached active-work snapshot for the two-section popover (deduplicated by `work_id` / `receipt_id`).
/// Remaining active legacy `Standard` sessions fold directly into `current_works` / `other_works`
/// and naturally exit once settled.
#[derive(Clone, Debug, Default)]
pub struct PopoverWorksSnapshot {
    pub current_works: Vec<ChildWorkSummary>,
    pub current_receipts: Vec<(AcceptedMessage, ReceiptState)>,
    pub other_works: Vec<(String, ChildWorkSummary)>,
    pub other_receipts: Vec<(AcceptedMessage, ReceiptState)>,
}

impl PopoverWorksSnapshot {
    #[must_use]
    pub const fn current_count(&self) -> usize {
        self.current_works.len() + self.current_receipts.len()
    }

    #[must_use]
    pub const fn other_count(&self) -> usize {
        self.other_works.len() + self.other_receipts.len()
    }

    #[must_use]
    pub const fn total_count(&self) -> usize {
        self.current_count() + self.other_count()
    }
}

const fn is_work_in_flight(state: ChildWorkState) -> bool {
    matches!(
        state,
        ChildWorkState::AwaitingApproval
            | ChildWorkState::Running
            | ChildWorkState::Verifying
            | ChildWorkState::Retrying
            | ChildWorkState::Queued
            | ChildWorkState::Stopping
    )
}

const fn is_work_attention(state: ChildWorkState) -> bool {
    matches!(
        state,
        ChildWorkState::AwaitingApproval
            | ChildWorkState::NeedsVerification
            | ChildWorkState::Failed
            | ChildWorkState::Partial
    )
}

const fn is_work_cancellable(state: ChildWorkState) -> bool {
    matches!(
        state,
        ChildWorkState::AwaitingApproval
            | ChildWorkState::Running
            | ChildWorkState::Verifying
            | ChildWorkState::Retrying
            | ChildWorkState::Queued
    )
}

/// Whether a unified background task row should expose a Stop / Cancel action.
///
/// Folded root sessions (`Standard` or self-waiting `Router`) parked in
/// `AwaitingApproval` have no running turn to stop and are resolved via their
/// open/card action instead, while running root turns and child `Worker` rows
/// remain cancellable.
#[expect(
    clippy::redundant_pub_crate,
    reason = "explicit crate-visible helper inside private router_works module"
)]
pub(crate) fn is_work_row_cancellable(work: &ChildWorkSummary) -> bool {
    is_work_cancellable(work.state)
        && !(work.work_id == work.root_session_id
            && work.state == ChildWorkState::AwaitingApproval)
}

pub const fn work_state_badge_key(state: ChildWorkState) -> &'static str {
    match state {
        ChildWorkState::AwaitingApproval => "board.state_needs_approval",
        ChildWorkState::NeedsVerification => "chat.status_needs_verification",
        ChildWorkState::Stopped => "chat.status_stopped",
        ChildWorkState::Failed | ChildWorkState::Partial => "chat.status_error",
        ChildWorkState::Retrying => "board.receipt_retrying",
        ChildWorkState::Queued => "chat.bg_work_queued",
        ChildWorkState::Stopping => "chat.status_stopping",
        ChildWorkState::Delivered => "chat.status_delivered",
        ChildWorkState::Completed => "chat.status_completed",
        ChildWorkState::Running
        | ChildWorkState::Verifying
        | ChildWorkState::Idle => "chat.bg_task_running",
    }
}

pub const fn work_row_badge_key(work: &ChildWorkSummary) -> &'static str {
    if work.verified_passed
        && matches!(
            work.state,
            ChildWorkState::Delivered | ChildWorkState::Completed
        )
    {
        "verify.card.passed"
    } else {
        work_state_badge_key(work.state)
    }
}

const fn work_priority_rank(state: ChildWorkState) -> u8 {
    match state {
        ChildWorkState::AwaitingApproval => 0,
        ChildWorkState::Failed
        | ChildWorkState::Partial
        | ChildWorkState::NeedsVerification => 1,
        ChildWorkState::Running
        | ChildWorkState::Verifying
        | ChildWorkState::Retrying => 2,
        ChildWorkState::Stopping => 3,
        ChildWorkState::Queued => 4,
        ChildWorkState::Stopped
        | ChildWorkState::Delivered
        | ChildWorkState::Completed
        | ChildWorkState::Idle => 5,
    }
}

const fn receipt_priority_rank(state: ReceiptState) -> u8 {
    match state {
        ReceiptState::Running => 0,
        ReceiptState::Retrying => 1,
        ReceiptState::Dead | ReceiptState::Quarantined => 2,
        ReceiptState::Queued => 3,
        ReceiptState::Completed | ReceiptState::Cancelled => 4,
    }
}

impl StudioPanel {
    /// Rebuilds the cached popover/pill snapshot from `AgentHandle`.
    /// Called strictly on structural updates, surface changes, or throttled
    /// background-worker updates — never inside `Render::render`.
    pub(crate) fn refresh_popover_works(&mut self) {
        self.all_attentions_map = self.agent.session_attention_map();
        self.refresh_popover_snapshot();
    }

    pub(crate) fn refresh_popover_snapshot(&mut self) {
        self.popover_works = self.collect_popover_works();
        self.last_popover_works_refresh = Some(std::time::Instant::now());
    }
}
