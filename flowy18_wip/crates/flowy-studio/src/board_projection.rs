//! Pure Visual Board snapshot projection, `BoardState` staleness
//! reconciliation, and TOCTOU-safe local file opening guard.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use flowy_agent::{
    AcceptedMessage, AgentHandle, AttentionItem, AttentionKind,
    AttentionTargetResolution, ReceiptState, SessionRole,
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

/// Output of one pure Progress Board snapshot rebuild from [`AgentHandle`].
#[derive(Clone, Debug)]
pub struct BoardSnapshotProjection {
    pub snapshot: WorkBoardSnapshot,
    pub all_attentions_map: Arc<HashMap<String, Vec<AttentionItem>>>,
    pub work_progress: Arc<BoardWorkProgressIndex>,
    pub observed_telemetry_revision: u64,
}

/// Projects the cached Progress Board snapshot and unified attention map from
/// [`AgentHandle`] outside `Render::render`.
#[must_use]
pub fn build_board_snapshot_projection(
    agent: &AgentHandle,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    i18n: &I18n,
    generation: u64,
) -> BoardSnapshotProjection {
    use crate::ports::BoardDataSource as _;
    let observed_telemetry_revision = agent.telemetry_revision();
    let default_label = i18n.t("studio.space_default_sub");
    let unassigned_title = i18n.t("chat.bg_tasks_title");
    let snapshot = agent.build_board_snapshot(
        visible_receipts,
        &default_label,
        &unassigned_title,
        generation,
        &|key| i18n.t(key),
    );
    let all_attentions_map = Arc::new(snapshot.session_attentions.clone());
    let work_progress =
        Arc::new(BoardWorkProgressIndex::from_snapshot(&snapshot));
    BoardSnapshotProjection {
        snapshot,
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

/// Resolves `(root_session_id, agent_id)` for opening the Context Usage Detail
/// modal from Chat or Board surfaces.
#[must_use]
pub fn resolve_context_modal_target(
    agent: &AgentHandle,
    session_id: &str,
    agent_id: String,
) -> (String, String) {
    let root_sid = agent.root_session_id(session_id);
    let target_agent = if agent_id.trim().is_empty() {
        ROUTER_AGENT_ID.to_owned()
    } else {
        agent_id
    };
    (root_sid, target_agent)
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
}
