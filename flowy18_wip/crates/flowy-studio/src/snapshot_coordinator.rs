//! Coalesces redundant full [`BoardSnapshotInputs`] collection during startup
//! bursts and ties each collect to an explicit refresh reason for observability.

use std::time::{Duration, Instant};

/// Why the Studio requested a full board / read-model rebuild.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SnapshotRefreshReason {
    /// Popover live overlay could not apply; must reuse the board collect path.
    PopoverStructuralBoundary,
    /// Throttled board refresh from the agent pump (non-telemetry session churn).
    PumpThrottledBoard,
    /// Session / artifact / receipt structural `AgentUpdate`.
    StructuralAgentUpdate,
    /// Explicit UI action (cancel, dismiss attention, nav, pending card).
    UserAction,
    /// Cold `StudioPanel::new` reconciliation after agent `Initialized`.
    StartupReconciliation,
    /// Sign-out or host i18n sync rebuilding labels.
    HostResync,
    /// Caller did not classify; never coalesced away.
    Unspecified,
}

impl SnapshotRefreshReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PopoverStructuralBoundary => "popover_structural_boundary",
            Self::PumpThrottledBoard => "pump_throttled_board",
            Self::StructuralAgentUpdate => "structural_agent_update",
            Self::UserAction => "user_action",
            Self::StartupReconciliation => "startup_reconciliation",
            Self::HostResync => "host_resync",
            Self::Unspecified => "unspecified",
        }
    }
}

/// Cheap fingerprint taken immediately before a full collect to detect duplicate
/// work within a short coalescing window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotCollectFingerprint {
    pub live_session_count: usize,
    pub telemetry_revision: u64,
    pub access_epoch: u64,
    pub task_revision: u64,
}

/// Tracks the last authoritative full collect so popover boundaries and pump
/// bursts can share one background scan instead of three.
#[derive(Clone, Debug)]
pub struct StudioSnapshotCoordinator {
    last_full_at: Option<Instant>,
    last_generation: u64,
    last_reason: Option<SnapshotRefreshReason>,
    last_fingerprint: Option<SnapshotCollectFingerprint>,
    /// A full collect is running but not yet applied on the panel thread.
    collect_inflight: bool,
}

/// Duplicate structural collects inside this window are dropped when the agent
/// fingerprint is unchanged.
const FULL_COLLECT_COALESCE: Duration = Duration::from_millis(96);

/// After startup reconciliation, redundant `Unspecified` collects with an
/// unchanged fingerprint are dropped (nav / drawer hooks firing on first paint).
const STARTUP_UNSPECIFIED_GUARD: Duration = Duration::from_millis(512);

/// Popover structural fallbacks may reuse a board collect finished within this
/// window instead of running `board_snapshot_inputs` again.
pub const POPOVER_SHARE_BOARD_COLLECT: Duration = Duration::from_millis(192);

impl StudioSnapshotCoordinator {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_full_at: None,
            last_generation: 0,
            last_reason: None,
            last_fingerprint: None,
            collect_inflight: false,
        }
    }

    /// Marks a collect as scheduled so post-startup duplicates are dropped before
    /// the background worker applies.
    pub fn begin_scheduled_collect(
        &mut self,
        reason: SnapshotRefreshReason,
        fingerprint: SnapshotCollectFingerprint,
    ) {
        self.last_full_at = Some(Instant::now());
        self.last_reason = Some(reason);
        self.last_fingerprint = Some(fingerprint);
        self.collect_inflight = true;
    }

    #[cfg_attr(
        test,
        expect(
            dead_code,
            reason = "used when discarding stale background snapshots"
        )
    )]
    pub const fn clear_inflight_collect(&mut self) {
        self.collect_inflight = false;
    }

    #[must_use]
    pub fn recent_authoritative_collect_within(
        &self,
        window: Duration,
    ) -> bool {
        self.last_full_at
            .is_some_and(|started| started.elapsed() < window)
    }

    /// Returns `false` when the requested full collect should be skipped as a
    /// duplicate of work that just finished with the same agent fingerprint.
    pub fn should_run_full_collect(
        &self,
        reason: SnapshotRefreshReason,
        fingerprint: SnapshotCollectFingerprint,
    ) -> bool {
        if reason == SnapshotRefreshReason::Unspecified
            && self.should_drop_post_startup_unspecified(fingerprint)
        {
            return false;
        }
        let Some(last_at) = self.last_full_at else {
            return true;
        };
        if last_at.elapsed() > FULL_COLLECT_COALESCE {
            return true;
        }
        if reason == SnapshotRefreshReason::Unspecified
            || reason == SnapshotRefreshReason::UserAction
        {
            return true;
        }
        if self.last_fingerprint != Some(fingerprint) {
            return true;
        }
        let Some(last_reason) = self.last_reason else {
            return true;
        };
        // A second popover boundary or throttled board tick right after structural
        // startup work is always redundant when the fingerprint is stable.
        !matches!(
            reason,
            SnapshotRefreshReason::PopoverStructuralBoundary
                | SnapshotRefreshReason::PumpThrottledBoard,
        ) || last_reason < SnapshotRefreshReason::StructuralAgentUpdate
    }

    fn should_drop_post_startup_unspecified(
        &self,
        fingerprint: SnapshotCollectFingerprint,
    ) -> bool {
        if self.last_reason
            != Some(SnapshotRefreshReason::StartupReconciliation)
        {
            return false;
        }
        if self.last_fingerprint != Some(fingerprint) {
            return false;
        }
        if self.collect_inflight {
            return true;
        }
        let Some(last_at) = self.last_full_at else {
            return false;
        };
        last_at.elapsed() <= STARTUP_UNSPECIFIED_GUARD
    }

    pub fn record_full_collect(
        &mut self,
        generation: u64,
        reason: SnapshotRefreshReason,
        fingerprint: SnapshotCollectFingerprint,
    ) {
        self.last_full_at = Some(Instant::now());
        self.last_generation = generation;
        self.last_reason = Some(reason);
        self.last_fingerprint = Some(fingerprint);
        self.collect_inflight = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_popover_boundary_after_structural_collect() {
        let mut coord = StudioSnapshotCoordinator::new();
        let fp = SnapshotCollectFingerprint {
            live_session_count: 18,
            access_epoch: 1,
            task_revision: 1,
            telemetry_revision: 3,
        };
        coord.record_full_collect(
            1,
            SnapshotRefreshReason::StructuralAgentUpdate,
            fp,
        );
        assert!(!coord.should_run_full_collect(
            SnapshotRefreshReason::PopoverStructuralBoundary,
            fp,
        ));
        assert!(coord.should_run_full_collect(
            SnapshotRefreshReason::UserAction,
            fp,
        ));
    }

    #[test]
    fn startup_burst_coalesces_popover_and_throttled_board() {
        let mut coord = StudioSnapshotCoordinator::new();
        let fp = SnapshotCollectFingerprint {
            live_session_count: 18,
            access_epoch: 1,
            task_revision: 1,
            telemetry_revision: 1,
        };
        coord.record_full_collect(
            1,
            SnapshotRefreshReason::StartupReconciliation,
            fp,
        );
        assert!(!coord.should_run_full_collect(
            SnapshotRefreshReason::PopoverStructuralBoundary,
            fp,
        ));
        assert!(!coord.should_run_full_collect(
            SnapshotRefreshReason::PumpThrottledBoard,
            fp,
        ));
        assert!(coord.should_run_full_collect(
            SnapshotRefreshReason::StructuralAgentUpdate,
            fp,
        ));
    }

    #[test]
    fn drops_unspecified_while_startup_collect_inflight() {
        let mut coord = StudioSnapshotCoordinator::new();
        let fp = SnapshotCollectFingerprint {
            live_session_count: 18,
            access_epoch: 1,
            task_revision: 1,
            telemetry_revision: 1,
        };
        coord.begin_scheduled_collect(
            SnapshotRefreshReason::StartupReconciliation,
            fp,
        );
        assert!(
            !coord.should_run_full_collect(
                SnapshotRefreshReason::Unspecified,
                fp,
            )
        );
    }

    #[test]
    fn drops_unspecified_collect_after_startup_reconciliation() {
        let mut coord = StudioSnapshotCoordinator::new();
        let fp = SnapshotCollectFingerprint {
            live_session_count: 18,
            access_epoch: 1,
            task_revision: 1,
            telemetry_revision: 1,
        };
        coord.record_full_collect(
            1,
            SnapshotRefreshReason::StartupReconciliation,
            fp,
        );
        assert!(
            !coord.should_run_full_collect(
                SnapshotRefreshReason::Unspecified,
                fp,
            )
        );
    }

    #[test]
    fn allows_collect_when_fingerprint_changes() {
        let mut coord = StudioSnapshotCoordinator::new();
        let fp = SnapshotCollectFingerprint {
            live_session_count: 18,
            access_epoch: 1,
            task_revision: 1,
            telemetry_revision: 3,
        };
        coord.record_full_collect(
            1,
            SnapshotRefreshReason::StructuralAgentUpdate,
            fp,
        );
        assert!(coord.should_run_full_collect(
            SnapshotRefreshReason::PopoverStructuralBoundary,
            SnapshotCollectFingerprint {
                access_epoch: 2,
                ..fp
            }
        ));
        assert!(coord.should_run_full_collect(
            SnapshotRefreshReason::PopoverStructuralBoundary,
            SnapshotCollectFingerprint {
                task_revision: 2,
                ..fp
            }
        ));
        let fp2 = SnapshotCollectFingerprint {
            live_session_count: 19,
            access_epoch: 1,
            task_revision: 1,
            telemetry_revision: 3,
        };
        assert!(coord.should_run_full_collect(
            SnapshotRefreshReason::PopoverStructuralBoundary,
            fp2,
        ));
    }
}
