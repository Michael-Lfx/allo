//! Pure per-turn credit usage reconciliation planner for Progress Board.
//!
//! Computes declarative [`TurnUsageSyncRequest`] batches from a
//! [`WorkBoardSnapshot`] and [`TurnUsageCache`] with zero `StudioPanel` or GPUI
//! coupling:
//! - newly settled turns anywhere (Home / Chat / Board),
//! - live Single-Session Board turns (new arrivals & mid-flight call growth),
//! - bounded Global Board historical backfill (newest 60 uncached settled turns).

use std::collections::BTreeSet;

use flowy_studio_ports::WorkBoardSnapshot;

use super::{TurnUsageSyncItem, TurnUsageSyncPriority, TurnUsageSyncRequest};
use crate::credits::TurnUsageCache;

/// Hard upper bound on uncached historical settled turns queued per Global
/// Board open so heavy accounts never burst hundreds of background requests.
const MAX_BACKGROUND_BACKFILL_TURNS: usize = 60;

fn collect_session_turn_sync_items(
    index: &flowy_agent::SessionTurnUsageIndex,
    cache: &TurnUsageCache,
    exclude: &BTreeSet<String>,
    retry_failed: bool,
) -> Vec<TurnUsageSyncItem> {
    let mut items = Vec::new();
    for tid in &index.tracked_turn_ids {
        if exclude.contains(tid) {
            continue;
        }
        let is_active = index.is_turn_active(tid);
        let observed = index.observed_calls_for_turn(tid);
        if cache.needs_fetch(tid, is_active, observed, retry_failed) {
            items.push(TurnUsageSyncItem {
                turn_id: tid.clone(),
                is_active,
                observed_llm_calls: observed,
                is_aborted_or_errored: index
                    .aborted_or_errored_turn_ids
                    .contains(tid),
                force_refresh: false,
            });
        }
    }
    items
}

fn collect_global_background_turn_sync_items(
    snapshot: &WorkBoardSnapshot,
    cache: &TurnUsageCache,
) -> Vec<TurnUsageSyncItem> {
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    for group in &snapshot.sessions {
        let idx = &group.turn_usage_index;
        for tid in idx.tracked_turn_ids.iter().rev() {
            if items.len() >= MAX_BACKGROUND_BACKFILL_TURNS {
                return items;
            }
            if idx.is_turn_active(tid) || !seen.insert(tid.as_str()) {
                continue;
            }
            let observed = idx.observed_calls_for_turn(tid);
            if cache.needs_fetch(tid, false, observed, false) {
                items.push(TurnUsageSyncItem {
                    turn_id: tid.clone(),
                    is_active: false,
                    observed_llm_calls: observed,
                    is_aborted_or_errored: idx
                        .aborted_or_errored_turn_ids
                        .contains(tid),
                    force_refresh: false,
                });
            }
        }
    }
    items
}

/// Plans one bounded sync batch for the currently visible Board scope.
pub(super) fn plan_visible_board_turn_usage(
    snapshot: &WorkBoardSnapshot,
    cache: &TurnUsageCache,
    selected_session_id: Option<&str>,
    retry_failed: bool,
) -> Option<TurnUsageSyncRequest> {
    let empty_exclude = BTreeSet::new();
    if let Some(sid) = selected_session_id {
        let group = snapshot.sessions.iter().find(|g| g.session_id == sid)?;
        let items = collect_session_turn_sync_items(
            &group.turn_usage_index,
            cache,
            &empty_exclude,
            retry_failed,
        );
        return (!items.is_empty()).then_some(TurnUsageSyncRequest {
            priority: TurnUsageSyncPriority::Foreground,
            retry_failed,
            items,
        });
    }
    let items = collect_global_background_turn_sync_items(snapshot, cache);
    (!items.is_empty()).then_some(TurnUsageSyncRequest {
        priority: TurnUsageSyncPriority::Background,
        retry_failed: false,
        items,
    })
}

/// Plans a forced single-turn Foreground refresh triggered by an explicit row click.
pub(super) fn plan_manual_turn_usage_refresh(
    snapshot: &WorkBoardSnapshot,
    turn_id: String,
) -> TurnUsageSyncRequest {
    let (is_active, observed_llm_calls, is_aborted_or_errored) =
        find_turn_sync_metadata(snapshot, &turn_id);
    TurnUsageSyncRequest {
        priority: TurnUsageSyncPriority::Foreground,
        retry_failed: true,
        items: vec![TurnUsageSyncItem {
            turn_id,
            is_active,
            observed_llm_calls,
            is_aborted_or_errored,
            force_refresh: true,
        }],
    }
}

/// Looks up live runtime metadata for one tracked `turn_id` inside `snapshot`.
fn find_turn_sync_metadata(
    snapshot: &WorkBoardSnapshot,
    turn_id: &str,
) -> (bool, usize, bool) {
    for group in &snapshot.sessions {
        let idx = &group.turn_usage_index;
        if idx.tracked_turn_ids.iter().any(|tid| tid == turn_id) {
            return (
                idx.is_turn_active(turn_id),
                idx.observed_calls_for_turn(turn_id),
                idx.aborted_or_errored_turn_ids.contains(turn_id),
            );
        }
    }
    (false, 0, false)
}

/// Reconciles active->settled turn transitions across all surfaces and
/// optionally plans visible Board scope sync batches.
pub(super) fn plan_post_snapshot_turn_usage(
    snapshot: &WorkBoardSnapshot,
    cache: &TurnUsageCache,
    prev_active_turn_ids: &mut BTreeSet<String>,
    selected_session_id: Option<&str>,
    supports_full_billing: bool,
    sync_visible_turns: bool,
) -> Vec<TurnUsageSyncRequest> {
    let mut curr_active = BTreeSet::new();
    for group in &snapshot.sessions {
        curr_active
            .extend(group.turn_usage_index.active_turn_ids.iter().cloned());
    }
    let newly_settled: BTreeSet<String> = prev_active_turn_ids
        .difference(&curr_active)
        .cloned()
        .collect();
    *prev_active_turn_ids = curr_active;

    if !supports_full_billing {
        return Vec::new();
    }

    let mut requests = Vec::new();
    if !newly_settled.is_empty() {
        let mut settled_items = Vec::new();
        for group in &snapshot.sessions {
            let idx = &group.turn_usage_index;
            for tid in &idx.tracked_turn_ids {
                if newly_settled.contains(tid) {
                    settled_items.push(TurnUsageSyncItem {
                        turn_id: tid.clone(),
                        is_active: false,
                        observed_llm_calls: idx.observed_calls_for_turn(tid),
                        is_aborted_or_errored: idx
                            .aborted_or_errored_turn_ids
                            .contains(tid),
                        force_refresh: true,
                    });
                }
            }
        }
        if !settled_items.is_empty() {
            requests.push(TurnUsageSyncRequest {
                priority: TurnUsageSyncPriority::Foreground,
                retry_failed: true,
                items: settled_items,
            });
        }
    }

    if !sync_visible_turns {
        return requests;
    }

    if let Some(sid) = selected_session_id {
        if let Some(group) =
            snapshot.sessions.iter().find(|g| g.session_id == sid)
        {
            let items = collect_session_turn_sync_items(
                &group.turn_usage_index,
                cache,
                &newly_settled,
                false,
            );
            if !items.is_empty() {
                requests.push(TurnUsageSyncRequest {
                    priority: TurnUsageSyncPriority::Foreground,
                    retry_failed: false,
                    items,
                });
            }
        }
    } else {
        let items = collect_global_background_turn_sync_items(snapshot, cache);
        if !items.is_empty() {
            requests.push(TurnUsageSyncRequest {
                priority: TurnUsageSyncPriority::Background,
                retry_failed: false,
                items,
            });
        }
    }
    requests
}
