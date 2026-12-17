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

    let mut changed = false;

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
    use super::status_transition_requires_full_snapshot;
    use flowy_agent::TurnStatus;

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
}
