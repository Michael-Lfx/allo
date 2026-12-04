//! Session group finalization and `BoardDataSource` snapshot projection
//! backed by `flowy_agent::AgentHandle` public APIs.

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    AcceptedMessage, AgentHandle, ChatLine, ReceiptState, SessionSummary,
    SessionTurnUsageIndex, TurnStatus,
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
use crate::ports::{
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

impl BoardDataSource for AgentHandle {
    fn build_board_snapshot(
        &self,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        default_space_label: &str,
        unassigned_queue_title: &str,
        generation: u64,
        localize: &dyn Fn(&str) -> String,
    ) -> WorkBoardSnapshot {
        let sessions = self.list_sessions();
        let session_attentions = self.session_attention_map();
        let busy_ids: HashSet<String> =
            self.busy_session_ids().into_iter().collect();
        let overridden_hashes = self.overridden_artifact_hashes();
        let (mut session_contracts, work_contracts) =
            self.board_work_contracts(visible_receipts);

        // Group all non-terminal visible receipts (`Queued`/`Running`/`Retrying`/
        // `Quarantined`/`Dead`) by optional session owner without re-reading disk.
        let mut receipts_by_session: HashMap<
            Option<String>,
            Vec<(AcceptedMessage, ReceiptState)>,
        > = HashMap::new();
        let mut seen_receipt_ids = HashSet::new();
        let dismissed_receipts = self.dismissed_receipt_ids();
        for (receipt, state) in visible_receipts {
            if matches!(
                state,
                ReceiptState::Completed | ReceiptState::Cancelled
            ) || (*state != ReceiptState::Running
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

        let mut groups = Vec::with_capacity(sessions.len());

        for summary in &sessions {
            let lines = self.session_lines(&summary.id);
            let is_router = self.session_role(&summary.id)
                == flowy_agent::SessionRole::Router;
            let child_works = if is_router {
                self.child_works(&summary.id)
            } else {
                Vec::new()
            };
            let is_busy = busy_ids.contains(&summary.id)
                || child_works.iter().any(|w| busy_ids.contains(&w.work_id));
            let status = self.session_status(&summary.id);
            let delivery_failed = matches!(status, TurnStatus::DeliveryFailed);
            let live_heartbeat = busy_ids
                .contains(&summary.id)
                .then(|| self.session_heartbeat(&summary.id))
                .flatten();
            let session_receipts = receipts_by_session
                .remove(&Some(summary.id.clone()))
                .unwrap_or_default();
            let session_contract = session_contracts
                .remove(&summary.id)
                .and_then(|status| WorkContractProgress::from_status(&status));

            let mut all_branches = project_session_branches(
                summary,
                &lines,
                busy_ids.contains(&summary.id),
                delivery_failed,
                live_heartbeat.as_ref(),
                &session_receipts,
                &overridden_hashes,
                session_contract.clone(),
                localize,
                |work_id| work_contracts.get(work_id).cloned(),
            );

            let child_workers = if child_works.is_empty() {
                Vec::new()
            } else {
                let (child_branches, mut child_workers) =
                    router_projection::project_router_children(
                        summary,
                        &child_works,
                        &overridden_hashes,
                        localize,
                        |wid| self.session_lines(wid),
                        |wid| {
                            receipts_by_session
                                .remove(&Some(wid.to_owned()))
                                .unwrap_or_default()
                        },
                        |wid| {
                            session_contracts
                                .get(wid)
                                .cloned()
                                .or_else(|| work_contracts.get(wid).cloned())
                                .or_else(|| self.session_work_status(wid))
                        },
                    );
                for worker in &mut child_workers {
                    worker.context_stats.latest_reported_context =
                        self.latest_reported_context_usage(&worker.session_id);
                }
                if !child_branches.is_empty() {
                    all_branches
                        .retain(|b| !matches!(b.phase, BranchPhase::Idle));
                    all_branches.extend(child_branches);
                }
                child_workers
            };

            let raw_preview = self.session_preview(&summary.id);
            let mut group = finalize_session_group(
                summary,
                &lines,
                all_branches,
                &child_works,
                child_workers,
                is_busy,
                session_contract,
                raw_preview,
                default_space_label,
            );
            group.router_context_stats.latest_reported_context =
                self.latest_reported_context_usage(&summary.id);
            group.turn_usage_index = self.session_turn_usage_index(&summary.id);
            let prev_has_error = group.has_error;
            let prev_has_blocker = group.has_blocker;
            if matches!(status, TurnStatus::Error { .. }) {
                group.has_error = true;
            }
            let active_attns = session_attentions
                .get(&summary.id)
                .map_or(&[][..], Vec::as_slice);
            if active_attns.is_empty() {
                let has_pending_approval = group.branches.iter().any(|b| {
                    matches!(b.phase, BranchPhase::NeedsApproval { .. })
                });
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
                    &lines,
                    group.is_running,
                    group.has_blocker,
                    group.has_error,
                    group.session_contract.as_ref(),
                    &router_owned_branches,
                );
            }
            groups.push(group);
        }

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
        let daily_7d = compute_daily_7d_in_tz(
            &group_refs,
            generated_at_ms,
            tz_offset_secs,
        );
        let local_analytics = compute_local_analytics_in_tz(
            &groups,
            generated_at_ms,
            tz_offset_secs,
        );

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
}
