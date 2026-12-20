//! Cached popover works snapshot aggregation, deduplication, and ordering.

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    AcceptedMessage, AttentionItem, ChildWorkState, ChildWorkSummary,
    ReceiptState, SessionRole, TurnStatus,
};
use flowy_i18n::I18n;

use super::{
    PopoverWorksSnapshot, is_work_attention, is_work_in_flight,
    receipt_priority_rank, work_priority_rank,
};
use crate::board_projection::{StudioReadSnapshot, StudioSessionSnapshot};
use crate::panel::StudioSurface;

/// Looks up the first active attention item matching `(root_session_id, owner_session_id)`.
#[must_use]
pub fn attention_for_work<'a>(
    all_attentions_map: &'a HashMap<String, Vec<AttentionItem>>,
    root_session_id: &str,
    owner_session_id: &str,
) -> Option<&'a AttentionItem> {
    attention_for_work_card(
        all_attentions_map,
        root_session_id,
        owner_session_id,
        None,
    )
}

/// Looks up an active attention item matching `(root_session_id, owner_session_id)`
/// and optional `card_id`, falling back to any active attention owned by
/// `owner_session_id`.
#[must_use]
pub fn attention_for_work_card<'a>(
    all_attentions_map: &'a HashMap<String, Vec<AttentionItem>>,
    root_session_id: &str,
    owner_session_id: &str,
    card_id: Option<&str>,
) -> Option<&'a AttentionItem> {
    let items = all_attentions_map.get(root_session_id)?;
    if let Some(cid) = card_id
        && let Some(matched) = items.iter().find(|item| {
            item.owner_session_id == owner_session_id
                && item.card_id.as_deref() == Some(cid)
        })
    {
        return Some(matched);
    }
    items
        .iter()
        .find(|item| item.owner_session_id == owner_session_id)
}

/// Returns whether `(root_session_id, owner_session_id)` has an active attention item.
#[must_use]
pub fn has_active_work_attention(
    all_attentions_map: &HashMap<String, Vec<AttentionItem>>,
    root_session_id: &str,
    owner_session_id: &str,
) -> bool {
    attention_for_work(all_attentions_map, root_session_id, owner_session_id)
        .is_some()
}

/// Produces disambiguated accessible labels for a sequence of `(action, title)` pairs.
#[must_use]
pub fn disambiguated_action_labels(
    i18n: &I18n,
    items: &[(&str, &str)],
) -> Vec<String> {
    let mut totals: HashMap<&str, usize> = HashMap::new();
    for (_, title) in items {
        *totals.entry(*title).or_insert(0) += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    items
        .iter()
        .map(|(action, title)| {
            let total = totals.get(*title).copied().unwrap_or(1);
            if total > 1 {
                let idx = seen.entry(*title).or_insert(0);
                *idx += 1;
                i18n.tf(
                    "a11y.task_action_numbered",
                    &[
                        ("action", *action),
                        ("title", *title),
                        ("index", &idx.to_string()),
                    ],
                )
            } else {
                i18n.tf(
                    "a11y.task_action_titled",
                    &[("action", *action), ("title", *title)],
                )
            }
        })
        .collect()
}

/// Sanitizes and redacts a user-facing task title, falling back to `fallback_key`
/// when empty or when only an internal `w-` / `rcpt-` identifier is present.
#[must_use]
pub fn clean_public_task_title(
    i18n: &I18n,
    raw: &str,
    fallback_key: &'static str,
) -> String {
    let trimmed = raw.trim();
    let cleaned = flowy_agent::sanitize_user_facing_text(trimmed);
    let safe = crate::ports::redact_trace_text(cleaned.trim());
    let final_title = safe.trim();
    if final_title.is_empty()
        || final_title.starts_with("w-")
        || final_title.starts_with("rcpt-")
    {
        i18n.t(fallback_key)
    } else {
        final_title.to_owned()
    }
}

/// Resolves owner labels keyed by `receipt.id` for every receipt in `snapshot`
/// purely from a cached [`StudioReadSnapshot`] (zero locks, zero host queries).
#[must_use]
pub fn resolve_receipt_owners_from_read_snapshot(
    read_snapshot: &StudioReadSnapshot,
    snapshot: &PopoverWorksSnapshot,
    i18n: &I18n,
) -> HashMap<String, String> {
    let total = snapshot.current_receipts.len() + snapshot.other_receipts.len();
    if total == 0 {
        return HashMap::new();
    }
    let active_sid = read_snapshot.active_session_id.as_deref();
    let titles: HashMap<&str, String> = read_snapshot
        .sessions
        .iter()
        .map(|session| {
            (
                session.summary.id.as_str(),
                crate::ports::redact_trace_text(&session.summary.title),
            )
        })
        .collect();
    let mut owners = HashMap::with_capacity(total);
    for (receipt, _) in snapshot
        .current_receipts
        .iter()
        .chain(snapshot.other_receipts.iter())
    {
        let label = match receipt.session_hint.as_deref() {
            None => i18n.t("chat.pending_unassigned"),
            Some(hint) if Some(hint) == active_sid => {
                i18n.t("chat.pending_here")
            }
            Some(hint) => titles
                .get(hint)
                .filter(|title| !title.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| i18n.t("chat.bg_tasks_other_chats")),
        };
        owners.insert(receipt.id.clone(), label);
    }
    owners
}

struct SnapshotBuilder<'a> {
    read_snapshot: &'a StudioReadSnapshot,
    i18n: &'a I18n,
}

impl SnapshotBuilder<'_> {
    const fn all_attentions(&self) -> &HashMap<String, Vec<AttentionItem>> {
        &self.read_snapshot.session_attentions
    }

    fn expand_waiting_work_cards(
        &self,
        mut work: ChildWorkSummary,
    ) -> Vec<ChildWorkSummary> {
        if work.state != ChildWorkState::AwaitingApproval
            || work.pending_cards.len() <= 1
        {
            return vec![work];
        }
        let cards = std::mem::take(&mut work.pending_cards);
        cards
            .into_iter()
            .map(|card| {
                let cid = card.card_id().to_owned();
                let mut single = work.clone();
                single.title = attention_for_work_card(
                    self.all_attentions(),
                    &work.root_session_id,
                    &work.work_id,
                    Some(cid.as_str()),
                )
                .map(|item| item.title.clone())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| {
                    let summary =
                        flowy_agent::pending_card_summary_title(&card);
                    if summary.trim().is_empty() {
                        work.title.clone()
                    } else {
                        summary
                    }
                });
                single.pending_cards = vec![card];
                single
            })
            .collect()
    }

    fn collect_session_popover_works(
        &self,
        session: &StudioSessionSnapshot,
        session_title: &str,
        seen_work_ids: &mut HashSet<String>,
        seen_card_entries: &mut HashSet<(String, Option<String>)>,
    ) -> Vec<ChildWorkSummary> {
        if session.role == SessionRole::Worker {
            return Vec::new();
        }
        let mut collected = Vec::new();
        if session.role == SessionRole::Router {
            for work in &session.child_works {
                let keep = is_work_in_flight(work.state)
                    || (is_work_attention(work.state)
                        && has_active_work_attention(
                            self.all_attentions(),
                            &work.root_session_id,
                            &work.work_id,
                        ));
                if keep {
                    seen_work_ids.insert(work.work_id.clone());
                    for expanded in self.expand_waiting_work_cards(work.clone())
                    {
                        let cid = expanded
                            .pending_cards
                            .first()
                            .map(|c| c.card_id().to_owned());
                        if seen_card_entries
                            .insert((expanded.work_id.clone(), cid))
                        {
                            collected.push(expanded);
                        }
                    }
                }
            }
        }
        for self_card in
            self.session_self_waiting_cards(session, session_title.to_owned())
        {
            let cid = self_card
                .pending_cards
                .first()
                .map(|c| c.card_id().to_owned());
            seen_work_ids.insert(self_card.work_id.clone());
            if seen_card_entries.insert((self_card.work_id.clone(), cid)) {
                collected.push(self_card);
            }
        }
        collected
    }

    fn session_self_waiting_cards(
        &self,
        session: &StudioSessionSnapshot,
        title: String,
    ) -> Vec<ChildWorkSummary> {
        if session.own_pending_cards.is_empty() {
            return Vec::new();
        }
        let session_id = session.summary.id.as_str();
        let fallback_title = if title.trim().is_empty() {
            let fallback_key =
                if self.read_snapshot.active_session_id.as_deref()
                    == Some(session_id)
                {
                    "chat.bg_tasks_this_chat"
                } else {
                    "chat.bg_tasks_other_chats"
                };
            session
                .preview
                .as_deref()
                .map(crate::ports::redact_trace_text)
                .filter(|p| !p.trim().is_empty())
                .unwrap_or_else(|| self.i18n.t(fallback_key))
        } else {
            title
        };
        let workspace_root = session.summary.workspace_root.clone();
        let origin = if workspace_root.is_some() {
            flowy_agent::SessionOrigin::Project { project_id: None }
        } else {
            flowy_agent::SessionOrigin::Home
        };
        session
            .own_pending_cards
            .iter()
            .cloned()
            .map(|card| {
                let cid = card.card_id().to_owned();
                let card_ts = card.created_at_ms();
                let card_title = attention_for_work_card(
                    self.all_attentions(),
                    session_id,
                    session_id,
                    Some(cid.as_str()),
                )
                .map(|item| item.title.clone())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| {
                    let summary =
                        flowy_agent::pending_card_summary_title(&card);
                    if summary.trim().is_empty() {
                        fallback_title.clone()
                    } else {
                        summary
                    }
                });
                ChildWorkSummary {
                    work_id: session_id.to_owned(),
                    root_session_id: session_id.to_owned(),
                    title: card_title,
                    access_mode: flowy_agent::WorkAccessMode::ReadWrite,
                    origin: origin.clone(),
                    workspace_root: workspace_root.clone(),
                    state: ChildWorkState::AwaitingApproval,
                    turn_status: TurnStatus::WaitingForUser,
                    contract_revision: None,
                    heartbeat: None,
                    pending_cards: vec![card],
                    delivered_artifact_ids: Vec::new(),
                    verified_passed: false,
                    missing_items: Vec::new(),
                    objects: Vec::new(),
                    last_stop_handoff: None,
                    updated_at: session.summary.updated_at.max(card_ts),
                }
            })
            .collect()
    }

    fn running_session_work_summary(
        session_id: &str,
        entry: Option<&StudioSessionSnapshot>,
        title: String,
    ) -> ChildWorkSummary {
        let turn_status = entry.map_or(TurnStatus::Idle, |s| s.status.clone());
        let state = match turn_status {
            TurnStatus::Stopping => ChildWorkState::Stopping,
            TurnStatus::WaitingForUser => ChildWorkState::AwaitingApproval,
            _ => ChildWorkState::Running,
        };
        let workspace_root =
            entry.and_then(|s| s.summary.workspace_root.clone());
        let origin = if workspace_root.is_some() {
            flowy_agent::SessionOrigin::Project { project_id: None }
        } else {
            flowy_agent::SessionOrigin::Home
        };
        ChildWorkSummary {
            work_id: session_id.to_owned(),
            root_session_id: session_id.to_owned(),
            title,
            access_mode: flowy_agent::WorkAccessMode::ReadWrite,
            origin,
            workspace_root,
            state,
            turn_status,
            contract_revision: None,
            heartbeat: entry.and_then(|s| s.heartbeat.clone()),
            pending_cards: entry
                .map_or_default(|s| s.own_pending_cards.clone()),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at: entry.map_or(0, |s| s.summary.updated_at),
        }
    }
}

impl PopoverWorksSnapshot {
    /// Pure projection of deduplicated active/attention child works for the
    /// current conversation and other top-level conversations from one
    /// consistent [`StudioReadSnapshot`] (zero locks, zero `AgentHandle`).
    #[must_use]
    pub fn from_read_snapshot(
        read_snapshot: &StudioReadSnapshot,
        running_ids: &[String],
        visible_receipts: &[(&AcceptedMessage, ReceiptState)],
        i18n: &I18n,
    ) -> Self {
        let builder = SnapshotBuilder {
            read_snapshot,
            i18n,
        };
        let active_id = read_snapshot.active_session_id.as_deref();
        let by_id: HashMap<&str, &StudioSessionSnapshot> = read_snapshot
            .sessions
            .iter()
            .map(|s| (s.summary.id.as_str(), s))
            .collect();

        let mut seen_work_ids: HashSet<String> = HashSet::new();
        let mut seen_card_entries: HashSet<(String, Option<String>)> =
            HashSet::new();
        let mut current_works: Vec<ChildWorkSummary> = Vec::new();
        let mut other_works: Vec<(String, ChildWorkSummary)> = Vec::new();

        if let Some(active_sid) = active_id
            && let Some(active_entry) = by_id.get(active_sid).copied()
            && active_entry.role != SessionRole::Worker
        {
            current_works.extend(builder.collect_session_popover_works(
                active_entry,
                &active_entry.summary.title,
                &mut seen_work_ids,
                &mut seen_card_entries,
            ));
        }

        for entry in &read_snapshot.sessions {
            if entry.summary.archived
                || active_id == Some(entry.summary.id.as_str())
                || entry.role == SessionRole::Worker
            {
                continue;
            }
            let parent_title = if entry.summary.title.trim().is_empty() {
                i18n.t("chat.bg_tasks_other_chats")
            } else {
                crate::ports::redact_trace_text(&entry.summary.title)
            };
            let works = builder.collect_session_popover_works(
                entry,
                &parent_title,
                &mut seen_work_ids,
                &mut seen_card_entries,
            );
            other_works.extend(
                works.into_iter().map(|work| (parent_title.clone(), work)),
            );
        }

        let is_worker = |sid: &str| {
            read_snapshot.worker_root_ids.contains_key(sid)
                || by_id
                    .get(sid)
                    .is_some_and(|s| s.role == SessionRole::Worker)
        };

        for sid in running_ids {
            if seen_work_ids.contains(sid) || is_worker(sid) {
                continue;
            }
            let entry = by_id.get(sid.as_str()).copied();
            let title = entry
                .map(|s| s.summary.title.as_str())
                .filter(|t| !t.trim().is_empty())
                .map(crate::ports::redact_trace_text)
                .or_else(|| {
                    entry
                        .and_then(|s| s.preview.as_deref())
                        .map(crate::ports::redact_trace_text)
                })
                .unwrap_or_else(|| i18n.t("chat.bg_tasks_other_chats"));
            let work = SnapshotBuilder::running_session_work_summary(
                sid,
                entry,
                title.clone(),
            );
            seen_work_ids.insert(sid.clone());
            if active_id == Some(sid.as_str()) {
                current_works.push(work);
            } else {
                other_works.push((title, work));
            }
        }
        current_works.sort_by(|a, b| {
            (
                work_priority_rank(a.state),
                std::cmp::Reverse(a.updated_at),
                a.work_id.as_str(),
            )
                .cmp(&(
                    work_priority_rank(b.state),
                    std::cmp::Reverse(b.updated_at),
                    b.work_id.as_str(),
                ))
        });
        other_works.sort_by(|(_, a), (_, b)| {
            (
                work_priority_rank(a.state),
                std::cmp::Reverse(a.updated_at),
                a.work_id.as_str(),
            )
                .cmp(&(
                    work_priority_rank(b.state),
                    std::cmp::Reverse(b.updated_at),
                    b.work_id.as_str(),
                ))
        });

        let mut current_receipts: Vec<(AcceptedMessage, ReceiptState)> =
            Vec::new();
        let mut other_receipts: Vec<(AcceptedMessage, ReceiptState)> =
            Vec::new();
        for &(receipt, rstate) in visible_receipts {
            let bound_target = receipt
                .target_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let explicit_target = bound_target.or_else(|| {
                receipt
                    .session_hint
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
            let covered_by_work_or_session = bound_target
                .is_some_and(|sid| seen_work_ids.contains(sid))
                || (bound_target.is_none()
                    && explicit_target.is_some_and(|sid| {
                        seen_work_ids.contains(sid) && is_worker(sid)
                    }));
            if covered_by_work_or_session {
                continue;
            }

            let explicit_root: Option<String> = receipt
                .router_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    let sid = explicit_target?;
                    if by_id.contains_key(sid) {
                        Some(read_snapshot.root_session_id(sid).to_owned())
                    } else if let Some(root) =
                        read_snapshot.worker_root_ids.get(sid)
                    {
                        (root != sid).then(|| root.clone())
                    } else {
                        None
                    }
                });

            if active_id.is_some() && explicit_root.as_deref() == active_id {
                current_receipts.push((receipt.clone(), rstate));
            } else {
                other_receipts.push((receipt.clone(), rstate));
            }
        }
        current_receipts.sort_by(|(a, sa), (b, sb)| {
            (receipt_priority_rank(*sa), a.created_at_ms, a.id.as_str()).cmp(&(
                receipt_priority_rank(*sb),
                b.created_at_ms,
                b.id.as_str(),
            ))
        });
        other_receipts.sort_by(|(a, sa), (b, sb)| {
            (receipt_priority_rank(*sa), a.created_at_ms, a.id.as_str()).cmp(&(
                receipt_priority_rank(*sb),
                b.created_at_ms,
                b.id.as_str(),
            ))
        });

        Self {
            current_works,
            current_receipts,
            other_works,
            other_receipts,
        }
    }

    #[must_use]
    pub const fn show_anonymous_active_work(
        &self,
        surface: StudioSurface,
        is_busy_or_pending: bool,
    ) -> bool {
        !matches!(surface, StudioSurface::Chat)
            && self.total_count() == 0
            && is_busy_or_pending
    }

    /// Single source of truth for background work count across Chat pill, Home
    /// resume pill, and the `bg-tasks-panel` header badge.
    #[must_use]
    pub const fn total_count_with_anonymous(
        &self,
        show_anonymous_active: bool,
    ) -> usize {
        self.total_count() + if show_anonymous_active { 1 } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use flowy_agent::{
        AcceptedMessage, ChildWorkState, ChildWorkSummary, ReceiptState,
        SessionOrigin, SessionRole, SessionSummary, TurnStatus, WorkAccessMode,
    };
    use flowy_i18n::I18n;

    use super::*;
    use crate::board_projection::{StudioReadSnapshot, StudioSessionSnapshot};

    fn make_child_work(
        work_id: &str,
        root_session_id: &str,
        state: ChildWorkState,
        updated_at: u64,
    ) -> ChildWorkSummary {
        ChildWorkSummary {
            work_id: work_id.to_owned(),
            root_session_id: root_session_id.to_owned(),
            title: format!("Work {work_id}"),
            access_mode: WorkAccessMode::ReadOnly,
            origin: SessionOrigin::Home,
            workspace_root: None,
            state,
            turn_status: TurnStatus::Running,
            contract_revision: None,
            heartbeat: None,
            pending_cards: Vec::new(),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at,
        }
    }

    #[test]
    fn pure_popover_and_receipt_owners_project_from_read_snapshot_without_agent_handle()
     {
        let i18n = I18n::embedded("Flowy");
        let mut read_snapshot = StudioReadSnapshot {
            active_session_id: Some("router-1".to_owned()),
            sessions: vec![
                StudioSessionSnapshot {
                    summary: SessionSummary {
                        id: "router-1".to_owned(),
                        title: "Active Router".to_owned(),
                        updated_at: 2_000,
                        project_id: None,
                        workspace_root: None,
                        pinned: false,
                        archived: false,
                        permission_mode: flowy_agent::PermissionMode::Auto,
                        effective_permission_mode:
                            flowy_agent::PermissionMode::Auto,
                    },
                    role: SessionRole::Router,
                    status: TurnStatus::Idle,
                    heartbeat: None,
                    preview: Some("Latest active preview".to_owned()),
                    child_works: vec![make_child_work(
                        "worker-1",
                        "router-1",
                        ChildWorkState::Running,
                        2_100,
                    )],
                    own_pending_cards: Vec::new(),
                },
                StudioSessionSnapshot {
                    summary: SessionSummary {
                        id: "std-2".to_owned(),
                        title: "Other Chat".to_owned(),
                        updated_at: 1_500,
                        project_id: None,
                        workspace_root: None,
                        pinned: false,
                        archived: false,
                        permission_mode: flowy_agent::PermissionMode::Auto,
                        effective_permission_mode:
                            flowy_agent::PermissionMode::Auto,
                    },
                    role: SessionRole::Standard,
                    status: TurnStatus::Running,
                    heartbeat: None,
                    preview: Some("Other preview".to_owned()),
                    child_works: Vec::new(),
                    own_pending_cards: Vec::new(),
                },
            ],
            ..StudioReadSnapshot::default()
        };
        read_snapshot
            .worker_root_ids
            .insert("worker-1".to_owned(), "router-1".to_owned());
        read_snapshot.busy_session_ids.insert("worker-1".to_owned());
        read_snapshot.busy_session_ids.insert("std-2".to_owned());

        let rcpt_active: AcceptedMessage =
            serde_json::from_value(serde_json::json!({
                "id": "rcpt-active",
                "session_hint": "router-1",
                "text": "Queued for active",
                "created_at_ms": 3_000
            }))
            .expect("active receipt");
        let rcpt_other: AcceptedMessage =
            serde_json::from_value(serde_json::json!({
                "id": "rcpt-other",
                "session_hint": "std-2",
                "text": "Queued for other",
                "created_at_ms": 3_100
            }))
            .expect("other receipt");
        let rcpt_covered: AcceptedMessage =
            serde_json::from_value(serde_json::json!({
                "id": "rcpt-covered",
                "target_session_id": "worker-1",
                "text": "Already covered by running worker",
                "created_at_ms": 3_200
            }))
            .expect("covered receipt");

        let running_ids = vec!["worker-1".to_owned(), "std-2".to_owned()];
        let visible = vec![
            (&rcpt_active, ReceiptState::Queued),
            (&rcpt_other, ReceiptState::Queued),
            (&rcpt_covered, ReceiptState::Running),
        ];

        let pop = PopoverWorksSnapshot::from_read_snapshot(
            &read_snapshot,
            &running_ids,
            &visible,
            &i18n,
        );
        assert_eq!(pop.current_works.len(), 1);
        assert_eq!(pop.current_works[0].work_id, "worker-1");
        assert_eq!(pop.other_works.len(), 1);
        assert_eq!(pop.other_works[0].1.work_id, "std-2");
        assert_eq!(pop.current_receipts.len(), 1);
        assert_eq!(pop.current_receipts[0].0.id, "rcpt-active");
        assert_eq!(pop.other_receipts.len(), 1);
        assert_eq!(pop.other_receipts[0].0.id, "rcpt-other");

        let owners = resolve_receipt_owners_from_read_snapshot(
            &read_snapshot,
            &pop,
            &i18n,
        );
        assert_eq!(
            owners.get("rcpt-active").map(String::as_str),
            Some(i18n.t("chat.pending_here").as_str())
        );
        assert_eq!(
            owners.get("rcpt-other").map(String::as_str),
            Some("Other Chat")
        );

        // Read snapshot Dock helpers fold worker busy IDs to their root session.
        assert_eq!(
            read_snapshot.busy_root_and_session_ids(),
            vec![
                "router-1".to_owned(),
                "std-2".to_owned(),
                "worker-1".to_owned(),
            ]
        );
        assert_eq!(
            read_snapshot.chief_preview(),
            Some("Latest active preview")
        );
    }
}
