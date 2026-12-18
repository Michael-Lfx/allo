//! Mutate only the live session while its lock is held. Engine calls, persistence
//! and cancellation stay with the owner of the reserved turn.

use flowy_agent_core::{BranchHeartbeat, PromptSubmission, types::CancelToken};

use crate::handle::{
    LiveSessionState, MAX_AUTO_TITLE_ATTEMPTS, TITLE_MAX_CHARS, TurnStatus,
    now_ms, title,
};

pub(super) struct LiveTurnStart<'a> {
    pub(super) is_background_announcement: bool,
    pub(super) turn_dispatch_receipt_id: Option<String>,
    pub(super) clear_dispatch_receipt: bool,
    pub(super) skip_push_user_line: bool,
    pub(super) user_display_text: &'a str,
    pub(super) user_message_id: Option<String>,
    pub(super) persisted_user_submission: Option<PromptSubmission>,
    pub(super) skip_auto_title: bool,
    pub(super) can_generate_title: bool,
}

pub(super) fn activate_session(
    session: &mut LiveSessionState,
    start: LiveTurnStart<'_>,
) -> (Option<String>, Option<CancelToken>) {
    let LiveTurnStart {
        is_background_announcement,
        turn_dispatch_receipt_id,
        clear_dispatch_receipt,
        skip_push_user_line,
        user_display_text,
        user_message_id,
        persisted_user_submission,
        skip_auto_title,
        can_generate_title,
    } = start;
    let now = now_ms();
    let prev_status =
        std::mem::replace(&mut session.status, TurnStatus::Running);
    session.active_turn_is_internal = is_background_announcement;
    session.active_turn_prev_status = is_background_announcement.then(|| {
        if prev_status.is_busy() {
            TurnStatus::Completed
        } else {
            prev_status
        }
    });
    session.turn_started_at = Some(now);
    session.updated_at = now;
    if let Some(rid) = turn_dispatch_receipt_id {
        session.active_dispatch_receipt_id = Some(rid);
    } else if clear_dispatch_receipt {
        session.active_dispatch_receipt_id = None;
    }
    session.heartbeat = Some(BranchHeartbeat {
        last_completed: None,
        last_completed_at_ms: None,
        current_action: "thinking".to_owned(),
        next_check_hint: Some("awaiting first tool or model step".to_owned()),
        awaiting_evidence: true,
    });
    if !skip_push_user_line {
        session.projection.push_user_with_submission(
            user_display_text,
            user_message_id,
            persisted_user_submission,
        );
    }
    if skip_auto_title {
        (None, None)
    } else if session.titled {
        let signal = if session.auto_title_pending
            && !session.auto_title_in_flight
            && session.auto_title_attempts < MAX_AUTO_TITLE_ATTEMPTS
            && can_generate_title
        {
            session.title_signal.cancel();
            let signal = CancelToken::new();
            session.title_signal = signal.clone();
            Some(signal)
        } else {
            None
        };
        (None, signal)
    } else {
        session.title = title::clamp_title(
            &title::fallback_title(user_display_text, TITLE_MAX_CHARS),
            TITLE_MAX_CHARS,
        );
        session.titled = true;
        session.auto_title_pending = true;
        let signal = can_generate_title.then(CancelToken::new);
        if let Some(signal) = &signal {
            session.title_signal.cancel();
            session.title_signal = signal.clone();
        }
        (Some(session.title.clone()), signal)
    }
}
