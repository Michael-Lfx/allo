//! Pure Visual Board snapshot projection, `BoardState` staleness
//! reconciliation, and TOCTOU-safe local file opening guard.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::snapshot_coordinator::SnapshotRefreshReason;
use flowy_agent::{
    AcceptedMessage, AgentHandle, AttentionItem, AttentionKind,
    AttentionTargetResolution, BoardSnapshotInputs, BranchHeartbeat,
    ChildWorkSummary, PendingCard, ReceiptState, SessionRole, SessionSummary,
    TurnStatus,
};
use flowy_board::{BoardModal, BoardState, ROUTER_AGENT_ID};
use flowy_i18n::I18n;

use crate::panel::StudioSurface;
use crate::ports::{
    AgentPersonaRole, AttentionNavTarget, BranchPhase, StaleAttentionNotice,
    WorkBoardSnapshot, WorkContractProgress,
};

/// Resolves a local file path only when it satisfies the safe-extension
/// allowlist both before and after canonical regular-file resolution.
fn resolve_openable_local_file(path: &str) -> Option<PathBuf> {
    flowy_agent::can_open_with_default_app(path)
        .then(|| crate::ports::resolve_safe_local_file(path))
        .flatten()
        .filter(|canon| {
            canon
                .to_str()
                .is_some_and(flowy_agent::can_open_with_default_app)
        })
}

/// Validates and opens a local file in the OS default application.
///
/// Checks `can_open_with_default_app` both before and after canonical local
/// file resolution (closing TOCTOU symlink-to-executable swap windows).
pub fn open_safe_local_file(path: &str) -> Result<(), &'static str> {
    let safe_path =
        resolve_openable_local_file(path).ok_or("library.error.open")?;
    open::that(&safe_path).map_err(|_| "library.error.open")
}

/// Whether `path` is an existing safe local regular file allowed to launch in
/// the OS default application (blocks executables/scripts, UNC shares, device
/// namespaces, symlinks, and NTFS reparse points).
#[cfg(test)]
#[must_use]
pub fn can_open_file_externally(path: &str) -> bool {
    resolve_openable_local_file(path).is_some()
}

/// Pre-indexed [`WorkContractProgress`] lookup built once per board snapshot
/// rebuild so `WorkbenchDrawer` inspector renders avoid per-frame disk I/O.
#[derive(Clone, Debug, Default)]
pub struct BoardWorkProgressIndex {
    pub by_session: HashMap<String, WorkContractProgress>,
    pub by_receipt: HashMap<String, WorkContractProgress>,
}

impl BoardWorkProgressIndex {
    #[must_use]
    pub fn from_snapshot(snapshot: &WorkBoardSnapshot) -> Self {
        let mut by_session = HashMap::new();
        let mut by_receipt = HashMap::new();
        for group in &snapshot.sessions {
            if let Some(contract) = &group.session_contract {
                by_session.insert(group.session_id.clone(), contract.clone());
            }
            for branch in &group.branches {
                if let (
                    BranchPhase::Queued { receipt_id, .. },
                    Some(progress),
                ) = (&branch.phase, &branch.work_progress)
                {
                    by_receipt
                        .entry(receipt_id.clone())
                        .or_insert_with(|| progress.clone());
                }
            }
        }
        Self {
            by_session,
            by_receipt,
        }
    }
}

/// Lightweight per-session read model extracted from [`BoardSnapshotInputs`]
/// without retaining heavy `ChatLine` histories, shared by Popover and Dock.
#[derive(Clone, Debug)]
pub struct StudioSessionSnapshot {
    pub summary: SessionSummary,
    pub role: SessionRole,
    pub status: TurnStatus,
    pub heartbeat: Option<BranchHeartbeat>,
    pub preview: Option<String>,
    pub child_works: Vec<ChildWorkSummary>,
    pub own_pending_cards: Vec<PendingCard>,
}

/// Consistent read-only host snapshot for one Work Board / Popover refresh.
///
/// Dock, Popover, and attention views read the exact same instant without
/// acquiring per-getter locks during `Render::render`.
#[derive(Clone, Debug, Default)]
pub struct StudioReadSnapshot {
    pub active_session_id: Option<String>,
    /// Whether `sessions` / `child_works` / `session_attentions` were projected
    /// from an initialized online `Engine` rather than cold-boot live metadata.
    pub engine_ready: bool,
    pub sessions: Vec<StudioSessionSnapshot>,
    pub busy_session_ids: HashSet<String>,
    pub worker_root_ids: HashMap<String, String>,
    pub session_attentions: HashMap<String, Vec<AttentionItem>>,
}

impl StudioReadSnapshot {
    /// Extracts the lightweight read model from a freshly collected
    /// [`BoardSnapshotInputs`] before board projection consumes its lines.
    #[must_use]
    pub fn from_board_inputs(inputs: &BoardSnapshotInputs) -> Self {
        let sessions = inputs
            .sessions
            .iter()
            .map(|entry| StudioSessionSnapshot {
                summary: entry.summary.clone(),
                role: entry.role,
                status: entry.status.clone(),
                heartbeat: entry.heartbeat.clone(),
                preview: entry.preview.clone(),
                child_works: entry.child_works.clone(),
                own_pending_cards: entry.own_pending_cards.clone(),
            })
            .collect();
        Self {
            active_session_id: inputs.active_session_id.clone(),
            engine_ready: inputs.engine_ready,
            sessions,
            busy_session_ids: inputs.busy_session_ids.clone(),
            worker_root_ids: inputs.worker_root_ids.clone(),
            session_attentions: inputs.session_attentions.clone(),
        }
    }

    /// Resolves `session_id` to its owning root session ID when it is a known
    /// child Worker, or returns `session_id` unchanged otherwise.
    #[must_use]
    pub fn root_session_id<'a>(&'a self, session_id: &'a str) -> &'a str {
        self.worker_root_ids
            .get(session_id)
            .map_or(session_id, String::as_str)
    }

    /// Root session ids whose effective permission mode is full access.
    /// Missing runtime entries stay out of this set, so cold start is Auto.
    #[must_use]
    pub fn full_access_root_ids(&self) -> HashSet<String> {
        self.sessions
            .iter()
            .filter(|session| {
                session.summary.effective_permission_mode.is_full_access()
            })
            .map(|session| session.summary.id.clone())
            .collect()
    }

    /// Returns deduplicated, sorted busy session IDs folded with their owning
    /// root session IDs (used by Dock running indicators).
    #[must_use]
    pub fn busy_root_and_session_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .busy_session_ids
            .iter()
            .flat_map(|id| {
                let root = self.root_session_id(id);
                if root == id.as_str() {
                    vec![id.clone()]
                } else {
                    vec![id.clone(), root.to_owned()]
                }
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Returns top-level session summaries in canonical pinned/recency order.
    #[must_use]
    pub fn session_summaries(&self) -> Vec<SessionSummary> {
        self.sessions.iter().map(|s| s.summary.clone()).collect()
    }

    /// Preview of the newest non-archived top-level session for the Dock chief
    /// assistant card.
    #[must_use]
    pub fn chief_preview(&self) -> Option<&str> {
        self.sessions
            .iter()
            .find(|s| !s.summary.archived)
            .and_then(|s| s.preview.as_deref())
    }
}

/// Output of one pure Progress Board snapshot rebuild from [`AgentHandle`].
#[derive(Clone, Debug)]
pub struct BoardSnapshotProjection {
    pub snapshot: WorkBoardSnapshot,
    pub read_snapshot: StudioReadSnapshot,
    pub all_attentions_map: Arc<HashMap<String, Vec<AttentionItem>>>,
    pub work_progress: Arc<BoardWorkProgressIndex>,
    pub observed_telemetry_revision: u64,
}

/// Projects the cached Progress Board snapshot, unified read snapshot, and
/// attention map from [`AgentHandle`] outside `Render::render`.
#[must_use]
pub fn build_board_snapshot_projection(
    agent: &AgentHandle,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    i18n: &I18n,
    generation: u64,
    snapshot_reason: SnapshotRefreshReason,
) -> BoardSnapshotProjection {
    let started = Instant::now();
    let observed_telemetry_revision = agent.telemetry_revision();
    let default_label = i18n.t("studio.space_default_sub");
    let unassigned_title = i18n.t("chat.bg_tasks_title");
    let inputs = agent.board_snapshot_inputs_with_reason(
        visible_receipts,
        snapshot_reason.as_str(),
    );
    let read_snapshot = StudioReadSnapshot::from_board_inputs(&inputs);
    let snapshot = crate::ports::project_board_snapshot(
        inputs,
        visible_receipts,
        &default_label,
        &unassigned_title,
        generation,
        &|key| i18n.t(key),
    );
    let all_attentions_map = Arc::new(snapshot.session_attentions.clone());
    let work_progress =
        Arc::new(BoardWorkProgressIndex::from_snapshot(&snapshot));
    tracing::debug!(
        target: "flowy_studio::snapshot",
        generation,
        snapshot_reason = snapshot_reason.as_str(),
        sessions = snapshot.sessions.len(),
        attentions = all_attentions_map.len(),
        busy = read_snapshot.busy_session_ids.len(),
        telemetry_revision = observed_telemetry_revision,
        duration_ms = started.elapsed().as_millis(),
        "projected board and studio read snapshot"
    );
    BoardSnapshotProjection {
        snapshot,
        read_snapshot,
        all_attentions_map,
        work_progress,
        observed_telemetry_revision,
    }
}

/// Reconciles `BoardState` scope, selected agent, and active window-root modal
/// against a freshly rebuilt [`WorkBoardSnapshot`]. Returns `true` if `state`
/// was mutated.
pub fn reconcile_board_state_for_snapshot(
    state: &mut BoardState,
    snapshot: &WorkBoardSnapshot,
    surface: StudioSurface,
    agent: &AgentHandle,
) -> bool {
    let mut changed = false;
    let mut board_scope_vanished = false;
    let selected_sid = state.selected_session_id().map(str::to_owned);
    if let Some(selected_sid) = selected_sid {
        match snapshot
            .sessions
            .iter()
            .find(|group| group.session_id == selected_sid)
        {
            None => {
                let keep_modal = surface == StudioSurface::Chat;
                let saved_modal =
                    keep_modal.then(|| state.active_modal.take()).flatten();
                state.enter_global();
                state.active_modal = saved_modal;
                board_scope_vanished = true;
                changed = true;
            }
            Some(group) => {
                if state.selected_agent_id != ROUTER_AGENT_ID
                    && !group
                        .child_workers
                        .iter()
                        .any(|w| w.session_id == state.selected_agent_id)
                {
                    state.select_agent(ROUTER_AGENT_ID.to_owned());
                    changed = true;
                }
            }
        }
    }

    let modal_stale = match (surface, state.active_modal.as_ref()) {
        (_, None) => false,
        (StudioSurface::Board, Some(modal)) => {
            if board_scope_vanished {
                true
            } else if let Some(group) =
                state.selected_session_id().and_then(|sid| {
                    snapshot.sessions.iter().find(|g| g.session_id == sid)
                })
            {
                match modal {
                    BoardModal::AgentTrace {
                        agent_id,
                        session_id,
                        ..
                    } => {
                        if agent_id == ROUTER_AGENT_ID {
                            session_id != &group.session_id
                        } else {
                            !group
                                .child_workers
                                .iter()
                                .any(|w| w.session_id == *agent_id)
                        }
                    }
                    BoardModal::ContextDetail {
                        agent_id,
                        session_id,
                        ..
                    } => {
                        session_id != &group.session_id
                            || (agent_id != ROUTER_AGENT_ID
                                && !group
                                    .child_workers
                                    .iter()
                                    .any(|w| w.session_id == *agent_id))
                    }
                }
            } else {
                false
            }
        }
        (StudioSurface::Chat, Some(modal)) => match agent.active_session_id() {
            None => true,
            Some(active_sid) => {
                let root_sid = agent.root_session_id(&active_sid);
                let group_opt = snapshot
                    .sessions
                    .iter()
                    .find(|group| group.session_id == root_sid);
                match group_opt {
                    None => true,
                    Some(group) if group.archived => true,
                    Some(group) => match modal {
                        BoardModal::AgentTrace {
                            agent_id,
                            session_id,
                            ..
                        } => {
                            if agent_id == ROUTER_AGENT_ID {
                                session_id != &group.session_id
                            } else {
                                !group.child_workers.iter().any(|w| {
                                    w.session_id == *agent_id
                                        && w.session_id == *session_id
                                })
                            }
                        }
                        BoardModal::ContextDetail {
                            agent_id,
                            session_id,
                            ..
                        } => {
                            session_id != &group.session_id
                                || (agent_id != ROUTER_AGENT_ID
                                    && !group
                                        .child_workers
                                        .iter()
                                        .any(|w| w.session_id == *agent_id))
                        }
                    },
                }
            }
        },
        (StudioSurface::Home, _) => true,
    };
    if modal_stale {
        state.close_modal();
        changed = true;
    }
    changed
}

/// Resolves a child worker's display title under `root_session_id`, falling
/// back to the localized background-task label when absent.
#[must_use]
pub fn resolve_worker_title(
    agent: &AgentHandle,
    root_session_id: &str,
    worker_id: &str,
    i18n: &I18n,
) -> String {
    agent
        .child_works(root_session_id)
        .into_iter()
        .find(|work| work.work_id == worker_id)
        .map_or_else(|| i18n.t("chat.bg_task_fallback"), |work| work.title)
}

/// Resolves `(agent_id, agent_title, role)` when opening the window-root
/// `BoardModal::AgentTrace` modal for `session_id`.
#[must_use]
pub fn resolve_trace_modal_target(
    board_snapshot: &WorkBoardSnapshot,
    agent: &AgentHandle,
    session_id: &str,
    i18n: &I18n,
) -> (String, String, AgentPersonaRole) {
    if let Some(worker) = board_snapshot
        .sessions
        .iter()
        .flat_map(|group| group.child_workers.iter())
        .find(|worker| worker.session_id == session_id)
    {
        return (
            worker.session_id.clone(),
            worker.title.clone(),
            worker.live_activity.role,
        );
    }
    if agent.session_role(session_id) == SessionRole::Worker {
        let root_id = agent.root_session_id(session_id);
        let title = resolve_worker_title(agent, &root_id, session_id, i18n);
        return (session_id.to_owned(), title, AgentPersonaRole::Helper);
    }
    (
        ROUTER_AGENT_ID.to_owned(),
        i18n.t("board.lead_assistant_name"),
        AgentPersonaRole::Lead,
    )
}

/// Pure navigation plan computed before mutating `StudioPanel` focus/surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttentionOpenPlan {
    Missing,
    AlreadyResolved {
        root_session_id: String,
        notice: StaleAttentionNotice,
    },
    ActiveCard {
        root_session_id: String,
        card_id: String,
    },
    ActiveCardless {
        root_session_id: String,
        event_key: String,
    },
}

/// Resolves `AttentionNavTarget` against the kernel into a deterministic plan.
#[must_use]
pub fn plan_attention_open(
    agent: &AgentHandle,
    target: AttentionNavTarget,
) -> AttentionOpenPlan {
    match agent.lookup_attention_target(
        &target.root_session_id,
        target.owner_session_id.as_deref(),
        target.card_id.as_deref(),
        target.receipt_id.as_deref(),
        target.event_key.as_deref(),
    ) {
        AttentionTargetResolution::SessionMissing => AttentionOpenPlan::Missing,
        AttentionTargetResolution::AlreadyResolved {
            detail_key,
            detail,
            owner_session_id,
            owner_title,
        } => {
            let title = owner_title
                .or(target.fallback_title)
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(detail);
            AttentionOpenPlan::AlreadyResolved {
                root_session_id: target.root_session_id.clone(),
                notice: StaleAttentionNotice {
                    root_session_id: target.root_session_id,
                    owner_session_id,
                    title,
                    detail_key,
                },
            }
        }
        AttentionTargetResolution::Active(item) => {
            let item = *item;
            if item.kind == AttentionKind::PendingCard
                && let Some(card_id) = item.card_id
            {
                AttentionOpenPlan::ActiveCard {
                    root_session_id: item.root_session_id,
                    card_id,
                }
            } else {
                AttentionOpenPlan::ActiveCardless {
                    root_session_id: item.root_session_id,
                    event_key: item.event_key,
                }
            }
        }
    }
}

/// Collects canonical path keys of failed/needs-approval deliverables in the
/// active Progress Board session group for `WorkbenchDrawer`'s preview guard.
#[must_use]
pub fn collect_board_failed_paths(
    board_snapshot: &WorkBoardSnapshot,
    selected_session_id: Option<&str>,
) -> HashSet<String> {
    let Some(sid) = selected_session_id else {
        return HashSet::new();
    };
    let Some(group) =
        board_snapshot.sessions.iter().find(|g| g.session_id == sid)
    else {
        return HashSet::new();
    };
    let mut paths = HashSet::new();
    for branch in &group.branches {
        if let crate::ports::BranchPhase::NeedsApproval {
            artifact_path, ..
        } = &branch.phase
        {
            paths.insert(crate::ports::canonical_path_key(artifact_path));
            if let Some(p) = branch.deliverable_path.as_deref() {
                paths.insert(crate::ports::canonical_path_key(p));
            }
        }
    }
    paths
}

/// Resolves a child Worker's own pending confirmation card into an
/// [`AttentionNavTarget`] without falling back to unrelated pending cards.
#[must_use]
pub fn resolve_worker_pending_card_target(
    agent: &AgentHandle,
    root_session_id: &str,
    worker_id: &str,
    title: &str,
) -> Option<AttentionNavTarget> {
    let cid = agent
        .root_pending_cards(root_session_id)
        .into_iter()
        .find(|routed| routed.owner_session_id == worker_id)
        .map(|routed| routed.card.card_id().to_owned())?;
    Some(AttentionNavTarget {
        root_session_id: root_session_id.to_owned(),
        owner_session_id: Some(worker_id.to_owned()),
        card_id: Some(cid),
        receipt_id: None,
        event_key: None,
        fallback_title: Some(title.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_resets_vanished_session_scope_and_closes_stale_board_modal() {
        let store_root =
            crate::test_support::temp_test_path("board_projection_reconcile");
        let agent = AgentHandle::new(store_root.clone());
        let mut state = BoardState::default();
        state.enter_session("s-gone".to_owned());
        state.open_agent_trace(
            ROUTER_AGENT_ID.to_owned(),
            "s-gone".to_owned(),
            "Lead".to_owned(),
            AgentPersonaRole::Lead,
        );

        let empty = WorkBoardSnapshot::default();
        let changed = reconcile_board_state_for_snapshot(
            &mut state,
            &empty,
            StudioSurface::Board,
            &agent,
        );
        assert!(changed);
        assert_eq!(state.selected_session_id(), None);
        assert!(state.active_modal.is_none());

        let _ = std::fs::remove_dir_all(store_root);
    }

    #[test]
    fn chief_preview_skips_archived_sessions() {
        let read_snap = StudioReadSnapshot {
            active_session_id: Some("router-1".to_owned()),
            sessions: vec![
                StudioSessionSnapshot {
                    summary: SessionSummary {
                        id: "archived-0".to_owned(),
                        title: "Archived".to_owned(),
                        updated_at: 3_000,
                        project_id: None,
                        workspace_root: None,
                        pinned: false,
                        archived: true,
                        permission_mode: flowy_agent::PermissionMode::Auto,
                        effective_permission_mode:
                            flowy_agent::PermissionMode::Auto,
                    },
                    role: SessionRole::Standard,
                    status: TurnStatus::Idle,
                    heartbeat: None,
                    preview: Some("Should be skipped".to_owned()),
                    child_works: Vec::new(),
                    own_pending_cards: Vec::new(),
                },
                StudioSessionSnapshot {
                    summary: SessionSummary {
                        id: "router-1".to_owned(),
                        title: "Active Router".to_owned(),
                        updated_at: 2_000,
                        project_id: None,
                        workspace_root: None,
                        pinned: true,
                        archived: false,
                        permission_mode: flowy_agent::PermissionMode::Auto,
                        effective_permission_mode:
                            flowy_agent::PermissionMode::Auto,
                    },
                    role: SessionRole::Router,
                    status: TurnStatus::Idle,
                    heartbeat: None,
                    preview: Some("Chief summary line".to_owned()),
                    child_works: Vec::new(),
                    own_pending_cards: Vec::new(),
                },
            ],
            ..StudioReadSnapshot::default()
        };
        assert_eq!(read_snap.chief_preview(), Some("Chief summary line"));
    }
}
