//! Event-driven cached Router active child-Works status pill, queued follow-up
//! badge, and two-section (`This conversation` / `Other conversations`)
//! background popover (PR-2B Q2 / Q5 / Q6).

mod pills;
mod rows;
mod snapshot;
mod task_drawer;
mod task_drawer_view;

pub use pills::{BgTasksPopoverView, StopTasksPopoverView};
pub use rows::{
    RouterWorkAction, RouterWorkActionHandler, WorkRowContext,
    render_child_work_row,
};
#[cfg(test)]
pub use snapshot::disambiguated_action_labels;
pub use snapshot::{
    clean_public_task_title, resolve_receipt_owners_from_read_snapshot,
};
pub use task_drawer::{
    TASK_DRAWER_DEFAULT_PAGE_SIZE, TaskDrawerAction, TaskDrawerActionHandler,
    TaskDrawerCache, TaskDrawerHeightTier, TaskDrawerLabels,
    project_task_drawer_counts_from_read_snapshot,
    project_task_drawer_from_read_snapshot,
};
pub use task_drawer_view::TaskDrawerView;

use flowy_agent::{
    AcceptedMessage, ChildWorkState, ChildWorkSummary, ReceiptState,
};
use flowy_i18n::I18n;

/// Visual tone for the compact `bg-tasks-slot` and Home resume pills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgPillTone {
    Active,
    Attention,
}

/// Compact summary rendered in `chat.rs` and `home.rs`.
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
#[must_use]
pub fn is_work_row_cancellable(work: &ChildWorkSummary) -> bool {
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

/// Formats the secondary status line for a child-work row.
///
/// Settled / terminal works never display stale in-flight heartbeat subtitles
/// (such as "Searching workspace files"); delivered/completed works summarize
/// their deliverable count when files were produced, while active states keep
/// live localized heartbeat telemetry.
#[must_use]
pub fn work_row_progress_subtitle(
    work: &ChildWorkSummary,
    i18n: &I18n,
) -> Option<String> {
    match work.state {
        ChildWorkState::Delivered | ChildWorkState::Completed => {
            let delivered = work.delivered_artifact_ids.len();
            (delivered > 0).then(|| {
                i18n.tf(
                    "notifications.delivered_files",
                    &[("count", &delivered.to_string())],
                )
            })
        }
        ChildWorkState::Stopped
        | ChildWorkState::Failed
        | ChildWorkState::Partial
        | ChildWorkState::NeedsVerification
        | ChildWorkState::Idle => None,
        ChildWorkState::Running
        | ChildWorkState::Verifying
        | ChildWorkState::Stopping
        | ChildWorkState::AwaitingApproval
        | ChildWorkState::Retrying
        | ChildWorkState::Queued => work.heartbeat.as_ref().and_then(|hb| {
            crate::pending_card::format_heartbeat_line_localized(hb, &|key| {
                i18n.t(key)
            })
        }),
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

#[cfg(test)]
mod tests {
    use flowy_agent::{
        BranchHeartbeat, ChildWorkState, ChildWorkSummary, SessionOrigin,
        TurnStatus, WorkAccessMode,
    };
    use flowy_i18n::{I18n, Locale};

    use super::work_row_progress_subtitle;

    fn sample_work(
        state: ChildWorkState,
        delivered_artifact_ids: Vec<String>,
    ) -> ChildWorkSummary {
        ChildWorkSummary {
            work_id: "w-1".into(),
            root_session_id: "r-1".into(),
            title: "Summarize sales".into(),
            access_mode: WorkAccessMode::ReadWrite,
            origin: SessionOrigin::Home,
            workspace_root: None,
            state,
            turn_status: TurnStatus::Completed,
            contract_revision: Some(1),
            heartbeat: Some(BranchHeartbeat {
                current_action: "grep: report.md".into(),
                ..BranchHeartbeat::default()
            }),
            pending_cards: Vec::new(),
            delivered_artifact_ids,
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at: 1_760_000_000_000,
        }
    }

    #[test]
    fn settled_work_row_subtitle_never_leaks_stale_in_flight_heartbeat() {
        for locale in [Locale::ZhCn, Locale::En] {
            let mut i18n = I18n::embedded("Flowy");
            i18n.set_locale(locale);
            let searching_text = i18n.t("chat.progress_searching_workspace");

            for settled in
                [ChildWorkState::Delivered, ChildWorkState::Completed]
            {
                let with_file = sample_work(settled, vec!["art-1".into()]);
                let sub = work_row_progress_subtitle(&with_file, &i18n).expect(
                    "delivered work with artifacts should summarize count",
                );
                assert!(
                    !sub.contains(&searching_text),
                    "stale heartbeat leaked for {settled:?}: {sub}"
                );
                assert_eq!(
                    sub,
                    i18n.tf("notifications.delivered_files", &[("count", "1")])
                );

                let no_file = sample_work(settled, Vec::new());
                assert_eq!(work_row_progress_subtitle(&no_file, &i18n), None);
            }

            for terminal in [
                ChildWorkState::Stopped,
                ChildWorkState::Failed,
                ChildWorkState::Partial,
                ChildWorkState::NeedsVerification,
                ChildWorkState::Idle,
            ] {
                let work = sample_work(terminal, vec!["art-1".into()]);
                assert_eq!(
                    work_row_progress_subtitle(&work, &i18n),
                    None,
                    "terminal state {terminal:?} must not show stale heartbeat"
                );
            }

            for active in [
                ChildWorkState::Running,
                ChildWorkState::Verifying,
                ChildWorkState::Stopping,
                ChildWorkState::AwaitingApproval,
                ChildWorkState::Retrying,
                ChildWorkState::Queued,
            ] {
                let work = sample_work(active, Vec::new());
                let sub = work_row_progress_subtitle(&work, &i18n)
                    .expect("active state must preserve live heartbeat");
                assert!(
                    sub.contains(&searching_text),
                    "active state {active:?} expected live heartbeat, got {sub}"
                );
            }
        }
    }
}
