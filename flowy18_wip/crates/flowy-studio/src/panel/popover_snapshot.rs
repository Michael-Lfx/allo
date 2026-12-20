//! Low-cost GPUI read-model refresh for background-work popovers.
//!
//! GPUI renders from the latest host-owned state. This module replaces the
//! shared lightweight read snapshot as a whole after applying a live-progress
//! overlay, so Dock/Popover/attention consumers still see one coherent model.
//! Full board collection is reserved for membership, status-terminal, and
//! other structural boundaries.

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    ChildWorkState, LiveSessionProgress, LiveSessionProgressSnapshot,
    SessionRole, TurnStatus,
};

use crate::board_projection::{StudioReadSnapshot, StudioSessionSnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveOverlayResult {
    Unchanged,
    Updated,
    RequiresFullSnapshot,
}

fn status_transition_requires_full_snapshot(
    previous: &TurnStatus,
    next: &TurnStatus,
) -> bool {
    if previous == next {
        return false;
    }

    // Busy-to-busy changes are pure progress (Running -> Stopping / SavingFiles)
    // and can be projected without reading durable work contracts. Every
    // transition into a non-busy phase may change attention/delivery state.
    if !next.is_busy() {
        return true;
    }

    // Leaving a parked/terminal phase starts a new semantic work state. Refresh
    // the authoritative record once before presenting the new state.
    matches!(
        previous,
        TurnStatus::WaitingForUser
            | TurnStatus::DeliveryFailed
            | TurnStatus::Completed
            | TurnStatus::Stopped
            | TurnStatus::Error { .. }
    )
}

const fn progress_work_state(status: &TurnStatus) -> Option<ChildWorkState> {
    match status {
        TurnStatus::Running => Some(ChildWorkState::Running),
        TurnStatus::Stopping => Some(ChildWorkState::Stopping),
        TurnStatus::SavingFiles => Some(ChildWorkState::Verifying),
        _ => None,
    }
}

/// Applies a live-only progress snapshot to a cloned read model.
///
/// `RequiresFullSnapshot` is returned before mutating `read_snapshot` whenever
/// the live topology or semantic state may have changed. Callers must then
/// rebuild from `board_snapshot_inputs` exactly once.
pub(super) fn apply_live_progress(
    read_snapshot: &mut StudioReadSnapshot,
    live: &LiveSessionProgressSnapshot,
) -> LiveOverlayResult {
    // An initial snapshot taken before `Engine` finished hydrating lacks
    // authoritative `child_works`, `own_pending_cards`, and attentions. Upgrade
    // once as soon as `Engine` readiness changes.
    if read_snapshot.engine_ready != live.engine_ready {
        return LiveOverlayResult::RequiresFullSnapshot;
    }

    let progress_by_id: HashMap<&str, &LiveSessionProgress> = live
        .sessions
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();

    let mut known_ids: HashSet<&str> = read_snapshot
        .sessions
        .iter()
        .map(|session| session.summary.id.as_str())
        .collect();
    known_ids.extend(read_snapshot.worker_root_ids.keys().map(String::as_str));

    // A newly-created session or an unexpected role/root change is structural.
    if live
        .sessions
        .iter()
        .any(|entry| !known_ids.contains(entry.id.as_str()))
    {
        return LiveOverlayResult::RequiresFullSnapshot;
    }

    // Every top-level session in the host snapshot must still have a live
    // projection. A missing row may represent deletion or a topology change.
    if read_snapshot.sessions.iter().any(|session| {
        !progress_by_id.contains_key(session.summary.id.as_str())
    }) {
        return LiveOverlayResult::RequiresFullSnapshot;
    }

    // Validate topology and semantic state before applying any changes.
    for progress in &live.sessions {
        if progress.role == SessionRole::Worker {
            let expected_root = read_snapshot
                .worker_root_ids
                .get(&progress.id)
                .map(String::as_str);
            if expected_root != progress.root_session_id.as_deref() {
                return LiveOverlayResult::RequiresFullSnapshot;
            }
            if read_snapshot.engine_ready
                && let Some(root_id) = progress.root_session_id.as_deref()
                && let Some(parent) = read_snapshot
                    .sessions
                    .iter()
                    .find(|session| session.summary.id == root_id)
                && parent.role == SessionRole::Router
                && !parent
                    .child_works
                    .iter()
                    .any(|work| work.work_id == progress.id)
            {
                return LiveOverlayResult::RequiresFullSnapshot;
            }
        } else {
            let Some(session) = read_snapshot
                .sessions
                .iter()
                .find(|session| session.summary.id == progress.id)
            else {
                return LiveOverlayResult::RequiresFullSnapshot;
            };
            if session.role != progress.role
                || progress.root_session_id.is_some()
                || session.summary.pinned != progress.pinned
                || session.summary.archived != progress.archived
            {
                return LiveOverlayResult::RequiresFullSnapshot;
            }
            if status_transition_requires_full_snapshot(
                &session.status,
                &progress.status,
            ) {
                return LiveOverlayResult::RequiresFullSnapshot;
            }
        }
    }

    for session in &read_snapshot.sessions {
        for work in &session.child_works {
            let Some(progress) = progress_by_id.get(work.work_id.as_str())
            else {
                continue;
            };
            if progress.role != SessionRole::Worker
                || progress.root_session_id.as_deref()
                    != Some(work.root_session_id.as_str())
                || status_transition_requires_full_snapshot(
                    &work.turn_status,
                    &progress.status,
                )
            {
                return LiveOverlayResult::RequiresFullSnapshot;
            }
        }
    }

    let mut changed =
        if read_snapshot.active_session_id == live.active_session_id {
            false
        } else {
            read_snapshot
                .active_session_id
                .clone_from(&live.active_session_id);
            true
        };

    for session in &mut read_snapshot.sessions {
        let Some(progress) = progress_by_id.get(session.summary.id.as_str())
        else {
            // Checked above; retain this guard so a future refactor cannot
            // accidentally turn a topology mismatch into a partial update.
            return LiveOverlayResult::RequiresFullSnapshot;
        };
        changed |= apply_session_progress(session, progress);
    }

    for session in &mut read_snapshot.sessions {
        for work in &mut session.child_works {
            let Some(progress) = progress_by_id.get(work.work_id.as_str())
            else {
                continue;
            };
            changed |= apply_work_progress(work, progress);
        }
    }

    // Preserve any fence-only IDs that are not represented by a live session;
    // only update membership for IDs included in this consistent live capture.
    for progress in &live.sessions {
        if progress.status.is_busy() {
            changed |=
                read_snapshot.busy_session_ids.insert(progress.id.clone());
        } else {
            changed |=
                read_snapshot.busy_session_ids.remove(progress.id.as_str());
        }
    }

    if changed {
        LiveOverlayResult::Updated
    } else {
        LiveOverlayResult::Unchanged
    }
}

fn apply_session_progress(
    session: &mut StudioSessionSnapshot,
    progress: &LiveSessionProgress,
) -> bool {
    let title_changed = if session.summary.title == progress.title {
        false
    } else {
        session.summary.title.clone_from(&progress.title);
        true
    };
    let updated_at_changed =
        if session.summary.updated_at == progress.updated_at {
            false
        } else {
            session.summary.updated_at = progress.updated_at;
            true
        };
    let status_changed = if session.status == progress.status {
        false
    } else {
        session.status.clone_from(&progress.status);
        true
    };
    let heartbeat_changed = if session.heartbeat == progress.heartbeat {
        false
    } else {
        session.heartbeat.clone_from(&progress.heartbeat);
        true
    };
    title_changed || updated_at_changed || status_changed || heartbeat_changed
}

fn apply_work_progress(
    work: &mut flowy_agent::ChildWorkSummary,
    progress: &LiveSessionProgress,
) -> bool {
    // Match `build_child_works_from_records`: an empty live title must not
    // erase the durable record title already present in the read snapshot.
    let title_changed =
        if progress.title.trim().is_empty() || work.title == progress.title {
            false
        } else {
            work.title.clone_from(&progress.title);
            true
        };
    let updated_at_changed = if progress.updated_at <= work.updated_at {
        false
    } else {
        work.updated_at = progress.updated_at;
        true
    };
    let turn_status_changed = if work.turn_status == progress.status {
        false
    } else {
        work.turn_status.clone_from(&progress.status);
        true
    };
    let heartbeat_changed = if work.heartbeat == progress.heartbeat {
        false
    } else {
        work.heartbeat.clone_from(&progress.heartbeat);
        true
    };
    let state_changed =
        if let Some(next_state) = progress_work_state(&progress.status) {
            if work.state == next_state {
                false
            } else {
                work.state = next_state;
                true
            }
        } else {
            false
        };
    title_changed
        || updated_at_changed
        || turn_status_changed
        || heartbeat_changed
        || state_changed
}

#[cfg(test)]
mod tests {
    use flowy_agent::{
        AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
        ChildWorkState, ChildWorkSummary, LiveSessionProgress,
        LiveSessionProgressSnapshot, SessionOrigin, SessionRole,
        SessionSummary, TurnStatus, WorkAccessMode,
    };
    use flowy_i18n::I18n;

    use super::{
        LiveOverlayResult, apply_live_progress,
        status_transition_requires_full_snapshot,
    };
    use crate::board_projection::{StudioReadSnapshot, StudioSessionSnapshot};
    use crate::router_works::PopoverWorksSnapshot;

    fn make_router_snapshot(
        id: &str,
        title: &str,
        child_works: Vec<ChildWorkSummary>,
    ) -> StudioSessionSnapshot {
        StudioSessionSnapshot {
            summary: SessionSummary {
                id: id.to_owned(),
                title: title.to_owned(),
                updated_at: 100,
                project_id: None,
                workspace_root: None,
                pinned: false,
                archived: false,
                permission_mode: flowy_agent::PermissionMode::Auto,
                effective_permission_mode: flowy_agent::PermissionMode::Auto,
            },
            role: SessionRole::Router,
            status: TurnStatus::Idle,
            heartbeat: None,
            preview: None,
            child_works,
            own_pending_cards: Vec::new(),
        }
    }

    fn make_worker_summary(
        work_id: &str,
        root_session_id: &str,
        state: ChildWorkState,
        turn_status: TurnStatus,
    ) -> ChildWorkSummary {
        ChildWorkSummary {
            work_id: work_id.to_owned(),
            root_session_id: root_session_id.to_owned(),
            title: format!("Work {work_id}"),
            access_mode: WorkAccessMode::ReadWrite,
            origin: SessionOrigin::Home,
            workspace_root: None,
            state,
            turn_status,
            contract_revision: None,
            heartbeat: None,
            pending_cards: Vec::new(),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at: 110,
        }
    }

    fn make_live_entry(
        id: &str,
        role: SessionRole,
        root_session_id: Option<&str>,
        title: &str,
        status: TurnStatus,
    ) -> LiveSessionProgress {
        LiveSessionProgress {
            id: id.to_owned(),
            role,
            root_session_id: root_session_id.map(str::to_owned),
            title: title.to_owned(),
            updated_at: 100,
            pinned: false,
            archived: false,
            status,
            heartbeat: None,
        }
    }

    #[test]
    fn live_progress_only_keeps_busy_to_busy_transitions_lightweight() {
        assert!(!status_transition_requires_full_snapshot(
            &TurnStatus::Running,
            &TurnStatus::Stopping,
        ));
        assert!(!status_transition_requires_full_snapshot(
            &TurnStatus::Running,
            &TurnStatus::SavingFiles,
        ));
        assert!(!status_transition_requires_full_snapshot(
            &TurnStatus::Idle,
            &TurnStatus::Running,
        ));
    }

    #[test]
    fn semantic_terminal_transitions_require_an_authoritative_snapshot() {
        assert!(status_transition_requires_full_snapshot(
            &TurnStatus::Running,
            &TurnStatus::Completed,
        ));
        assert!(status_transition_requires_full_snapshot(
            &TurnStatus::Running,
            &TurnStatus::WaitingForUser,
        ));
        assert!(status_transition_requires_full_snapshot(
            &TurnStatus::WaitingForUser,
            &TurnStatus::Running,
        ));
    }

    #[test]
    fn active_session_switch_updates_owner_partition_without_full_rebuild() {
        let i18n = I18n::embedded("Flowy");
        let failed_status = TurnStatus::Error {
            message: "chat.status_error".to_owned(),
        };
        let mut snap = StudioReadSnapshot {
            active_session_id: None,
            engine_ready: true,
            sessions: vec![
                make_router_snapshot(
                    "r1",
                    "Router 1",
                    vec![make_worker_summary(
                        "w-fail",
                        "r1",
                        ChildWorkState::Failed,
                        failed_status.clone(),
                    )],
                ),
                make_router_snapshot("r2", "Router 2", Vec::new()),
            ],
            ..StudioReadSnapshot::default()
        };
        snap.worker_root_ids
            .insert("w-fail".to_owned(), "r1".to_owned());
        snap.session_attentions.insert(
            "r1".to_owned(),
            vec![AttentionItem {
                event_key: "attn-w-fail".to_owned(),
                kind: AttentionKind::Failed,
                severity: AttentionSeverity::Error,
                root_session_id: "r1".to_owned(),
                owner_session_id: "w-fail".to_owned(),
                owner_role: SessionRole::Worker,
                title: "Work w-fail".to_owned(),
                card_id: None,
                receipt_id: None,
                report_id: None,
                origin_message_id: None,
                submission_id: None,
                task_version: 1,
                reason: "chat.status_error".to_owned(),
                known_results: Vec::new(),
                missing_items: Vec::new(),
                capabilities: AttentionCapabilities {
                    can_resolve_card: false,
                    can_inspect_reason: true,
                    can_dismiss: true,
                    can_retry_delivery: false,
                    can_retry_receipt: false,
                    can_revise: false,
                    can_stop: false,
                    retry_blocked_reason: None,
                },
                updated_at: 110,
            }],
        );

        let mut live = LiveSessionProgressSnapshot {
            active_session_id: Some("r1".to_owned()),
            engine_ready: true,
            sessions: vec![
                make_live_entry(
                    "r1",
                    SessionRole::Router,
                    None,
                    "Router 1",
                    TurnStatus::Idle,
                ),
                make_live_entry(
                    "r2",
                    SessionRole::Router,
                    None,
                    "Router 2",
                    TurnStatus::Idle,
                ),
                make_live_entry(
                    "w-fail",
                    SessionRole::Worker,
                    Some("r1"),
                    "Work w-fail",
                    failed_status,
                ),
            ],
        };

        assert_eq!(
            apply_live_progress(&mut snap, &live),
            LiveOverlayResult::Updated
        );
        assert_eq!(snap.active_session_id.as_deref(), Some("r1"));
        let pop_r1 =
            PopoverWorksSnapshot::from_read_snapshot(&snap, &[], &[], &i18n);
        assert_eq!(pop_r1.current_works.len(), 1);
        assert_eq!(pop_r1.current_works[0].work_id, "w-fail");
        assert_eq!(pop_r1.other_works.len(), 0);

        // Switching to r2 updates active_session_id cheaply and moves w-fail back to other_works.
        live.active_session_id = Some("r2".to_owned());
        assert_eq!(
            apply_live_progress(&mut snap, &live),
            LiveOverlayResult::Updated
        );
        let pop_r2 =
            PopoverWorksSnapshot::from_read_snapshot(&snap, &[], &[], &i18n);
        assert_eq!(pop_r2.current_works.len(), 0);
        assert_eq!(pop_r2.other_works.len(), 1);
        assert_eq!(pop_r2.other_works[0].1.work_id, "w-fail");

        // Repeating the same live snapshot without changes is a no-op.
        assert_eq!(
            apply_live_progress(&mut snap, &live),
            LiveOverlayResult::Unchanged
        );
    }

    #[test]
    fn offline_initial_snapshot_upgrades_once_when_engine_becomes_ready() {
        let mut snap = StudioReadSnapshot {
            active_session_id: None,
            engine_ready: false,
            sessions: vec![make_router_snapshot("r1", "Router 1", Vec::new())],
            ..StudioReadSnapshot::default()
        };
        snap.worker_root_ids
            .insert("w1".to_owned(), "r1".to_owned());

        let live = LiveSessionProgressSnapshot {
            active_session_id: Some("r1".to_owned()),
            engine_ready: true,
            sessions: vec![
                make_live_entry(
                    "r1",
                    SessionRole::Router,
                    None,
                    "Router 1",
                    TurnStatus::Idle,
                ),
                make_live_entry(
                    "w1",
                    SessionRole::Worker,
                    Some("r1"),
                    "Work w1",
                    TurnStatus::Running,
                ),
            ],
        };

        assert_eq!(
            apply_live_progress(&mut snap, &live),
            LiveOverlayResult::RequiresFullSnapshot
        );
    }

    #[test]
    fn missing_worker_in_router_child_works_and_archive_toggle_require_full_snapshot()
     {
        let mut snap = StudioReadSnapshot {
            active_session_id: Some("r1".to_owned()),
            engine_ready: true,
            sessions: vec![make_router_snapshot("r1", "Router 1", Vec::new())],
            ..StudioReadSnapshot::default()
        };
        snap.worker_root_ids
            .insert("w1".to_owned(), "r1".to_owned());

        let live = LiveSessionProgressSnapshot {
            active_session_id: Some("r1".to_owned()),
            engine_ready: true,
            sessions: vec![
                make_live_entry(
                    "r1",
                    SessionRole::Router,
                    None,
                    "Router 1",
                    TurnStatus::Idle,
                ),
                make_live_entry(
                    "w1",
                    SessionRole::Worker,
                    Some("r1"),
                    "Work w1",
                    TurnStatus::Running,
                ),
            ],
        };
        assert_eq!(
            apply_live_progress(&mut snap, &live),
            LiveOverlayResult::RequiresFullSnapshot
        );

        // Once w1 is present in child_works, busy-to-busy updates stay incremental,
        // while archiving the parent router forces a full snapshot.
        snap.sessions[0].child_works.push(make_worker_summary(
            "w1",
            "r1",
            ChildWorkState::Running,
            TurnStatus::Running,
        ));
        let mut live_progress = live.clone();
        live_progress.sessions[1].status = TurnStatus::Stopping;
        live_progress.sessions[1].updated_at = 200;
        assert_eq!(
            apply_live_progress(&mut snap, &live_progress),
            LiveOverlayResult::Updated
        );
        assert_eq!(
            snap.sessions[0].child_works[0].state,
            ChildWorkState::Stopping
        );

        live_progress.sessions[0].archived = true;
        assert_eq!(
            apply_live_progress(&mut snap, &live_progress),
            LiveOverlayResult::RequiresFullSnapshot
        );
    }
}
