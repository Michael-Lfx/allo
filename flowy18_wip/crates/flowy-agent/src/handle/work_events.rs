//! Bounded, version-safe in-memory Work event inbox and priority-ordered
//! Router turn scheduler (`pending_router_followups` FIFO > `[WorkEventBatch]`).
//!
//! A batch stays owned by the inbox until its announcement turn settles: a
//! failed announcement (e.g. a transient model transport error) puts the
//! batch back and retries with backoff, and once the retries are used up the
//! host posts the Worker results into the conversation itself, so a finished
//! Worker's result is never dropped silently.

mod batch_synthesis;
mod deliverable_verification;
mod goal_belief;
mod goal_continuation;
mod inbox;
mod result_settlement;
mod text_sanitization;

pub(super) use batch_synthesis::{
    sibling_work_counts, worker_needs_optional_summary,
};
pub(super) use deliverable_verification::{
    available_delivery, extract_result_evidence,
    extract_worker_submission_output, formal_delivery_pair,
    is_result_deliverable_to_chat, is_visible_user_prompt,
    origin_resolves_to_visible_user_turn, verify_submission_deliverables,
    verify_submission_deliverables_with_lookup, visible_user_message_origins,
};
pub(super) use goal_belief::capability_goal_met;
pub(super) use goal_continuation::{
    try_park_readonly_disambiguation_for_worker, worker_goal_needs_wake,
};
#[cfg(test)]
pub(super) use inbox::push_work_event;
pub(super) use inbox::{
    MAX_ROUTER_FOLLOWUPS, RouterInbox, WorkEvent, WorkEventKind,
    clear_announcement_in_flight, push_worker_work_event,
    schedule_router_inbox_flush, settle_announcement,
};
pub(super) use result_settlement::{
    CommitResultInput, commit_result, commit_worker_question_result,
    failure_reason_key, raw_failure_text, worker_failure_error_key,
};
pub use text_sanitization::sanitize_user_facing_text;
pub(super) use text_sanitization::{
    render_origin_group_text, render_question_result_text,
};

#[cfg(test)]
pub(super) use batch_synthesis::batch_needs_stage_synthesis;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handle::router::{ChildWorkState, ChildWorkSummary};
    use crate::projection::TurnStatus;
    use flowy_agent_core::{
        AutomationResultMetadata, AutomationRunOutcome, ContentBlock, Message,
        MessageSource, Role, SessionOrigin, WorkAccessMode,
    };

    fn stub_work(id: &str, state: ChildWorkState) -> ChildWorkSummary {
        ChildWorkSummary {
            work_id: id.into(),
            root_session_id: "router-1".into(),
            title: id.into(),
            access_mode: WorkAccessMode::ReadWrite,
            origin: SessionOrigin::Home,
            workspace_root: None,
            state,
            turn_status: TurnStatus::Idle,
            contract_revision: None,
            heartbeat: None,
            pending_cards: Vec::new(),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at: 0,
        }
    }

    #[test]
    fn sibling_work_counts_detects_awaiting_approval_even_without_cards() {
        let works = vec![
            stub_work("w-run", ChildWorkState::Running),
            stub_work("w-queue", ChildWorkState::Queued),
            stub_work("w-retry", ChildWorkState::Retrying),
            stub_work("w-wait", ChildWorkState::AwaitingApproval),
            stub_work("w-done", ChildWorkState::Completed),
        ];
        assert_eq!(sibling_work_counts(&works), (3, 1));
    }

    #[test]
    fn is_visible_user_prompt_excludes_automation_results_and_reminders() {
        let user_msg = Message {
            id: "u1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("hello")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        assert!(is_visible_user_prompt(&user_msg));

        let auto_msg = Message {
            id: "a1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("auto body")],
            source: MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: "auto-1".into(),
                    run_id: "run-1".into(),
                    title: "Daily".into(),
                    outcome: AutomationRunOutcome::Succeeded,
                    started_at_ms: None,
                    duration_secs: None,
                    prompt: String::new(),
                    full_body: None,
                },
            )),
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        assert!(!is_visible_user_prompt(&auto_msg));

        let reminder_msg = Message {
            id: "r1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("standup")],
            source: MessageSource::Reminder {
                automation_id: "auto-2".into(),
                run_id: "run-2".into(),
                title: "Standup".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        assert!(!is_visible_user_prompt(&reminder_msg));
    }
}
