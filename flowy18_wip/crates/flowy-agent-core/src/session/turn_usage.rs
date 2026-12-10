//! Turn-ID usage aggregation and telemetry helpers over [`SessionRecord`].
//!
//! Computes chronological `turn_id` coverage, live active-turn overlays, and
//! Flowy LLM call accounting; does not mutate disk storage.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::state_types::{SessionRecord, TurnState};
use crate::invocation_telemetry::{
    InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, MAX_SESSION_TELEMETRY_RECORDS,
};
use crate::types::Message;

/// Coverage of `FlowyClaw` `turn_id` tracking across persisted turns in a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionTurnTracking {
    /// No submitted turns exist yet in this session.
    #[default]
    Empty,
    /// Every persisted turn carries a recorded `turn_id`.
    Ready,
    /// Newer turns carry a `turn_id`, while older turns predate tracking.
    Partial,
    /// Persisted turns exist, but none carry a `turn_id` (legacy history).
    UntrackedLegacy,
}

/// Live runtime overlay supplied by `AgentHandle` when building a
/// [`SessionTurnUsageIndex`].
#[derive(Clone, Copy, Debug, Default)]
pub struct TurnUsageRuntimeContext<'a> {
    /// Session IDs currently holding a live `RunFence` ticket.
    pub active_session_ids: Option<&'a HashSet<String>>,
    /// Root session IDs whose sidecar `generate_title` call (bound to `T#1`)
    /// is currently in flight.
    pub title_in_flight_session_ids: Option<&'a HashSet<String>>,
    /// Per-session live in-flight Flowy LLM call counts grouped by `turn_id`
    /// before turn completion drains them into `SessionRecord::telemetry`.
    pub live_llm_calls_by_session:
        Option<&'a HashMap<String, BTreeMap<String, usize>>>,
}

/// Counts `Flowy` provider LLM invocations grouped by trimmed non-empty
/// `turn_id` across a slice of telemetry records.
#[must_use]
pub fn count_flowy_llm_calls_by_turn(
    records: &[InvocationTelemetryRecord],
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for entry in records {
        if !is_flowy_llm_telemetry(entry) {
            continue;
        }
        if let Some(turn_id) = entry
            .turn_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            *counts.entry(turn_id.to_owned()).or_insert(0) += 1;
        }
    }
    counts
}

fn is_flowy_llm_telemetry(entry: &InvocationTelemetryRecord) -> bool {
    entry.kind == InvocationTelemetryKind::LlmCall
        && entry
            .provider
            .as_deref()
            .is_some_and(|provider| provider.eq_ignore_ascii_case("flowy"))
}

/// Summary of persisted turn IDs across one or more [`SessionRecord`]s so
/// Single-Session Board views can query `/credits/usageByTurn` honestly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionTurnUsageIndex {
    pub total_turns: usize,
    pub tracked_turn_ids: Vec<String>,
    pub untracked_turn_count: usize,
    pub tracking: SessionTurnTracking,
    pub active_turn_ids: BTreeSet<String>,
    pub observed_llm_calls: BTreeMap<String, usize>,
    pub aborted_or_errored_turn_ids: BTreeSet<String>,
}

impl SessionTurnUsageIndex {
    #[must_use]
    pub fn latest_turn_id(&self) -> Option<&str> {
        self.tracked_turn_ids.last().map(String::as_str)
    }

    #[must_use]
    pub fn is_turn_active(&self, turn_id: &str) -> bool {
        self.active_turn_ids.contains(turn_id)
    }

    #[must_use]
    pub fn observed_calls_for_turn(&self, turn_id: &str) -> usize {
        self.observed_llm_calls.get(turn_id).copied().unwrap_or(0)
    }

    /// Aggregates turn-id tracking across one or more session records ordered
    /// chronologically by `UUIDv7` timestamp (falling back to `(updated_at, seq)`).
    #[must_use]
    pub fn merge_records<'a>(
        records: impl IntoIterator<Item = &'a SessionRecord>,
    ) -> Self {
        Self::merge_records_with_runtime(
            records,
            TurnUsageRuntimeContext::default(),
        )
    }

    /// Runtime-aware variant of [`Self::merge_records`] that populates active,
    /// observed, and aborted/errored turn sets without trusting stale persisted
    /// `record.status.is_busy()`.
    #[must_use]
    pub fn merge_records_with_runtime<'a>(
        records: impl IntoIterator<Item = &'a SessionRecord>,
        runtime: TurnUsageRuntimeContext<'_>,
    ) -> Self {
        let mut total_turns = 0_usize;
        let mut untracked_turn_count = 0_usize;
        let mut seen = BTreeSet::new();
        let mut entries: Vec<(u64, Option<[u8; 16]>, usize, String)> =
            Vec::new();
        let mut active_turn_ids = BTreeSet::new();
        let mut observed_llm_calls: BTreeMap<String, usize> = BTreeMap::new();
        let mut aborted_or_errored_turn_ids = BTreeSet::new();
        let mut seq = 0_usize;
        for record in records {
            for message in &record.messages {
                if !is_billable_turn_message(message) {
                    continue;
                }
                total_turns = total_turns.saturating_add(1);
                if let Some(turn_id) = message
                    .turn_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    if seen.insert(turn_id.to_owned()) {
                        let (sort_ts, uuid7_bytes) =
                            turn_id_sort_key(turn_id, record.updated_at);
                        entries.push((
                            sort_ts,
                            uuid7_bytes,
                            seq,
                            turn_id.to_owned(),
                        ));
                        seq = seq.saturating_add(1);
                    }
                } else {
                    untracked_turn_count =
                        untracked_turn_count.saturating_add(1);
                }
            }

            let session_active = runtime
                .active_session_ids
                .is_some_and(|set| set.contains(&record.id));
            if session_active
                && let Some(latest) = record.latest_tracked_turn_id()
            {
                active_turn_ids.insert(latest.to_owned());
            }
            if runtime
                .title_in_flight_session_ids
                .is_some_and(|set| set.contains(&record.id))
                && let Some(first) = record.first_tracked_turn_id()
            {
                active_turn_ids.insert(first.to_owned());
            }

            if !session_active
                && (matches!(
                    record.status,
                    TurnState::Stopped | TurnState::Error { .. }
                ) || record.status.is_busy())
                && let Some(latest) = record.latest_tracked_turn_id()
            {
                aborted_or_errored_turn_ids.insert(latest.to_owned());
            }

            let mut record_counts =
                count_flowy_llm_calls_by_turn(&record.telemetry);
            for entry in &record.telemetry {
                if is_flowy_llm_telemetry(entry)
                    && matches!(
                        entry.status,
                        InvocationTelemetryStatus::Aborted
                            | InvocationTelemetryStatus::Error
                    )
                    && let Some(tid) = entry
                        .turn_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                {
                    aborted_or_errored_turn_ids.insert(tid.to_owned());
                }
            }
            if let Some(live_counts) = runtime
                .live_llm_calls_by_session
                .and_then(|map| map.get(&record.id))
            {
                for (tid, &count) in live_counts {
                    record_counts
                        .entry(tid.clone())
                        .and_modify(|cur| *cur = (*cur).max(count))
                        .or_insert(count);
                }
            }
            for (tid, count) in record_counts {
                *observed_llm_calls.entry(tid).or_insert(0) += count;
            }
        }
        observed_llm_calls.retain(|tid, _| seen.contains(tid));
        aborted_or_errored_turn_ids
            .retain(|tid| seen.contains(tid) && !active_turn_ids.contains(tid));
        entries.sort_by_key(|a| (a.0, a.1, a.2));
        let tracked_turn_ids: Vec<String> =
            entries.into_iter().map(|(_, _, _, id)| id).collect();
        let tracking = if total_turns == 0 {
            SessionTurnTracking::Empty
        } else if tracked_turn_ids.is_empty() {
            SessionTurnTracking::UntrackedLegacy
        } else if untracked_turn_count == 0 {
            SessionTurnTracking::Ready
        } else {
            SessionTurnTracking::Partial
        };
        Self {
            total_turns,
            tracked_turn_ids,
            untracked_turn_count,
            tracking,
            active_turn_ids,
            observed_llm_calls,
            aborted_or_errored_turn_ids,
        }
    }
}

fn turn_id_sort_key(
    turn_id: &str,
    fallback_updated_at: u64,
) -> (u64, Option<[u8; 16]>) {
    if let Ok(parsed) = uuid::Uuid::parse_str(turn_id)
        && parsed.get_version_num() == 7
    {
        let bytes = *parsed.as_bytes();
        let ts_ms = u64::from_be_bytes([
            0, 0, bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5],
        ]);
        return (ts_ms, Some(bytes));
    }
    (fallback_updated_at, None)
}

fn is_billable_turn_message(message: &Message) -> bool {
    if message.role != crate::types::Role::User {
        return false;
    }
    match &message.source {
        crate::types::MessageSource::User
        | crate::types::MessageSource::CardResume => true,
        crate::types::MessageSource::SystemEvent { .. } => message
            .turn_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty()),
        crate::types::MessageSource::AutomationResult(..)
        | crate::types::MessageSource::Reminder { .. }
        | crate::types::MessageSource::Model { .. }
        | crate::types::MessageSource::Tool { .. } => false,
    }
}

impl SessionRecord {
    /// Highest authoritative task version known for this session across
    /// `active_task_version`, `work_contract.revision`, `submission_revisions`,
    /// and `revision_ledger` (returns `0` when unversioned/empty).
    #[must_use]
    pub fn current_task_version(&self) -> u32 {
        let mut ver = self.active_task_version.unwrap_or(0);
        if let Some(wc) = &self.work_contract {
            ver = ver.max(wc.revision);
        }
        if let Some(&sub_max) = self.submission_revisions.values().max() {
            ver = ver.max(sub_max);
        }
        if let Some(rev_max) =
            self.revision_ledger.iter().map(|c| c.target_version).max()
        {
            ver = ver.max(rev_max);
        }
        ver
    }

    /// Returns the first billable message's trimmed non-empty `turn_id` (`T#1`).
    #[must_use]
    pub fn first_tracked_turn_id(&self) -> Option<&str> {
        self.messages.iter().find_map(|message| {
            is_billable_turn_message(message).then_some(())?;
            message
                .turn_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
        })
    }

    /// Returns the most recent billable message's trimmed non-empty `turn_id`.
    #[must_use]
    pub fn latest_tracked_turn_id(&self) -> Option<&str> {
        self.messages.iter().rev().find_map(|message| {
            is_billable_turn_message(message).then_some(())?;
            message
                .turn_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
        })
    }

    /// Computes turn-id tracking coverage for this session alone.
    #[must_use]
    pub fn turn_usage_index(&self) -> SessionTurnUsageIndex {
        SessionTurnUsageIndex::merge_records(std::iter::once(self))
    }

    /// Appends invocation telemetry records in chronological order, retaining
    /// at most [`MAX_SESSION_TELEMETRY_RECORDS`] newest entries via FIFO trim.
    pub fn append_telemetry(
        &mut self,
        incoming: Vec<InvocationTelemetryRecord>,
    ) {
        if incoming.is_empty() {
            return;
        }
        self.telemetry.extend(incoming);
        if self.telemetry.len() > MAX_SESSION_TELEMETRY_RECORDS {
            let overflow = self.telemetry.len() - MAX_SESSION_TELEMETRY_RECORDS;
            self.telemetry.drain(..overflow);
        }
    }

    #[must_use]
    pub fn effective_root_session_id(&self) -> &str {
        self.root_session_id.as_deref().unwrap_or(&self.id)
    }
}
