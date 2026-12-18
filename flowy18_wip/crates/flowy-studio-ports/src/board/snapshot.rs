//! Session group finalization and `BoardDataSource` snapshot projection
//! backed by `flowy_agent::AgentHandle` public APIs.

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    AcceptedMessage, AgentHandle, BoardSessionInput, BoardSnapshotInputs,
    ChatLine, ReceiptState, SessionSummary, SessionTurnUsageIndex, TurnStatus,
};

use super::activity::{AgentPersonaRole, project_agent_live_activity};
use super::analytics::{
    BoardKpiSummary, accumulate_kpi, compute_daily_7d_in_tz,
    compute_local_analytics_in_tz,
};
use super::branches::{
    branch_sort_rank, build_idle_branch, disambiguate_deliverable_names,
    is_redundant_preview, project_session_branches, receipt_progress_pct,
};
use super::calendar::{local_tz_offset_secs, normalize_epoch_ms, now_epoch_ms};
use super::{
    AgentContextStats, BranchPhase, ChildWorkDelegation, DeliverableFormat,
    SessionBoardGroup, SkillLabel, UNASSIGNED_QUEUE_SESSION_ID,
    WorkBoardSnapshot, WorkBranchSummary, WorkContractProgress,
    extract_agent_context_stats,
};
use crate::{
    clip_label, display_path, redact_trace_text, router_projection, short_id,
};

/// Abstraction for board data sources so future kernel snapshots can plug in
/// without altering `overview`.
pub trait BoardDataSource {
    fn build_board_snapshot(
        &self,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        default_space_label: &str,
        unassigned_queue_title: &str,
        generation: u64,
        localize: &dyn Fn(&str) -> String,
    ) -> WorkBoardSnapshot;

    /// Projects a single root session (plus its owned child Workers) using the
    /// same projection rules as [`Self::build_board_snapshot`] without loading
    /// unrelated conversations.
    fn build_session_board_group(
        &self,
        root_session_id: &str,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        default_space_label: &str,
        localize: &dyn Fn(&str) -> String,
    ) -> Option<SessionBoardGroup>;
}

/// Extracts and redacts the latest non-empty `ChatLine::Assistant` reply,
/// clipped cleanly to at most 480 characters for board Q&A / summary previews.
#[must_use]
fn extract_assistant_summary(lines: &[ChatLine]) -> Option<String> {
    lines.iter().rev().find_map(|line| match line {
        ChatLine::Assistant { text, .. } => {
            let stripped = flowy_agent::strip_markdown_inline(text);
            let trimmed = stripped.trim();
            if trimmed.is_empty() {
                return None;
            }
            let safe = redact_trace_text(trimmed);
            let collapsed: String =
                safe.split_whitespace().collect::<Vec<_>>().join(" ");
            if collapsed.is_empty() {
                return None;
            }
            if collapsed.chars().count() <= 480 {
                Some(collapsed)
            } else {
                Some(clip_label(&collapsed, 479))
            }
        }
        _ => None,
    })
}

/// Folds a Router conversation's `updated_at` with all owned child Workers'
/// `updated_at` timestamps so PR #497's 7-day local calendar buckets and day
/// drill-down include today's child-work activity on older Routers.
#[must_use]
pub(super) fn fold_group_updated_at(
    parent_updated_at: u64,
    child_works: &[flowy_agent::ChildWorkSummary],
) -> u64 {
    child_works
        .iter()
        .fold(normalize_epoch_ms(parent_updated_at), |acc, work| {
            acc.max(normalize_epoch_ms(work.updated_at))
        })
}

#[expect(
    clippy::too_many_arguments,
    reason = "pure snapshot assembly helper shared by BoardDataSource and unit tests"
)]
pub(super) fn finalize_session_group(
    summary: &SessionSummary,
    lines: &[ChatLine],
    mut all_branches: Vec<WorkBranchSummary>,
    child_works: &[flowy_agent::ChildWorkSummary],
    child_workers: Vec<ChildWorkDelegation>,
    is_busy: bool,
    session_contract: Option<WorkContractProgress>,
    raw_preview: Option<String>,
    default_space_label: &str,
) -> SessionBoardGroup {
    if !child_works.is_empty() {
        disambiguate_deliverable_names(&mut all_branches);
    }

    let mut branches = Vec::new();
    let mut workspace_changes = Vec::new();
    for branch in all_branches {
        if branch.is_workspace_change {
            workspace_changes.push(branch);
        } else {
            branches.push(branch);
        }
    }

    if branches.is_empty() {
        branches.push(build_idle_branch(summary, lines));
    }

    let has_blocker = branches.iter().any(|branch| branch.phase.is_blocker());
    let has_error = branches.iter().any(|branch| {
        matches!(
            branch.phase,
            BranchPhase::DeliveryFailed
                | BranchPhase::Queued {
                    state: ReceiptState::Dead | ReceiptState::Quarantined,
                    ..
                }
        )
    }) || child_workers.iter().any(|worker| worker.has_error);
    let has_delivered = branches
        .iter()
        .any(|branch| matches!(branch.phase, BranchPhase::Delivered { .. }));
    let is_running =
        is_busy || branches.iter().any(|branch| branch.phase.is_running());
    let is_active = has_blocker || is_running;

    let mut group_kpi = BoardKpiSummary::default();
    for branch in &branches {
        accumulate_kpi(&mut group_kpi, branch);
    }
    for change in &workspace_changes {
        accumulate_kpi(&mut group_kpi, change);
    }

    branches.sort_by_key(|branch| branch_sort_rank(&branch.phase));
    let total_branch_count = branches.len();
    let total_file_count = branches
        .iter()
        .filter(|b| {
            b.deliverable_path.is_some()
                || !matches!(b.phase, BranchPhase::Idle)
        })
        .count();

    let raw_title = if summary.title.trim().is_empty() {
        raw_preview.clone().unwrap_or_else(|| short_id(&summary.id))
    } else {
        summary.title.clone()
    };
    let title = redact_trace_text(&raw_title);
    let preview = raw_preview
        .map(|text| clip_label(&redact_trace_text(&text), 72))
        .filter(|text| !text.is_empty() && !is_redundant_preview(&title, text));
    let assistant_summary = extract_assistant_summary(lines);
    let workspace_name = summary
        .workspace_root
        .as_deref()
        .map(crate::workspaces::folder_basename);
    let workspace_display = summary
        .workspace_root
        .as_deref()
        .map_or_else(|| default_space_label.to_owned(), display_path);
    let latest_updated_at =
        fold_group_updated_at(summary.updated_at, child_works);
    let router_context_stats =
        extract_agent_context_stats(lines, session_contract.as_ref());
    let router_owned_branches: Vec<WorkBranchSummary> = branches
        .iter()
        .filter(|branch| {
            branch.owner_session_id.is_none()
                || branch.owner_session_id.as_deref()
                    == Some(summary.id.as_str())
        })
        .cloned()
        .collect();
    let router_activity = project_agent_live_activity(
        AgentPersonaRole::Lead,
        lines,
        is_running,
        has_blocker,
        has_error,
        session_contract.as_ref(),
        &router_owned_branches,
    );

    SessionBoardGroup {
        session_id: summary.id.clone(),
        title,
        workspace_name,
        workspace_display,
        updated_at: latest_updated_at,
        pinned: summary.pinned,
        archived: summary.archived,
        full_access: summary.effective_permission_mode.is_full_access(),
        preview,
        assistant_summary,
        branches,
        workspace_changes,
        child_workers,
        total_branch_count,
        total_file_count,
        session_contract,
        has_blocker,
        has_error,
        has_delivered,
        is_running,
        is_active,
        group_kpi,
        router_context_stats,
        router_activity,
        turn_usage_index: SessionTurnUsageIndex::default(),
    }
}

/// Groups all non-terminal visible receipts (`Queued`/`Running`/`Retrying`/
/// `Quarantined`/`Dead`) by optional session owner without re-reading disk.
fn group_visible_receipts(
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    dismissed_receipts: &HashSet<String>,
) -> HashMap<Option<String>, Vec<(AcceptedMessage, ReceiptState)>> {
    let mut receipts_by_session: HashMap<
        Option<String>,
        Vec<(AcceptedMessage, ReceiptState)>,
    > = HashMap::new();
    let mut seen_receipt_ids = HashSet::new();
    for (receipt, state) in visible_receipts {
        if matches!(state, ReceiptState::Completed | ReceiptState::Cancelled)
            || (*state != ReceiptState::Running
                && dismissed_receipts.contains(&receipt.id))
        {
            continue;
        }
        if seen_receipt_ids.insert(receipt.id.clone()) {
            let owner = receipt
                .target_session_id
                .clone()
                .or_else(|| receipt.session_hint.clone());
            receipts_by_session
                .entry(owner)
                .or_default()
                .push((receipt.clone(), *state));
        }
    }
    receipts_by_session
}

/// Shared single-session projection used by both full-board snapshots and
/// single-session context reports so both paths stay strictly identical.
fn project_session_group(
    entry: BoardSessionInput,
    inputs: &mut BoardSnapshotInputs,
    receipts_by_session: &mut HashMap<
        Option<String>,
        Vec<(AcceptedMessage, ReceiptState)>,
    >,
    default_space_label: &str,
    localize: &dyn Fn(&str) -> String,
) -> SessionBoardGroup {
    let summary = &entry.summary;
    let lines = &entry.lines;
    let child_works = &entry.child_works;
    let is_busy = inputs.busy_session_ids.contains(&summary.id)
        || child_works
            .iter()
            .any(|w| inputs.busy_session_ids.contains(&w.work_id));
    let delivery_failed = matches!(entry.status, TurnStatus::DeliveryFailed);
    let live_heartbeat = inputs
        .busy_session_ids
        .contains(&summary.id)
        .then_some(entry.heartbeat.as_ref())
        .flatten();
    let session_receipts = receipts_by_session
        .remove(&Some(summary.id.clone()))
        .unwrap_or_default();
    let session_contract = inputs
        .session_contracts
        .remove(&summary.id)
        .and_then(|status| WorkContractProgress::from_status(&status));

    let mut all_branches = project_session_branches(
        summary,
        lines,
        inputs.busy_session_ids.contains(&summary.id),
        delivery_failed,
        live_heartbeat,
        &session_receipts,
        &inputs.overridden_artifact_hashes,
        session_contract.clone(),
        localize,
        |work_id| inputs.work_contracts.get(work_id).cloned(),
    );

    let child_workers = if child_works.is_empty() {
        Vec::new()
    } else {
        let (child_branches, mut child_workers) =
            router_projection::project_router_children(
                summary,
                child_works,
                &inputs.overridden_artifact_hashes,
                localize,
                |wid| inputs.worker_lines.remove(wid).unwrap_or_default(),
                |wid| {
                    receipts_by_session
                        .remove(&Some(wid.to_owned()))
                        .unwrap_or_default()
                },
                |wid| {
                    inputs
                        .session_contracts
                        .get(wid)
                        .cloned()
                        .or_else(|| inputs.work_contracts.get(wid).cloned())
                },
            );
        for worker in &mut child_workers {
            worker.context_stats.latest_reported_context = inputs
                .worker_reported_contexts
                .get(&worker.session_id)
                .copied();
        }
        if !child_branches.is_empty() {
            all_branches.retain(|b| !matches!(b.phase, BranchPhase::Idle));
            all_branches.extend(child_branches);
        }
        child_workers
    };

    let mut group = finalize_session_group(
        summary,
        lines,
        all_branches,
        child_works,
        child_workers,
        is_busy,
        session_contract,
        entry.preview,
        default_space_label,
    );
    group.router_context_stats.latest_reported_context =
        entry.latest_reported_context;
    group.turn_usage_index = entry.turn_usage_index;
    let prev_has_error = group.has_error;
    let prev_has_blocker = group.has_blocker;
    if matches!(entry.status, TurnStatus::Error { .. }) {
        group.has_error = true;
    }
    let active_attns = inputs
        .session_attentions
        .get(&summary.id)
        .map_or(&[][..], Vec::as_slice);
    if active_attns.is_empty() {
        let has_pending_approval = group
            .branches
            .iter()
            .any(|b| matches!(b.phase, BranchPhase::NeedsApproval { .. }));
        if !has_pending_approval {
            group.has_blocker = false;
            group.is_active = group.is_running;
        }
    } else {
        group.has_blocker = true;
        group.is_active = true;
    }
    if group.has_error != prev_has_error
        || group.has_blocker != prev_has_blocker
    {
        let router_owned_branches: Vec<WorkBranchSummary> = group
            .branches
            .iter()
            .filter(|branch| {
                branch.owner_session_id.is_none()
                    || branch.owner_session_id.as_deref()
                        == Some(summary.id.as_str())
            })
            .cloned()
            .collect();
        group.router_activity = project_agent_live_activity(
            AgentPersonaRole::Lead,
            lines,
            group.is_running,
            group.has_blocker,
            group.has_error,
            group.session_contract.as_ref(),
            &router_owned_branches,
        );
    }
    group
}

/// Pure projection from a host-produced [`BoardSnapshotInputs`] value into a
/// [`WorkBoardSnapshot`] without touching [`AgentHandle`], runtime, or disk.
#[must_use]
pub fn project_board_snapshot(
    mut inputs: BoardSnapshotInputs,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    default_space_label: &str,
    unassigned_queue_title: &str,
    generation: u64,
    localize: &dyn Fn(&str) -> String,
) -> WorkBoardSnapshot {
    let sessions = std::mem::take(&mut inputs.sessions);
    let mut receipts_by_session =
        group_visible_receipts(visible_receipts, &inputs.dismissed_receipt_ids);

    let mut groups = Vec::with_capacity(sessions.len());
    for entry in sessions {
        groups.push(project_session_group(
            entry,
            &mut inputs,
            &mut receipts_by_session,
            default_space_label,
            localize,
        ));
    }
    let work_contracts = inputs.work_contracts;
    let session_attentions = inputs.session_attentions;

    // Surface all remaining unassigned or orphaned receipts (no session
    // owner, or owner session was deleted/not yet created) as one group so
    // nothing in AcceptanceQueue goes invisible on the board.
    let mut unassigned: Vec<(AcceptedMessage, ReceiptState)> =
        receipts_by_session.into_values().flatten().collect();
    unassigned.sort_by_key(|(r, _)| r.created_at_ms);
    if !unassigned.is_empty() {
        let mut branches: Vec<WorkBranchSummary> = unassigned
            .iter()
            .map(|(receipt, state)| {
                let work_progress = work_contracts
                    .get(&receipt.id)
                    .and_then(WorkContractProgress::from_status);
                let safe_text = redact_trace_text(&receipt.text);
                WorkBranchSummary {
                    id: format!("receipt-{}", receipt.id),
                    owner_session_id: None,
                    skill_label: SkillLabel::Key("board.skill_queue"),
                    phase: BranchPhase::Queued {
                        receipt_id: receipt.id.clone(),
                        state: *state,
                    },
                    deliverable_name: clip_label(&safe_text, 28),
                    deliverable_path: None,
                    format: DeliverableFormat::Other,
                    is_workspace_change: false,
                    progress_pct: receipt_progress_pct(*state),
                    detail: clip_label(&safe_text, 96),
                    work_progress,
                }
            })
            .collect();
        let has_blocker =
            branches.iter().any(|branch| branch.phase.is_blocker());
        let is_running =
            branches.iter().any(|branch| branch.phase.is_running());
        let is_active = has_blocker || is_running;
        let mut group_kpi = BoardKpiSummary::default();
        for branch in &branches {
            accumulate_kpi(&mut group_kpi, branch);
        }
        branches.sort_by_key(|branch| branch_sort_rank(&branch.phase));
        let total_branch_count = branches.len();
        let has_error = branches.iter().any(|b| {
            matches!(
                b.phase,
                BranchPhase::Queued {
                    state: ReceiptState::Dead | ReceiptState::Quarantined,
                    ..
                }
            )
        });
        let router_activity = project_agent_live_activity(
            AgentPersonaRole::Lead,
            &[],
            is_running,
            has_blocker,
            has_error,
            None,
            &branches,
        );
        groups.insert(
            0,
            SessionBoardGroup {
                session_id: UNASSIGNED_QUEUE_SESSION_ID.to_owned(),
                title: unassigned_queue_title.to_owned(),
                workspace_name: None,
                workspace_display: default_space_label.to_owned(),
                updated_at: unassigned
                    .iter()
                    .map(|(r, _)| normalize_epoch_ms(r.created_at_ms))
                    .max()
                    .unwrap_or(0),
                pinned: false,
                archived: false,
                full_access: false,
                preview: None,
                assistant_summary: None,
                branches,
                workspace_changes: Vec::new(),
                child_workers: Vec::new(),
                total_branch_count,
                total_file_count: total_branch_count,
                session_contract: None,
                has_blocker,
                has_error,
                has_delivered: false,
                is_running,
                is_active,
                group_kpi,
                router_context_stats: AgentContextStats::default(),
                router_activity,
                turn_usage_index: SessionTurnUsageIndex::default(),
            },
        );
    }

    // Priority sort: pinned first, then blockers, then running, then newest updated_at.
    groups.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.has_blocker.cmp(&a.has_blocker))
            .then_with(|| b.is_running.cmp(&a.is_running))
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });

    let generated_at_ms = now_epoch_ms();
    let tz_offset_secs = local_tz_offset_secs();
    let group_refs: Vec<&SessionBoardGroup> = groups.iter().collect();
    let kpi = BoardKpiSummary::from_groups_in_tz(
        &group_refs,
        generated_at_ms,
        tz_offset_secs,
    );
    let daily_7d =
        compute_daily_7d_in_tz(&group_refs, generated_at_ms, tz_offset_secs);
    let local_analytics =
        compute_local_analytics_in_tz(&groups, generated_at_ms, tz_offset_secs);

    WorkBoardSnapshot {
        kpi,
        sessions: groups,
        daily_7d,
        daily_history: local_analytics.daily_history,
        weekly_12w: local_analytics.weekly_12w,
        monthly_12m: local_analytics.monthly_12m,
        skill_usage: local_analytics.skill_usage,
        rhythm_24h: local_analytics.rhythm_24h,
        readonly_works: local_analytics.readonly_works,
        readwrite_works: local_analytics.readwrite_works,
        generated_at_ms,
        tz_offset_secs,
        generation,
        session_attentions,
    }
}

/// Pure single-session projection from a host-produced [`BoardSnapshotInputs`]
/// value without touching [`AgentHandle`], runtime, or disk.
#[must_use]
pub fn project_session_board_group_from_inputs(
    mut inputs: BoardSnapshotInputs,
    root_session_id: &str,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    default_space_label: &str,
    localize: &dyn Fn(&str) -> String,
) -> Option<SessionBoardGroup> {
    let entry = std::mem::take(&mut inputs.sessions)
        .into_iter()
        .find(|session| session.summary.id == root_session_id)?;
    let mut receipts_by_session =
        group_visible_receipts(visible_receipts, &inputs.dismissed_receipt_ids);
    Some(project_session_group(
        entry,
        &mut inputs,
        &mut receipts_by_session,
        default_space_label,
        localize,
    ))
}

impl BoardDataSource for BoardSnapshotInputs {
    fn build_board_snapshot(
        &self,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        default_space_label: &str,
        unassigned_queue_title: &str,
        generation: u64,
        localize: &dyn Fn(&str) -> String,
    ) -> WorkBoardSnapshot {
        project_board_snapshot(
            self.clone(),
            visible_receipts,
            default_space_label,
            unassigned_queue_title,
            generation,
            localize,
        )
    }

    fn build_session_board_group(
        &self,
        root_session_id: &str,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        default_space_label: &str,
        localize: &dyn Fn(&str) -> String,
    ) -> Option<SessionBoardGroup> {
        project_session_board_group_from_inputs(
            self.clone(),
            root_session_id,
            visible_receipts,
            default_space_label,
            localize,
        )
    }
}

impl BoardDataSource for AgentHandle {
    fn build_board_snapshot(
        &self,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        default_space_label: &str,
        unassigned_queue_title: &str,
        generation: u64,
        localize: &dyn Fn(&str) -> String,
    ) -> WorkBoardSnapshot {
        project_board_snapshot(
            self.board_snapshot_inputs(visible_receipts),
            visible_receipts,
            default_space_label,
            unassigned_queue_title,
            generation,
            localize,
        )
    }

    fn build_session_board_group(
        &self,
        root_session_id: &str,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        default_space_label: &str,
        localize: &dyn Fn(&str) -> String,
    ) -> Option<SessionBoardGroup> {
        project_session_board_group_from_inputs(
            self.session_board_snapshot_inputs(
                root_session_id,
                visible_receipts,
            ),
            root_session_id,
            visible_receipts,
            default_space_label,
            localize,
        )
    }
}
