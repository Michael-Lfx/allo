//! Low-cost GPUI read-model refresh for background-work popovers.
//!
//! GPUI renders from the latest host-owned state. This module replaces the
//! shared lightweight read snapshot as a whole after applying a live-progress
//! overlay, so Dock/Popover/attention consumers still see one coherent model.
//! Full board collection is reserved for membership, status-terminal, and
//! other structural boundaries.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use flowy_agent::{
    ChildWorkState, LiveSessionProgress, LiveSessionProgressSnapshot,
    SessionRole, TurnStatus,
};

use super::StudioPanel;
use crate::board_projection::{StudioReadSnapshot, StudioSessionSnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveOverlayResult {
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

fn progress_work_state(status: &TurnStatus) -> Option<ChildWorkState> {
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
fn apply_live_progress(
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
    known_ids.extend(
        read_snapshot
            .worker_root_ids
            .keys()
            .map(String::as_str),
    );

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
            if session.role != progress.role || progress.root_session_id.is_some()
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
            changed |= read_snapshot
                .busy_session_ids
                .insert(progress.id.clone());
        } else {
            changed |= read_snapshot
                .busy_session_ids
                .remove(progress.id.as_str());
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
    let mut changed = false;

    if session.summary.title != progress.title {
        session.summary.title.clone_from(&progress.title);
        changed = true;
    }
    if session.summary.updated_at != progress.updated_at {
        session.summary.updated_at = progress.updated_at;
        changed = true;
    }
    if session.status != progress.status {
        session.status.clone_from(&progress.status);
        changed = true;
    }
    if session.heartbeat != progress.heartbeat {
        session.heartbeat.clone_from(&progress.heartbeat);
        changed = true;
    }
    changed
}

fn apply_work_progress(
    work: &mut flowy_agent::ChildWorkSummary,
    progress: &LiveSessionProgress,
) -> bool {
    let mut changed = false;

    // Match `build_child_works_from_records`: an empty live title must not
    // erase the durable record title already present in the read snapshot.
    if !progress.title.trim().is_empty() && work.title != progress.title {
        work.title.clone_from(&progress.title);
        changed = true;
    }
    if progress.updated_at > work.updated_at {
        work.updated_at = progress.updated_at;
        changed = true;
    }
    if work.turn_status != progress.status {
        work.turn_status.clone_from(&progress.status);
        changed = true;
    }
    if work.heartbeat != progress.heartbeat {
        work.heartbeat.clone_from(&progress.heartbeat);
        changed = true;
    }
    if let Some(next_state) = progress_work_state(&progress.status)
        && work.state != next_state
    {
        work.state = next_state;
        changed = true;
    }

    changed
}

/// Refreshes the Popover's source snapshot cheaply for progress-only updates.
///
/// If topology or an attention/delivery boundary changed, it falls back to one
/// authoritative full input collection. It never performs that collection for
/// ordinary heartbeat/title/status progress while work remains in-flight.
pub(super) fn refresh_popover_works(panel: &mut StudioPanel) {
    let started = Instant::now();
    let progress = panel.agent.live_session_progress_snapshot();
    let mut next_snapshot = panel.read_snapshot.clone();
    let overlay = apply_live_progress(&mut next_snapshot, &progress);
    let used_full_snapshot = overlay == LiveOverlayResult::RequiresFullSnapshot;

    match overlay {
        LiveOverlayResult::RequiresFullSnapshot => {
            let inputs = panel
                .agent
                .board_snapshot_inputs(&panel.visible_receipts);
            let refreshed = StudioReadSnapshot::from_board_inputs(&inputs);
            panel.all_attentions_map =
                Arc::new(refreshed.session_attentions.clone());
            panel.read_snapshot = refreshed;
            panel.read_snapshot_rev =
                panel.read_snapshot_rev.wrapping_add(1);
        }
        LiveOverlayResult::Updated => {
            panel.read_snapshot = next_snapshot;
            panel.read_snapshot_rev =
                panel.read_snapshot_rev.wrapping_add(1);
        }
        LiveOverlayResult::Unchanged => {}
    }

    panel.refresh_popover_snapshot();

    tracing::debug!(
        target: "flowy_studio::snapshot",
        refresh_kind = if used_full_snapshot {
            "full_boundary"
        } else {
            "live_progress"
        },
        current_works = panel.popover_works.current_works.len(),
        other_works = panel.popover_works.other_works.len(),
        current_receipts = panel.popover_works.current_receipts.len(),
        other_receipts = panel.popover_works.other_receipts.len(),
        read_snapshot_rev = panel.read_snapshot_rev,
        duration_ms = started.elapsed().as_millis(),
        "refreshed background-work popover snapshot"
    );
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
