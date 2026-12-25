//! `TurnObserver` projection, history hydration, artifact capture, and verification card folding.

mod artifact_capture;
mod auto_title_and_deletions;
mod file_change_diff;
mod history_restore;
mod index_persistence;
mod legacy_tool_results;
mod live_callbacks;
mod message_projection;
mod verification_cards;

pub(super) use artifact_capture::{
    backfill_conversation_artifacts, capture_turn_artifacts,
    confirm_commit_audit, sync_artifact_title,
};
pub(super) use auto_title_and_deletions::{
    AutoTitleRequest, allows_auto_title, cancel_receipts_for_sessions,
    generate_title, migrate_legacy_source_deletions, recover_session_deletions,
    try_claim_auto_title_in_epoch,
};
pub(super) use history_restore::{
    import_engine_sessions, is_internal_resume_message,
};
pub(super) use index_persistence::{
    ensure_engine_session, finish_interrupted_lines, hydrate_engine,
    live_status, persist_index, sync_engine_titles,
};
pub(super) use live_callbacks::{
    UiObserver, apply_delivery_commit_to_live, clear_live_heartbeat,
    mark_delivery_failed,
};
pub(super) use message_projection::{
    is_suspension_control_signal, persisted_legacy_work_event_projection,
};
pub(super) use verification_cards::{
    extract_session_preview, is_internal_control_line_text,
    parse_verification_line_with_index,
};

#[cfg(test)]
pub(super) use auto_title_and_deletions::{
    title_model_route, try_claim_auto_title,
};
#[cfg(test)]
pub(super) use file_change_diff::{take_file_change, tool_arg_key};
#[cfg(test)]
pub(super) use history_restore::restore_existing_history;
#[cfg(test)]
pub(super) use message_projection::{
    project_messages_with_index, tool_result_display_text,
};
#[cfg(test)]
pub(super) use verification_cards::{
    promote_latest_turn_verifications, upsert_verification_line,
};
