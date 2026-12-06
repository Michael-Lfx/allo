//! Cached popover works snapshot aggregation, deduplication, and ordering.

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    AcceptedMessage, AgentHandle, AttentionItem, ChildWorkState,
    ChildWorkSummary, ReceiptState, SessionRole,
};
use flowy_i18n::I18n;

use super::{
    PopoverWorksSnapshot, is_work_attention, is_work_in_flight,
    receipt_priority_rank, work_priority_rank,
};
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

/// Resolves owner labels keyed by `receipt.id` for every receipt in `snapshot`,
/// querying `agent` at most once per call.
#[must_use]
pub fn resolve_receipt_owners(
    agent: &AgentHandle,
    snapshot: &PopoverWorksSnapshot,
    i18n: &I18n,
) -> HashMap<String, String> {
    let total = snapshot.current_receipts.len() + snapshot.other_receipts.len();
    if total == 0 {
        return HashMap::new();
    }
    let active_sid = agent.active_session_id();
    let sessions = agent.list_sessions();
    let titles: HashMap<&str, String> = sessions
        .iter()
        .map(|session| {
            (
                session.id.as_str(),
                crate::ports::redact_trace_text(&session.title),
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
            Some(hint) if Some(hint) == active_sid.as_deref() => {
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
    agent: &'a AgentHandle,
    all_attentions_map: &'a HashMap<String, Vec<AttentionItem>>,
    i18n: &'a I18n,
}

impl SnapshotBuilder<'_> {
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
                    self.all_attentions_map,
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
        session_id: &str,
        role: SessionRole,
        session_title: &str,
        updated_at: u64,
        seen_work_ids: &mut HashSet<String>,
        seen_card_entries: &mut HashSet<(String, Option<String>)>,
    ) -> Vec<ChildWorkSummary> {
        if role == SessionRole::Worker {
            return Vec::new();
        }
        let mut collected = Vec::new();
        if role == SessionRole::Router {
            for work in self.agent.child_works(session_id) {
                let keep = is_work_in_flight(work.state)
                    || (is_work_attention(work.state)
                        && has_active_work_attention(
                            self.all_attentions_map,
                            &work.root_session_id,
                            &work.work_id,
                        ));
                if keep {
                    seen_work_ids.insert(work.work_id.clone());
                    for expanded in self.expand_waiting_work_cards(work) {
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
        for self_card in self.session_self_waiting_cards(
            session_id,
            session_title.to_owned(),
            updated_at,
        ) {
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
        session_id: &str,
        title: String,
        updated_at: u64,
    ) -> Vec<ChildWorkSummary> {
        let own_cards: Vec<flowy_agent::PendingCard> = self
            .agent
            .root_pending_cards(session_id)
            .into_iter()
            .filter(|routed| {
                routed.owner_role != SessionRole::Worker
                    && routed.owner_session_id == session_id
            })
            .map(|routed| routed.card)
            .collect();
        if own_cards.is_empty() {
            return Vec::new();
        }
        let fallback_title = if title.trim().is_empty() {
            let fallback_key = if self.agent.active_session_id().as_deref()
                == Some(session_id)
            {
                "chat.bg_tasks_this_chat"
            } else {
                "chat.bg_tasks_other_chats"
            };
            self.agent
                .session_preview(session_id)
                .map(|p| crate::ports::redact_trace_text(&p))
                .filter(|p| !p.trim().is_empty())
                .unwrap_or_else(|| self.i18n.t(fallback_key))
        } else {
            title
        };
        let workspace_root = self.agent.session_bound_workspace(session_id);
        let origin = if workspace_root.is_some() {
            flowy_agent::SessionOrigin::Project { project_id: None }
        } else {
            flowy_agent::SessionOrigin::Home
        };
        own_cards
            .into_iter()
            .map(|card| {
                let cid = card.card_id().to_owned();
                let card_ts = match &card {
                    flowy_agent::PendingCard::Disambiguation {
                        created_at_ms,
                        ..
                    }
                    | flowy_agent::PendingCard::ToolApproval {
                        created_at_ms,
                        ..
                    } => *created_at_ms,
                };
                let card_title = attention_for_work_card(
                    self.all_attentions_map,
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
                    turn_status: flowy_agent::TurnStatus::WaitingForUser,
                    contract_revision: None,
                    heartbeat: None,
                    pending_cards: vec![card],
                    delivered_artifact_ids: Vec::new(),
                    verified_passed: false,
                    missing_items: Vec::new(),
                    objects: Vec::new(),
                    last_stop_handoff: None,
                    updated_at: updated_at.max(card_ts),
                }
            })
            .collect()
    }

    fn running_session_work_summary(
        &self,
        session_id: &str,
        title: String,
        updated_at: u64,
    ) -> ChildWorkSummary {
        let turn_status = self.agent.session_status(session_id);
        let state = match turn_status {
            flowy_agent::TurnStatus::Stopping => ChildWorkState::Stopping,
            flowy_agent::TurnStatus::WaitingForUser => {
                ChildWorkState::AwaitingApproval
            }
            _ => ChildWorkState::Running,
        };
        let workspace_root = self.agent.session_bound_workspace(session_id);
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
            heartbeat: self.agent.session_heartbeat(session_id),
            pending_cards: self.agent.session_pending_cards(session_id),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at,
        }
    }
}

impl PopoverWorksSnapshot {
    /// Collect deduplicated active/attention child works for the current
    /// conversation and other top-level conversations, folding any remaining
    /// active/in-flight legacy `Standard` sessions and non-Worker receipts
    /// directly into the unified task list until settled.
    #[must_use]
    pub fn build(
        agent: &AgentHandle,
        all_attentions_map: &HashMap<String, Vec<AttentionItem>>,
        running_ids: &[String],
        visible_receipts: &[(&AcceptedMessage, ReceiptState)],
        i18n: &I18n,
    ) -> Self {
        let builder = SnapshotBuilder {
            agent,
            all_attentions_map,
            i18n,
        };
        let active_id = agent.active_session_id();
        let sessions = agent.list_sessions();
        let titles: HashMap<&str, &str> = sessions
            .iter()
            .map(|s| (s.id.as_str(), s.title.as_str()))
            .collect();
        let updated_map: HashMap<&str, u64> = sessions
            .iter()
            .map(|s| (s.id.as_str(), s.updated_at))
            .collect();

        let mut seen_work_ids: HashSet<String> = HashSet::new();
        let mut seen_card_entries: HashSet<(String, Option<String>)> =
            HashSet::new();
        let mut current_works: Vec<ChildWorkSummary> = Vec::new();
        let mut other_works: Vec<(String, ChildWorkSummary)> = Vec::new();

        if let Some(active_sid) = active_id.as_deref() {
            let role = agent.session_role(active_sid);
            if role != SessionRole::Worker {
                let active_title =
                    titles.get(active_sid).copied().unwrap_or_default();
                let active_updated =
                    updated_map.get(active_sid).copied().unwrap_or(0);
                current_works.extend(builder.collect_session_popover_works(
                    active_sid,
                    role,
                    active_title,
                    active_updated,
                    &mut seen_work_ids,
                    &mut seen_card_entries,
                ));
            }
        }

        for s in &sessions {
            if s.archived || active_id.as_deref() == Some(s.id.as_str()) {
                continue;
            }
            let role = agent.session_role(&s.id);
            if role == SessionRole::Worker {
                continue;
            }
            let parent_title = if s.title.trim().is_empty() {
                i18n.t("chat.bg_tasks_other_chats")
            } else {
                crate::ports::redact_trace_text(&s.title)
            };
            let works = builder.collect_session_popover_works(
                &s.id,
                role,
                &parent_title,
                s.updated_at,
                &mut seen_work_ids,
                &mut seen_card_entries,
            );
            other_works.extend(
                works.into_iter().map(|work| (parent_title.clone(), work)),
            );
        }

        let known_session_ids: HashSet<&str> =
            sessions.iter().map(|s| s.id.as_str()).collect();
        for sid in running_ids {
            if seen_work_ids.contains(sid)
                || agent.session_role(sid) == SessionRole::Worker
            {
                continue;
            }
            let title = titles
                .get(sid.as_str())
                .copied()
                .filter(|t| !t.trim().is_empty())
                .map(crate::ports::redact_trace_text)
                .or_else(|| {
                    agent
                        .session_preview(sid)
                        .map(|t| crate::ports::redact_trace_text(&t))
                })
                .unwrap_or_else(|| i18n.t("chat.bg_tasks_other_chats"));
            let updated_at =
                updated_map.get(sid.as_str()).copied().unwrap_or(0);
            let work = builder.running_session_work_summary(
                sid,
                title.clone(),
                updated_at,
            );
            seen_work_ids.insert(sid.clone());
            if active_id.as_deref() == Some(sid.as_str()) {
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
                        seen_work_ids.contains(sid)
                            && agent.session_role(sid) == SessionRole::Worker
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
                    if known_session_ids.contains(sid) {
                        Some(agent.root_session_id(sid))
                    } else if agent.session_role(sid) == SessionRole::Worker {
                        let root = agent.root_session_id(sid);
                        (root != sid).then_some(root)
                    } else {
                        None
                    }
                });

            if active_id.is_some()
                && explicit_root.as_deref() == active_id.as_deref()
            {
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
