//! Small, lock-bounded live progress snapshots for high-frequency UI refreshes.
//!
//! This intentionally does not read `Engine`, the acceptance journal, delivery
//! overrides, or the artifact store. It is an overlay for an already captured
//! `BoardSnapshotInputs`/`StudioReadSnapshot`, not a replacement for the full
//! authoritative snapshot used at structural boundaries.

use flowy_agent_core::{BranchHeartbeat, SessionRole};

use super::{AgentHandle, lock};
use crate::projection::TurnStatus;

/// Live fields that may change frequently while a session is running.
#[derive(Clone, Debug)]
pub struct LiveSessionProgress {
    pub id: String,
    pub role: SessionRole,
    pub root_session_id: Option<String>,
    pub title: String,
    pub updated_at: u64,
    pub status: TurnStatus,
    pub heartbeat: Option<BranchHeartbeat>,
}

/// One consistent, lightweight capture of the live-session map.
#[derive(Clone, Debug, Default)]
pub struct LiveSessionProgressSnapshot {
    pub sessions: Vec<LiveSessionProgress>,
}

impl AgentHandle {
    /// Captures only live progress fields under the live-state lock.
    ///
    /// Unlike `board_snapshot_inputs`, this does not acquire `Engine`, scan the
    /// acceptance journal, read delivery overrides, or snapshot artifacts. It
    /// is therefore suitable for the Studio's throttled progress-only path.
    #[must_use]
    pub fn live_session_progress_snapshot(
        &self,
    ) -> LiveSessionProgressSnapshot {
        let live = lock(&self.inner.state.live);
        let mut sessions = Vec::with_capacity(live.len());

        for (id, session) in live.iter() {
            sessions.push(LiveSessionProgress {
                id: id.clone(),
                role: session.role,
                root_session_id: session.root_session_id.clone(),
                title: session.title.clone(),
                updated_at: session.updated_at,
                status: session.status.clone(),
                heartbeat: session.heartbeat.clone(),
            });
        }
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        drop(live);

        LiveSessionProgressSnapshot { sessions }
    }
}
