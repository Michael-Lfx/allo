//! Event-driven cached Router active child-Works status pill, queued follow-up
//! badge, and two-section (`This conversation` / `Other conversations`)
//! background popover (PR-2B Q2 / Q5 / Q6).

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    AcceptedMessage, AttentionItem, ChildWorkSummary, ReceiptState, SessionRole,
};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, SharedString, div,
    prelude::*, px,
};

use crate::panel::{StudioPanel, StudioSurface};

/// Visual tone for the compact `bg-tasks-slot` and Home resume pills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgPillTone {
    Active,
    Attention,
}

/// Compact summary rendered in `chat.rs::bg_tasks_dock_slot` and `home.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgPillSummary {
    pub label: String,
    pub tone: BgPillTone,
    pub count: usize,
    pub detail: Option<String>,
}

/// Cached active-work snapshot for the two-section popover (deduplicated by `work_id` / `receipt_id`).
/// Remaining active legacy `Standard` sessions fold directly into `current_works` / `other_works`
/// and naturally exit once settled.
#[derive(Clone, Debug, Default)]
pub struct PopoverWorksSnapshot {
    pub current_works: Vec<ChildWorkSummary>,
    pub current_receipts: Vec<(AcceptedMessage, ReceiptState)>,
    pub other_works: Vec<(String, ChildWorkSummary)>,
    pub other_receipts: Vec<(AcceptedMessage, ReceiptState)>,
}

impl PopoverWorksSnapshot {
    #[must_use]
    pub const fn current_count(&self) -> usize {
        self.current_works.len() + self.current_receipts.len()
    }

    #[must_use]
    pub const fn other_count(&self) -> usize {
        self.other_works.len() + self.other_receipts.len()
    }

    #[must_use]
    pub const fn total_count(&self) -> usize {
        self.current_count() + self.other_count()
    }
}

fn is_work_in_flight(state: &str) -> bool {
    matches!(
        state,
        "awaiting_approval"
            | "running"
            | "verifying"
            | "retrying"
            | "queued"
            | "stopping"
    )
}

fn is_work_attention(state: &str) -> bool {
    matches!(
        state,
        "awaiting_approval" | "needs_verification" | "failed" | "partial"
    )
}

fn is_work_cancellable(state: &str) -> bool {
    matches!(
        state,
        "awaiting_approval" | "running" | "verifying" | "retrying" | "queued"
    )
}

/// Whether a unified background task row should expose a Stop / Cancel action.
///
/// Folded root sessions (`Standard` or self-waiting `Router`) parked in
/// `awaiting_approval` have no running turn to stop and are resolved via their
/// open/card action instead, while running root turns and child `Worker` rows
/// remain cancellable.
pub fn is_work_row_cancellable(work: &ChildWorkSummary) -> bool {
    is_work_cancellable(&work.state)
        && !(work.work_id == work.root_session_id
            && work.state == "awaiting_approval")
}

pub fn work_state_badge_key(state: &str) -> &'static str {
    match state {
        "awaiting_approval" => "board.state_needs_approval",
        "needs_verification" => "chat.status_needs_verification",
        "stopped" | "cancelled" => "chat.status_stopped",
        "failed" | "partial" => "chat.status_error",
        "retrying" => "board.receipt_retrying",
        "queued" => "chat.bg_work_queued",
        "stopping" => "chat.status_stopping",
        "verified" => "verify.card.passed",
        "delivered" => "chat.status_delivered",
        "completed" => "chat.status_completed",
        _ => "chat.bg_task_running",
    }
}

pub fn work_row_badge_key(work: &ChildWorkSummary) -> &'static str {
    if work.verified_passed
        && matches!(work.state.as_str(), "delivered" | "completed")
    {
        "verify.card.passed"
    } else {
        work_state_badge_key(&work.state)
    }
}

fn work_priority_rank(state: &str) -> u8 {
    match state {
        "awaiting_approval" => 0,
        "failed" | "partial" | "needs_verification" => 1,
        "running" | "verifying" | "retrying" => 2,
        "stopping" => 3,
        "queued" => 4,
        _ => 5,
    }
}

const fn receipt_priority_rank(state: ReceiptState) -> u8 {
    match state {
        ReceiptState::Running => 0,
        ReceiptState::Retrying => 1,
        ReceiptState::Dead | ReceiptState::Quarantined => 2,
        ReceiptState::Queued => 3,
        ReceiptState::Completed | ReceiptState::Cancelled => 4,
    }
}

impl StudioPanel {
    /// Rebuilds the cached popover/pill snapshot from `AgentHandle`.
    /// Called strictly on structural updates, surface changes, or throttled
    /// background-worker updates — never inside `Render::render`.
    pub(crate) fn refresh_popover_works(&mut self) {
        self.all_attentions_map = self.agent.session_attention_map();
        self.refresh_popover_snapshot();
    }

    pub(crate) fn refresh_popover_snapshot(&mut self) {
        self.popover_works = self.collect_popover_works();
        self.last_popover_works_refresh = Some(std::time::Instant::now());
    }

    fn attention_for_work(
        &self,
        root_session_id: &str,
        owner_session_id: &str,
    ) -> Option<&AttentionItem> {
        self.attention_for_work_card(root_session_id, owner_session_id, None)
    }

    fn attention_for_work_card(
        &self,
        root_session_id: &str,
        owner_session_id: &str,
        card_id: Option<&str>,
    ) -> Option<&AttentionItem> {
        let items = self.all_attentions_map.get(root_session_id)?;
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

    fn has_active_work_attention(
        &self,
        root_session_id: &str,
        owner_session_id: &str,
    ) -> bool {
        self.attention_for_work(root_session_id, owner_session_id)
            .is_some()
    }

    fn expand_waiting_work_cards(
        &self,
        mut work: ChildWorkSummary,
    ) -> Vec<ChildWorkSummary> {
        if work.state != "awaiting_approval" || work.pending_cards.len() <= 1 {
            return vec![work];
        }
        let cards = std::mem::take(&mut work.pending_cards);
        cards
            .into_iter()
            .map(|card| {
                let cid = card.card_id().to_owned();
                let mut single = work.clone();
                single.title = self
                    .attention_for_work_card(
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

    /// Collect deduplicated active/attention child works for the current
    /// conversation and other top-level conversations, folding any remaining
    /// active/in-flight legacy `Standard` sessions and non-Worker receipts
    /// directly into the unified task list until settled.
    pub(crate) fn collect_popover_works(&self) -> PopoverWorksSnapshot {
        let active_id = self.agent.active_session_id();
        let active_role =
            active_id.as_deref().map(|sid| self.agent.session_role(sid));
        let sessions = self.agent.list_sessions();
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
            if active_role == Some(SessionRole::Router) {
                for work in self.agent.child_works(active_sid) {
                    let keep = is_work_in_flight(&work.state)
                        || (is_work_attention(&work.state)
                            && self.has_active_work_attention(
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
                                current_works.push(expanded);
                            }
                        }
                    }
                }
            }
            if active_role != Some(SessionRole::Worker) {
                for self_card in self.session_self_waiting_cards(
                    active_sid,
                    titles
                        .get(active_sid)
                        .copied()
                        .unwrap_or_default()
                        .to_owned(),
                    updated_map.get(active_sid).copied().unwrap_or(0),
                ) {
                    let cid = self_card
                        .pending_cards
                        .first()
                        .map(|c| c.card_id().to_owned());
                    seen_work_ids.insert(self_card.work_id.clone());
                    if seen_card_entries
                        .insert((self_card.work_id.clone(), cid))
                    {
                        current_works.push(self_card);
                    }
                }
            }
        }

        for s in &sessions {
            if s.archived || active_id.as_deref() == Some(s.id.as_str()) {
                continue;
            }
            let role = self.agent.session_role(&s.id);
            if role == SessionRole::Worker {
                continue;
            }
            let parent_title = if s.title.trim().is_empty() {
                self.t("chat.bg_tasks_other_chats")
            } else {
                crate::ports::redact_trace_text(&s.title)
            };
            if role == SessionRole::Router {
                for work in self.agent.child_works(&s.id) {
                    let keep = is_work_in_flight(&work.state)
                        || (is_work_attention(&work.state)
                            && self.has_active_work_attention(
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
                                other_works
                                    .push((parent_title.clone(), expanded));
                            }
                        }
                    }
                }
            }
            for self_card in self.session_self_waiting_cards(
                &s.id,
                parent_title.clone(),
                s.updated_at,
            ) {
                let cid = self_card
                    .pending_cards
                    .first()
                    .map(|c| c.card_id().to_owned());
                seen_work_ids.insert(self_card.work_id.clone());
                if seen_card_entries.insert((self_card.work_id.clone(), cid)) {
                    other_works.push((parent_title.clone(), self_card));
                }
            }
        }

        let known_session_ids: HashSet<&str> =
            sessions.iter().map(|s| s.id.as_str()).collect();
        let running_ids = self.background_running_session_ids();
        for sid in &running_ids {
            if seen_work_ids.contains(sid)
                || self.agent.session_role(sid) == SessionRole::Worker
            {
                continue;
            }
            let title = titles
                .get(sid.as_str())
                .copied()
                .filter(|t| !t.trim().is_empty())
                .map(crate::ports::redact_trace_text)
                .or_else(|| {
                    self.agent
                        .session_preview(sid)
                        .map(|t| crate::ports::redact_trace_text(&t))
                })
                .unwrap_or_else(|| self.t("chat.bg_tasks_other_chats"));
            let updated_at =
                updated_map.get(sid.as_str()).copied().unwrap_or(0);
            let work = self.running_session_work_summary(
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
                work_priority_rank(&a.state),
                std::cmp::Reverse(a.updated_at),
                a.work_id.as_str(),
            )
                .cmp(&(
                    work_priority_rank(&b.state),
                    std::cmp::Reverse(b.updated_at),
                    b.work_id.as_str(),
                ))
        });
        other_works.sort_by(|(_, a), (_, b)| {
            (
                work_priority_rank(&a.state),
                std::cmp::Reverse(a.updated_at),
                a.work_id.as_str(),
            )
                .cmp(&(
                    work_priority_rank(&b.state),
                    std::cmp::Reverse(b.updated_at),
                    b.work_id.as_str(),
                ))
        });

        let mut current_receipts: Vec<(AcceptedMessage, ReceiptState)> =
            Vec::new();
        let mut other_receipts: Vec<(AcceptedMessage, ReceiptState)> =
            Vec::new();
        for (receipt, rstate) in self.popover_visible_receipts(&running_ids) {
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
                            && self.agent.session_role(sid)
                                == SessionRole::Worker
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
                        Some(self.agent.root_session_id(sid))
                    } else if self.agent.session_role(sid)
                        == SessionRole::Worker
                    {
                        let root = self.agent.root_session_id(sid);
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

        PopoverWorksSnapshot {
            current_works,
            current_receipts,
            other_works,
            other_receipts,
        }
    }

    pub(crate) fn disambiguated_action_labels(
        &self,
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
                    self.tf(
                        "a11y.task_action_numbered",
                        &[
                            ("action", *action),
                            ("title", *title),
                            ("index", &idx.to_string()),
                        ],
                    )
                } else {
                    self.tf(
                        "a11y.task_action_titled",
                        &[("action", *action), ("title", *title)],
                    )
                }
            })
            .collect()
    }

    fn clean_public_task_title(
        &self,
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
            self.t(fallback_key)
        } else {
            final_title.to_owned()
        }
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
                .unwrap_or_else(|| self.t(fallback_key))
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
                let card_title = self
                    .attention_for_work_card(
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
                    state: "awaiting_approval".to_owned(),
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
            flowy_agent::TurnStatus::Stopping => "stopping",
            flowy_agent::TurnStatus::WaitingForUser => "awaiting_approval",
            _ => "running",
        }
        .to_owned();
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

    #[must_use]
    pub(crate) fn show_anonymous_active_work(&self) -> bool {
        self.surface != StudioSurface::Chat
            && self.popover_works.total_count() == 0
            && (self.status.is_busy() || self.submission_pending)
    }

    /// Single source of truth for background work count across Chat pill, Home
    /// resume pill, and the `bg-tasks-panel` header badge.
    #[must_use]
    pub(crate) fn popover_total_count(&self) -> usize {
        self.popover_works.total_count()
            + usize::from(self.show_anonymous_active_work())
    }

    fn summarize_works_slice(
        &self,
        works: &[&ChildWorkSummary],
        receipts: &[(AcceptedMessage, ReceiptState)],
        total_count: usize,
        include_detail: bool,
        this_chat: bool,
    ) -> BgPillSummary {
        let mut receipt_nv_count = 0_usize;
        let mut receipt_failed_count = 0_usize;
        for (receipt, rstate) in receipts {
            if *rstate == ReceiptState::Dead {
                if receipt.needs_verification {
                    receipt_nv_count += 1;
                } else {
                    receipt_failed_count += 1;
                }
            }
        }
        let approval_count: usize = works
            .iter()
            .filter(|w| w.state == "awaiting_approval")
            .map(|w| w.pending_cards.len().max(1))
            .sum();
        let needs_verification_count = works
            .iter()
            .filter(|w| w.state == "needs_verification")
            .count()
            + receipt_nv_count;
        let failed_count = works
            .iter()
            .filter(|w| matches!(w.state.as_str(), "failed" | "partial"))
            .count()
            + receipt_failed_count;
        let detail = include_detail
            .then(|| {
                works.first().and_then(|top| {
                    top.heartbeat.as_ref().and_then(|hb| {
                        crate::pending_card::format_heartbeat_line_localized(
                            hb,
                            &|key| self.t(key),
                        )
                    })
                })
            })
            .flatten();
        if approval_count > 0 {
            return BgPillSummary {
                label: self.tf(
                    "chat.bg_tasks_needs_approval",
                    &[("count", &approval_count.to_string())],
                ),
                tone: BgPillTone::Attention,
                count: total_count,
                detail,
            };
        }
        if needs_verification_count > 0 {
            return BgPillSummary {
                label: self.tf(
                    "chat.bg_tasks_needs_verification",
                    &[("count", &needs_verification_count.to_string())],
                ),
                tone: BgPillTone::Attention,
                count: total_count,
                detail,
            };
        }
        if failed_count > 0 {
            return BgPillSummary {
                label: self.tf(
                    "chat.bg_tasks_failed",
                    &[("count", &failed_count.to_string())],
                ),
                tone: BgPillTone::Attention,
                count: total_count,
                detail,
            };
        }
        let pill_key = if this_chat {
            "chat.bg_tasks_this_chat_pill"
        } else {
            "chat.bg_tasks_other_chats_pill"
        };
        BgPillSummary {
            label: self.tf(pill_key, &[("count", &total_count.to_string())]),
            tone: BgPillTone::Active,
            count: total_count,
            detail,
        }
    }

    /// O(1) read of the priority-ordered `bg-tasks-slot` / Home pill summary (Q2):
    /// shows the current conversation's unified count (`本会话 N 项`) derived from
    /// the exact same host snapshot as the popover, falling back to other-chat
    /// works (`其他会话 M 项`, preserving urgent attention tone on Home).
    #[must_use]
    pub(crate) fn router_bg_pill_summary(&self) -> Option<BgPillSummary> {
        let snap = &self.popover_works;
        let current_count = snap.current_count();
        if current_count > 0 {
            let refs: Vec<&ChildWorkSummary> =
                snap.current_works.iter().collect();
            return Some(self.summarize_works_slice(
                &refs,
                &snap.current_receipts,
                current_count,
                true,
                true,
            ));
        }

        let total = self.popover_total_count();
        if total == 0 {
            return None;
        }
        if !snap.other_works.is_empty() || !snap.other_receipts.is_empty() {
            let refs: Vec<&ChildWorkSummary> =
                snap.other_works.iter().map(|(_, w)| w).collect();
            return Some(self.summarize_works_slice(
                &refs,
                &snap.other_receipts,
                total,
                false,
                false,
            ));
        }
        Some(BgPillSummary {
            label: self.tf(
                "chat.bg_tasks_other_chats_pill",
                &[("count", &total.to_string())],
            ),
            tone: BgPillTone::Active,
            count: total,
            detail: None,
        })
    }

    /// Calm indicator for persisted `pending_router_followups` waiting behind an
    /// active Router reply (Q5).
    pub(crate) fn router_followup_badge(&self) -> Option<AnyElement> {
        let active_id = self.agent.active_session_id()?;
        if self.agent.session_role(&active_id) != SessionRole::Router {
            return None;
        }
        let followups = self.agent.pending_router_followups(&active_id);
        if followups.is_empty() {
            return None;
        }
        let label = self.tf(
            "chat.router_followup_queued",
            &[("count", &followups.len().to_string())],
        );
        let preview = followups.first().map(|item| {
            let safe = crate::ports::redact_trace_text(&item.text);
            crate::ports::clip_label(&safe, 24)
        });
        let display = match preview.as_deref() {
            Some(text) if !text.is_empty() => {
                format!("{label} \u{00b7} {text}")
            }
            _ => label.clone(),
        };
        Some(
            div()
                .id("router-followup-pill")
                .role(gpui::Role::Status)
                .aria_label(label)
                .px(self.theme.space(8.))
                .py(px(3.))
                .rounded(self.theme.radius_pill())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.soft())
                .font(theme::ui_font())
                .text_size(self.theme.helper_size())
                .text_color(self.theme.muted())
                .max_w(px(260.))
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(display)
                .into_any_element(),
        )
    }

    /// Two-section background works popover: `This conversation` + `Other
    /// conversations`, deduplicated by `work_id`, reading cached `popover_works`
    /// in O(1) with click-to-inspect in parent Router and per-work Stop (Q2 & Q6).
    pub(crate) fn router_bg_tasks_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let snap = &self.popover_works;
        let show_anonymous_active = self.show_anonymous_active_work();
        let total = self.popover_total_count();

        let pad = self.theme.space(10.);
        let gap = self.theme.space(6.);
        let mut panel = theme::scroll_area("bg-tasks-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_background_tasks"))
            .debug_selector(|| "bg-tasks-scroll".to_owned())
            .w_full()
            .max_h_viewport(px(380.))
            .scrollbar_inset(px(6.))
            .viewport_style(move |s| s.p(pad).flex().flex_col().gap(gap))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(4.))
                    .child(
                        div()
                            .w_full()
                            .px(self.theme.space(4.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(self.t("chat.bg_tasks_title")),
                            )
                            .child(
                                div()
                                    .px(self.theme.space(8.))
                                    .py(px(1.))
                                    .rounded(self.theme.radius_pill())
                                    .bg(self.theme.soft())
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .text_color(self.theme.muted())
                                    .child(total.to_string()),
                            ),
                    )
                    .child(theme::h_divider(&self.theme)),
            );

        let cur_count = snap.current_count();
        let other_count = snap.other_count();
        let stop_verb = self.t("chat.bg_work_stop");
        let cancel_queue_verb = self.t("chat.bg_work_cancel_queue");

        let work_title = |w: &ChildWorkSummary| -> String {
            self.clean_public_task_title(&w.title, "chat.bg_task_running")
        };
        let receipt_title = |r: &AcceptedMessage| -> String {
            self.clean_public_task_title(
                &r.text,
                "chat.queued_message_fallback",
            )
        };
        let work_verb = |w: &ChildWorkSummary| -> &str {
            if matches!(w.state.as_str(), "queued" | "retrying") {
                cancel_queue_verb.as_str()
            } else {
                stop_verb.as_str()
            }
        };
        let receipt_verb = |state: ReceiptState| -> &str {
            if matches!(state, ReceiptState::Queued | ReceiptState::Retrying) {
                cancel_queue_verb.as_str()
            } else {
                stop_verb.as_str()
            }
        };

        let mut row_action_pairs: Vec<(String, String)> = Vec::new();
        for w in &snap.current_works {
            row_action_pairs.push((work_verb(w).to_owned(), work_title(w)));
        }
        for (r, s) in &snap.current_receipts {
            row_action_pairs
                .push((receipt_verb(*s).to_owned(), receipt_title(r)));
        }
        for (_, w) in &snap.other_works {
            row_action_pairs.push((work_verb(w).to_owned(), work_title(w)));
        }
        for (r, s) in &snap.other_receipts {
            row_action_pairs
                .push((receipt_verb(*s).to_owned(), receipt_title(r)));
        }
        let pair_refs: Vec<(&str, &str)> = row_action_pairs
            .iter()
            .map(|(a, t)| (a.as_str(), t.as_str()))
            .collect();
        let a11y_labels = self.disambiguated_action_labels(&pair_refs);
        let mut a11y_iter = a11y_labels.into_iter();

        if cur_count > 0 {
            panel = panel.child(self.bg_section_heading(self.tf(
                "chat.bg_tasks_this_chat_count",
                &[("count", &cur_count.to_string())],
            )));
            for (ix, work) in snap.current_works.iter().enumerate() {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_child_work_row(
                    ("bg-cur-work", ix as u64),
                    work,
                    None,
                    a11y,
                    cx,
                ));
            }
            for (ix, (receipt, state)) in
                snap.current_receipts.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_receipt_row(
                    ("bg-cur-receipt", ix as u64),
                    receipt,
                    *state,
                    a11y,
                    cx,
                ));
            }
        }

        if other_count > 0 {
            panel = panel.child(self.bg_section_heading(self.tf(
                "chat.bg_tasks_other_chats_count",
                &[("count", &other_count.to_string())],
            )));
            for (ix, (parent_title, work)) in
                snap.other_works.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_child_work_row(
                    ("bg-other-work", ix as u64),
                    work,
                    Some(parent_title.as_str()),
                    a11y,
                    cx,
                ));
            }
            for (ix, (receipt, state)) in snap.other_receipts.iter().enumerate()
            {
                let a11y = a11y_iter.next();
                panel = panel.child(self.render_receipt_row(
                    ("pending-receipt", ix as u64),
                    receipt,
                    *state,
                    a11y,
                    cx,
                ));
            }
        }

        if show_anonymous_active {
            let status_text = self.t("chat.status_running");
            panel = panel.child(
                div()
                    .id("bg-task-active-status")
                    .role(gpui::Role::Status)
                    .aria_label(status_text.clone())
                    .w_full()
                    .min_w_0()
                    .px(self.theme.space(8.))
                    .py(self.theme.space(6.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.45))
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(self.theme.status_active()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(status_text),
                    )
                    .child(theme::status_pill(
                        self.theme.status_active_bg(),
                        self.theme.status_active(),
                        self.t("chat.bg_task_running"),
                        None,
                    )),
            );
        }

        if total == 0 {
            panel = panel.child(
                div()
                    .py(self.theme.space(12.))
                    .text_xs()
                    .text_color(self.theme.muted())
                    .text_center()
                    .child(self.t("chat.bg_tasks_empty")),
            );
        }

        div()
            .id("bg-tasks-panel")
            .occlude()
            .w(px(380.))
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.modal_border())
            .rounded(self.theme.radius_card())
            .shadow_md()
            .overflow_hidden()
            .child(panel)
    }

    fn bg_section_heading(
        &self,
        label: impl Into<SharedString>,
    ) -> impl IntoElement {
        div()
            .px(self.theme.space(4.))
            .pt(px(2.))
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.theme.muted())
            .child(label.into())
    }

    fn render_receipt_row(
        &self,
        id: (&'static str, u64),
        receipt: &AcceptedMessage,
        state: ReceiptState,
        a11y_action_label: Option<String>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let cleaned = self.clean_public_task_title(
            &receipt.text,
            "chat.queued_message_fallback",
        );
        let heading: String = cleaned.chars().take(40).collect();
        let owner =
            crate::ports::redact_trace_text(&self.receipt_owner(receipt));
        let (state_fg, state_label, _) = self.receipt_state_visual(state);
        let can_cancel = matches!(
            state,
            ReceiptState::Queued
                | ReceiptState::Running
                | ReceiptState::Retrying
                | ReceiptState::Quarantined
        );
        let action_text =
            if matches!(state, ReceiptState::Queued | ReceiptState::Retrying) {
                self.t("chat.bg_work_cancel_queue")
            } else {
                self.t("chat.bg_work_stop")
            };
        let action_a11y = a11y_action_label.unwrap_or_else(|| {
            self.tf(
                "a11y.task_action_titled",
                &[
                    ("action", action_text.as_str()),
                    ("title", heading.as_str()),
                ],
            )
        });
        let inspect_receipt = receipt.clone();
        let cancel_receipt_id = receipt.id.clone();
        let open_id = SharedString::from(format!("{}-open-{}", id.0, id.1));
        let stop_id = SharedString::from(format!("{}-cancel-{}", id.0, id.1));
        let interactive_label = if owner.trim().is_empty() {
            heading.clone()
        } else {
            format!("{heading} \u{00b7} {owner}")
        };
        let open_a11y = self.tf(
            "a11y.queue_attention_target_titled",
            &[("title", interactive_label.as_str())],
        );
        div()
            .id(id)
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(self.theme.space(4.))
            .child(
                theme::interactive(open_id, open_a11y, &self.theme)
                    .flex_1()
                    .min_w_0()
                    .px(self.theme.space(8.))
                    .py(self.theme.space(6.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.45))
                    .cursor_pointer()
                    .hover(|style| style.bg(self.theme.soft()))
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(heading),
                            )
                            .when(!owner.trim().is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(self.theme.muted())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(owner),
                                )
                            }),
                    )
                    .child(theme::status_pill(
                        self.theme.soft(),
                        state_fg,
                        state_label,
                        None,
                    ))
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.open_work_inspector(
                            crate::drawer::InspectedWork::Receipt(Box::new(
                                inspect_receipt.clone(),
                            )),
                            cx,
                        );
                    })),
            )
            .when(can_cancel, |row| {
                row.child(
                    theme::Button::new(stop_id, action_text)
                        .a11y_label(action_a11y)
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.cancel_receipt(&cancel_receipt_id, cx);
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    pub(crate) fn render_child_work_row(
        &self,
        id: (&'static str, u64),
        work: &ChildWorkSummary,
        parent_label: Option<&str>,
        a11y_action_label: Option<String>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_waiting_card = work.state == "awaiting_approval";
        let card_open =
            work.pending_cards.first().map(|c| c.card_id().to_owned());
        let attn = self.attention_for_work_card(
            &work.root_session_id,
            &work.work_id,
            card_open.as_deref(),
        );
        let raw_title = attn
            .filter(|item| {
                is_waiting_card
                    || item.kind == flowy_agent::AttentionKind::PendingCard
            })
            .map_or(work.title.as_str(), |item| item.title.as_str());
        let title =
            self.clean_public_task_title(raw_title, "chat.bg_task_running");
        let heartbeat_detail = work.heartbeat.as_ref().and_then(|hb| {
            crate::pending_card::format_heartbeat_line_localized(hb, &|key| {
                self.t(key)
            })
        });
        let safe_parent = parent_label
            .map(|p| {
                crate::ports::redact_trace_text(
                    flowy_agent::sanitize_user_facing_text(p).trim(),
                )
            })
            .filter(|p| !p.is_empty() && p != &title);
        let subtitle = match (safe_parent.as_deref(), heartbeat_detail) {
            (Some(parent), Some(hb)) if !parent.is_empty() => {
                Some(format!("{parent} \u{00b7} {hb}"))
            }
            (Some(parent), None) if !parent.is_empty() => {
                Some(parent.to_owned())
            }
            (_, hb) => hb,
        };
        let badge_key = work_row_badge_key(work);
        let state_text = self.t(badge_key);
        let (dot_color, pill_bg, pill_fg) = if badge_key == "verify.card.passed"
        {
            (
                self.theme.status_verified(),
                self.theme.status_verified_bg(),
                self.theme.status_verified(),
            )
        } else {
            match work.state.as_str() {
                "awaiting_approval" | "needs_verification" | "retrying" => (
                    self.theme.status_attention(),
                    self.theme.status_attention_bg(),
                    self.theme.status_attention(),
                ),
                "stopped" | "cancelled" | "queued" | "stopping" => {
                    (self.theme.muted(), self.theme.soft(), self.theme.muted())
                }
                "failed" | "partial" => (
                    self.theme.danger(),
                    self.theme.danger_bg(),
                    self.theme.danger(),
                ),
                _ => (
                    self.theme.status_active(),
                    self.theme.status_active_bg(),
                    self.theme.status_active(),
                ),
            }
        };
        // A root's waiting card is resolved through its existing open action;
        // stopping a root turn only applies while that turn is actually running.
        let cancellable = is_work_row_cancellable(work);
        let action_text =
            if matches!(work.state.as_str(), "queued" | "retrying") {
                self.t("chat.bg_work_cancel_queue")
            } else {
                self.t("chat.bg_work_stop")
            };
        let action_a11y = a11y_action_label.unwrap_or_else(|| {
            self.tf(
                "a11y.task_action_titled",
                &[("action", action_text.as_str()), ("title", title.as_str())],
            )
        });
        let root_open = work.root_session_id.clone();
        let wid_open = work.work_id.clone();
        let title_open = title.clone();
        let root_rev = work.root_session_id.clone();
        let wid_rev = work.work_id.clone();
        let title_rev = title.clone();
        let can_revise = match attn {
            Some(item) => item.capabilities.can_revise,
            None => {
                work.work_id != work.root_session_id
                    && !matches!(
                        work.state.as_str(),
                        "stopping" | "needs_verification" | "awaiting_approval"
                    )
            }
        };
        let can_retry_receipt = attn
            .filter(|i| i.capabilities.can_retry_receipt)
            .and_then(|i| i.receipt_id.clone());
        let dismiss_target = attn
            .filter(|i| i.capabilities.can_dismiss)
            .map(|i| (i.root_session_id.clone(), i.event_key.clone()));
        let attention_target =
            attn.map(crate::work_actions::AttentionNavTarget::from_item);
        let show_reason = matches!(
            work.state.as_str(),
            "needs_verification" | "failed" | "partial"
        );
        let root_reason = work.root_session_id.clone();
        let wid_reason = work.work_id.clone();
        let title_reason = title.clone();
        let reason_text = self.t("chat.attention_inspect_reason");
        let reason_a11y = self
            .tf("a11y.attention_reason_titled", &[("title", title.as_str())]);
        let reason_btn_id =
            SharedString::from(format!("{}-reason-{}", id.0, id.1));
        let retry_text = self.t("board.retry_dead_receipt");
        let retry_btn_id =
            SharedString::from(format!("{}-retry-{}", id.0, id.1));
        let dismiss_text = self.t("chat.attention_dismiss");
        let dismiss_a11y = self.tf(
            "a11y.attention_dismiss_titled",
            &[("title", title.as_str())],
        );
        let dismiss_btn_id =
            SharedString::from(format!("{}-dismiss-{}", id.0, id.1));
        let revise_text = self.t("chat.bg_work_revise");
        let revise_a11y = self.tf(
            "a11y.task_action_titled",
            &[("action", revise_text.as_str()), ("title", title.as_str())],
        );
        let revise_btn_id =
            SharedString::from(format!("{}-revise-{}", id.0, id.1));
        let root_stop = work.root_session_id.clone();
        let wid_stop = work.work_id.clone();
        let stop_btn_id = SharedString::from(format!("{}-stop-{}", id.0, id.1));

        let open_a11y = self.tf(
            "a11y.queue_attention_target_titled",
            &[("title", title.as_str())],
        );
        div()
            .id((id.0, id.1))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(self.theme.space(4.))
            .child(
                theme::interactive(
                    SharedString::from(format!("{}-open-{}", id.0, id.1)),
                    open_a11y,
                    &self.theme,
                )
                .flex_1()
                .min_w_0()
                .px(self.theme.space(8.))
                .py(self.theme.space(6.))
                .rounded(self.theme.radius_control())
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .child(
                    div().size(px(6.)).flex_none().rounded_full().bg(dot_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(title),
                        )
                        .when_some(subtitle, |col, text| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(text),
                            )
                        }),
                )
                .child(theme::status_pill(pill_bg, pill_fg, state_text, None))
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        if is_waiting_card {
                            panel.open_attention_target(
                                crate::work_actions::AttentionNavTarget {
                                    root_session_id: root_open.clone(),
                                    owner_session_id: Some(wid_open.clone()),
                                    card_id: card_open.clone(),
                                    receipt_id: None,
                                    event_key: None,
                                    fallback_title: Some(title_open.clone()),
                                },
                                cx,
                            );
                        } else {
                            panel.open_child_work_in_parent(
                                &root_open,
                                &wid_open,
                                title_open.clone(),
                                cx,
                            );
                        }
                    },
                )),
            )
            .when(show_reason, |row| {
                row.child(
                    theme::Button::new(reason_btn_id, reason_text)
                        .a11y_label(reason_a11y)
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                if let Some(target) = &attention_target {
                                    panel.open_attention_target(
                                        target.clone(),
                                        cx,
                                    );
                                } else {
                                    panel.open_child_work_in_parent(
                                        &root_reason,
                                        &wid_reason,
                                        title_reason.clone(),
                                        cx,
                                    );
                                }
                            }),
                        ),
                )
            })
            .when(can_revise, |row| {
                row.child(
                    theme::Button::new(revise_btn_id, revise_text)
                        .a11y_label(revise_a11y)
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.begin_work_revision(
                                    &root_rev,
                                    &wid_rev,
                                    title_rev.clone(),
                                    cx,
                                );
                            }),
                        ),
                )
            })
            .when_some(dismiss_target, |row, (sid, key)| {
                row.child(
                    theme::Button::new(dismiss_btn_id, dismiss_text)
                        .a11y_label(dismiss_a11y)
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.dismiss_attention(
                                    sid.clone(),
                                    key.clone(),
                                    cx,
                                );
                            }),
                        ),
                )
            })
            .when(cancellable, |row| {
                let stop_selector = stop_btn_id.to_string();
                row.child(
                    div()
                        .flex_none()
                        .debug_selector(move || stop_selector)
                        .child(
                            theme::Button::new(stop_btn_id, action_text)
                                .a11y_label(action_a11y)
                                .variant(theme::ControlVariant::Ghost)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        if root_stop == wid_stop {
                                            panel.stop_session_turn(
                                                &wid_stop, cx,
                                            );
                                        } else {
                                            panel.cancel_child_work(
                                                &root_stop, &wid_stop, cx,
                                            );
                                        }
                                    }),
                                ),
                        ),
                )
            })
            .when_some(can_retry_receipt, |row, rid| {
                row.child(
                    theme::Button::new(retry_btn_id, retry_text)
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.retry_dead_receipt(&rid, cx);
                            }),
                        ),
                )
            })
            .into_any_element()
    }

    /// Anchored chooser rendered above composer Stop when >= 2 active tasks exist
    /// in the active conversation (`Stop individual` vs explicit `Stop all`).
    pub(crate) fn composer_stop_tasks_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let targets = self.conversation_stop_targets();
        let pad = self.theme.space(10.);
        let gap = self.theme.space(6.);
        let mut list = theme::scroll_area("stop-tasks-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_stop_tasks"))
            .debug_selector(|| "stop-tasks-scroll".to_owned())
            .w_full()
            .max_h_viewport(px(280.))
            .scrollbar_inset(px(6.))
            .viewport_style(move |s| s.p(pad).flex().flex_col().gap(gap))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(4.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .child(self.t("chat.stop_tasks_title")),
                            )
                            .child(
                                theme::Button::new(
                                    "stop-tasks-all",
                                    self.t("chat.stop_all"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(|panel, _, _, cx| {
                                        panel.stop_all_conversation_tasks(cx);
                                    }),
                                ),
                            ),
                    )
                    .child(theme::h_divider(&self.theme)),
            );

        let prepared: Vec<(String, String, String, flowy_agent::StopTarget)> =
            targets
                .into_iter()
                .map(|target| {
                    let clean_title = self.clean_public_task_title(
                        &target.label,
                        target.status_key,
                    );
                    let state_label = self.t(target.status_key);
                    let action_text = if matches!(
                        target.status_key,
                        "chat.bg_work_queued" | "board.receipt_retrying"
                    ) {
                        self.t("chat.bg_work_cancel_queue")
                    } else {
                        self.t("chat.stop_task_item")
                    };
                    (clean_title, state_label, action_text, target)
                })
                .collect();
        let pairs: Vec<(&str, &str)> = prepared
            .iter()
            .map(|(title, _, action, _)| (action.as_str(), title.as_str()))
            .collect();
        let action_a11ys = self.disambiguated_action_labels(&pairs);

        for (ix, ((label, state_label, action_text, target_stop), a11y)) in
            prepared.into_iter().zip(action_a11ys).enumerate()
        {
            let stop_id = SharedString::from(format!("stop-task-btn-{ix}"));
            list = list.child(
                div()
                    .id(("stop-task-row", ix as u64))
                    .w_full()
                    .min_w_0()
                    .px(self.theme.space(6.))
                    .py(self.theme.space(4.))
                    .rounded(self.theme.radius_control())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .child(state_label),
                            ),
                    )
                    .child(
                        theme::Button::new(stop_id, action_text)
                            .a11y_label(a11y)
                            .variant(theme::ControlVariant::Ghost)
                            .size(theme::ControlSize::Small)
                            .disabled(target_stop.stopping)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.stop_single_target(&target_stop, cx);
                                }),
                            ),
                    ),
            );
        }

        div()
            .id("stop-tasks-popover")
            .occlude()
            .w(px(300.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.modal_border())
            .bg(self.theme.card())
            .shadow_md()
            .overflow_hidden()
            .child(list)
    }
}
