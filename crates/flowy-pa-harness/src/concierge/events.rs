//! Per-Main-session task event batch state owned solely by `concierge::listen`.
//!
//! Pure `std`, caller-supplied monotonic milliseconds (`u64`), no wall clock,
//! no scheduler, no persistence, no model calls, and no files or credentials.

use std::collections::{HashMap, HashSet};

/// 2s delay for urgent events, link-hint progress, in-flight urgent retry,
/// and initial post-superseded re-check.
pub const SHORT_DELAY_MS: u64 = 2_000;
/// 60s delay for ordinary progress events.
pub const NORMAL_DELAY_MS: u64 = 60_000;
/// 10s minimum gap between effective batch starts and superseded poll interval.
pub const MIN_BATCH_GAP_MS: u64 = 10_000;
/// 5min window for failure backoff, superseded polling cap, and silence suppression.
pub const BACKOFF_WINDOW_MS: u64 = 300_000;

const MAX_COMPLETED_VERSION_CACHE: usize = 256;

/// Scheduling hint matching `/https?:\/\/|\]\(/i` (2s delay hint only;
/// does not validate, open, or authorize any link).
pub fn has_link_hint(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.windows(2).any(|w| w == b"](")
        || bytes.windows(7).any(|w| w.eq_ignore_ascii_case(b"http://"))
        || bytes
            .windows(8)
            .any(|w| w.eq_ignore_ascii_case(b"https://"))
}

/// Monotonic identity of a task event within a single `task_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskVersion {
    pub revision: u64,
    pub review_attempt: u64,
}

impl TaskVersion {
    pub const fn new(revision: u64, review_attempt: u64) -> Self {
        Self {
            revision,
            review_attempt,
        }
    }
}

/// Task change recorded under a `(task_id, TaskVersion)` identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskChange {
    /// Final report / ended state ready for Concierge review (urgent: 2s).
    Report,
    /// Progress text; gets 2s scheduling hint iff `has_link_hint` matches, else 60s.
    Progress(String),
    /// Waiting for explicit guardian approval (urgent: 2s, interrupts normal failure backoff).
    #[cfg(test)]
    WaitingApproval,
    /// Waiting for guardian answer to a question (urgent: 2s, interrupts normal failure backoff).
    #[cfg(test)]
    WaitingQuestion,
}

impl TaskChange {
    fn is_urgent(&self) -> bool {
        match self {
            Self::Report => true,
            Self::Progress(_) => false,
            #[cfg(test)]
            Self::WaitingApproval | Self::WaitingQuestion => true,
        }
    }

    fn is_soon(&self) -> bool {
        matches!(self, Self::Progress(text) if has_link_hint(text))
    }
}

/// Unique monotonic batch generation token guarding against stale/replayed receipts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BatchId(u64);

/// Result of recording a task event into `TaskEventBatcher`.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    Accepted,
    IgnoredStaleVersion,
    IgnoredSilenced,
}

/// Per-task snapshot row returned when a batch starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskEventRow {
    pub task_id: String,
    pub version: TaskVersion,
    #[cfg(test)]
    pub since_ms: u64,
    pub changes: Vec<TaskChange>,
}

/// Immutable snapshot of one in-flight batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchSnapshot {
    pub batch_id: BatchId,
    pub rows: Vec<TaskEventRow>,
}

/// Settlement outcome for a single row in an in-flight batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowOutcome {
    /// Delivered or handled; clears only this snapshot row.
    Succeeded,
    /// Actively stopped; clears only this snapshot row.
    Stopped,
    /// Outbound side effect is unknown; never auto-retried, clears only this snapshot row.
    UncertainOutbound,
    /// Never started (confirmed zero effect); merges back before later changes with backoff.
    #[cfg(test)]
    NotStarted,
    /// Failed and confirmed not applied; merges back before later changes with backoff.
    #[cfg(test)]
    FailedNotApplied,
    /// Preempted by a takeover; waits 2s, then re-checks every 10s up to 5 min while still taken over.
    Superseded,
}

/// Result of settling one row of an in-flight batch.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettleRowResult {
    Settled { batch_completed: bool },
    AlreadySettled,
    UnknownRow,
    StaleBatch,
}

#[derive(Clone, Copy, Debug)]
struct VersionEntry {
    version: TaskVersion,
    touched_seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RetryState {
    None,
    #[cfg(test)]
    FailureBackoff {
        until_ms: u64,
        allow_urgent_interrupt: bool,
    },
    Superseded {
        since_ms: u64,
        next_check_ms: u64,
    },
}

impl RetryState {
    fn retry_at_ms(self) -> Option<u64> {
        match self {
            Self::None => None,
            #[cfg(test)]
            Self::FailureBackoff { until_ms, .. } => Some(until_ms),
            Self::Superseded { next_check_ms, .. } => Some(next_check_ms),
        }
    }

    fn superseded_since_ms(self) -> Option<u64> {
        match self {
            Self::Superseded { since_ms, .. } => Some(since_ms),
            Self::None => None,
            #[cfg(test)]
            Self::FailureBackoff { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
struct PendingRow {
    task_id: String,
    version: TaskVersion,
    order_key: u64,
    since_ms: u64,
    changes: Vec<TaskChange>,
    retry: RetryState,
}

impl PendingRow {
    fn is_urgent(&self) -> bool {
        self.changes.iter().any(TaskChange::is_urgent)
    }

    fn is_soon(&self) -> bool {
        self.changes.iter().any(TaskChange::is_soon)
    }

    fn delay_ms(&self) -> u64 {
        if self.is_urgent() || self.is_soon() {
            SHORT_DELAY_MS
        } else {
            NORMAL_DELAY_MS
        }
    }

    fn due_at_ms(&self) -> u64 {
        match self.retry.retry_at_ms() {
            Some(until) => until,
            None => self.since_ms.saturating_add(self.delay_ms()),
        }
    }

    fn push_unique(&mut self, change: TaskChange) {
        if !self.changes.contains(&change) {
            self.changes.push(change);
        }
    }
}

#[derive(Clone, Debug)]
struct InFlightRow {
    task_id: String,
    version: TaskVersion,
    order_key: u64,
    since_ms: u64,
    changes: Vec<TaskChange>,
    #[cfg(test)]
    was_urgent: bool,
    superseded_since_ms: Option<u64>,
    #[cfg(test)]
    silenced: bool,
    settled: bool,
}

#[derive(Clone, Debug)]
struct InFlightBatch {
    batch_id: BatchId,
    previous_batch_started_at_ms: Option<u64>,
    had_effective_settlement: bool,
    rows: Vec<InFlightRow>,
}

struct SettledRowData {
    task_id: String,
    version: TaskVersion,
    order_key: u64,
    since_ms: u64,
    changes: Vec<TaskChange>,
    #[cfg(test)]
    was_urgent: bool,
    superseded_since_ms: Option<u64>,
    #[cfg(test)]
    silenced: bool,
}

enum TakeSlot {
    TakeNow(PendingRow),
    Piggyback(PendingRow),
    Hold(PendingRow),
}

/// Single-session task event batch queue owned exclusively by `concierge::listen`.
#[derive(Debug, Default)]
pub struct TaskEventBatcher {
    pending: Vec<PendingRow>,
    in_flight: Option<InFlightBatch>,
    highest_versions: HashMap<String, VersionEntry>,
    #[cfg(test)]
    silenced_until: HashMap<String, u64>,
    last_batch_started_at_ms: Option<u64>,
    next_batch_seq: u64,
    next_seq: u64,
}

impl TaskEventBatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(
        &mut self,
        task_id: impl Into<String>,
        version: TaskVersion,
        change: TaskChange,
        now_ms: u64,
    ) {
        let _ = self.record_inner(task_id.into(), version, change, now_ms);
    }

    #[cfg(test)]
    pub fn record(
        &mut self,
        task_id: impl Into<String>,
        version: TaskVersion,
        change: TaskChange,
        now_ms: u64,
    ) -> RecordOutcome {
        match self.record_inner(task_id.into(), version, change, now_ms) {
            0 => RecordOutcome::Accepted,
            1 => RecordOutcome::IgnoredStaleVersion,
            _ => RecordOutcome::IgnoredSilenced,
        }
    }

    fn record_inner(
        &mut self,
        task_id: String,
        version: TaskVersion,
        change: TaskChange,
        now_ms: u64,
    ) -> u8 {
        if self.is_stale_version(&task_id, version) {
            return 1;
        }
        #[cfg(test)]
        if let Some(&until) = self.silenced_until.get(&task_id) {
            if now_ms < until {
                self.advance_highest_version(&task_id, version);
                self.prune_completed_versions(now_ms);
                return 2;
            }
            self.silenced_until.remove(&task_id);
        }
        self.advance_highest_version(&task_id, version);

        if let Some(existing) =
            self.pending.iter_mut().find(|row| row.task_id == task_id)
        {
            if version > existing.version {
                existing.version = version;
                existing.since_ms = now_ms;
                existing.changes.clear();
                existing.changes.push(change);
                existing.retry = RetryState::None;
            } else {
                #[cfg(test)]
                let incoming_urgent = change.is_urgent();
                existing.push_unique(change);
                #[cfg(test)]
                if incoming_urgent
                    && matches!(
                        existing.retry,
                        RetryState::FailureBackoff {
                            allow_urgent_interrupt: true,
                            ..
                        }
                    )
                {
                    existing.retry = RetryState::None;
                }
            }
            self.prune_completed_versions(now_ms);
            return 0;
        }

        let order_key = self.alloc_seq();
        self.pending.push(PendingRow {
            task_id,
            version,
            order_key,
            since_ms: now_ms,
            changes: vec![change],
            retry: RetryState::None,
        });
        self.prune_completed_versions(now_ms);
        0
    }

    #[cfg(test)]
    pub fn silence<I, S>(&mut self, task_ids: I, now_ms: u64)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.prune_expired_silences(now_ms);
        let until = now_ms.saturating_add(BACKOFF_WINDOW_MS);
        for task_id in task_ids {
            let id = task_id.as_ref();
            self.pending.retain(|row| row.task_id != id);
            self.silenced_until
                .entry(id.to_owned())
                .and_modify(|existing| *existing = (*existing).max(until))
                .or_insert(until);
            if let Some(batch) = self.in_flight.as_mut() {
                for row in &mut batch.rows {
                    if row.task_id == id {
                        row.silenced = true;
                    }
                }
            }
        }
        self.prune_completed_versions(now_ms);
    }

    /// Earliest monotonic timestamp permitted by the minimum batch start gap.
    pub fn min_next_batch_ms(&self) -> u64 {
        self.last_batch_started_at_ms
            .map_or(0, |started| started.saturating_add(MIN_BATCH_GAP_MS))
    }

    /// Earliest monotonic timestamp when pending rows would be eligible to
    /// start a subsequent batch if no batch were currently in flight.
    pub fn next_queued_batch_ms(&self) -> Option<u64> {
        let earliest_due =
            self.pending.iter().map(PendingRow::due_at_ms).min()?;
        Some(earliest_due.max(self.min_next_batch_ms()))
    }

    /// Earliest monotonic timestamp when `try_take` may produce a batch or re-check
    /// a superseded row. Returns `None` while idle or while a batch is in flight.
    pub fn next_deadline_ms(&self) -> Option<u64> {
        if self.in_flight.is_some() {
            return None;
        }
        self.next_queued_batch_ms()
    }

    /// Returns true if `pending` already has at least one row ready to trigger
    /// the next batch at `now_ms` once the current in-flight batch exits.
    pub fn has_ready_pending(
        &self,
        now_ms: u64,
        mut is_taken_over: impl FnMut(&str) -> bool,
    ) -> bool {
        if self.pending.is_empty() || now_ms < self.min_next_batch_ms() {
            return false;
        }
        self.pending.iter().any(|row| match row.retry {
            RetryState::Superseded { next_check_ms, .. } => {
                now_ms >= next_check_ms && !is_taken_over(&row.task_id)
            }
            #[cfg(test)]
            RetryState::FailureBackoff { until_ms, .. } => now_ms >= until_ms,
            RetryState::None => row.due_at_ms() <= now_ms,
        })
    }

    /// Attempts to take the next batch at `now_ms`.
    ///
    /// `is_taken_over` is queried for superseded rows whose re-check deadline has
    /// arrived: if `false`, the row is immediately takeable; if `true`, it is
    /// re-scheduled every 10s up to 5 minutes without starting a batch.
    pub fn try_take(
        &mut self,
        now_ms: u64,
        mut is_taken_over: impl FnMut(&str) -> bool,
    ) -> Option<BatchSnapshot> {
        self.prune_expired_silences(now_ms);
        if self.in_flight.is_some() || self.pending.is_empty() {
            return None;
        }
        let min_gap = self.min_next_batch_ms();
        if now_ms < min_gap {
            return None;
        }
        if !self.pending.iter().any(|row| row.due_at_ms() <= now_ms) {
            return None;
        }

        let mut has_trigger = false;
        let mut slots = Vec::with_capacity(self.pending.len());
        for mut row in self.pending.drain(..) {
            match row.retry {
                RetryState::Superseded {
                    since_ms,
                    next_check_ms,
                } if now_ms >= next_check_ms => {
                    if is_taken_over(&row.task_id) {
                        let cap = since_ms.saturating_add(BACKOFF_WINDOW_MS);
                        if now_ms < cap {
                            row.retry = RetryState::Superseded {
                                since_ms,
                                next_check_ms: now_ms
                                    .saturating_add(MIN_BATCH_GAP_MS)
                                    .min(cap),
                            };
                            slots.push(TakeSlot::Hold(row));
                        }
                    } else {
                        has_trigger = true;
                        slots.push(TakeSlot::TakeNow(row));
                    }
                }
                RetryState::Superseded { .. } => {
                    slots.push(TakeSlot::Hold(row));
                }
                #[cfg(test)]
                RetryState::FailureBackoff { until_ms, .. } => {
                    if now_ms >= until_ms {
                        has_trigger = true;
                        slots.push(TakeSlot::TakeNow(row));
                    } else {
                        slots.push(TakeSlot::Hold(row));
                    }
                }
                RetryState::None => {
                    if row.due_at_ms() <= now_ms {
                        has_trigger = true;
                        slots.push(TakeSlot::TakeNow(row));
                    } else {
                        slots.push(TakeSlot::Piggyback(row));
                    }
                }
            }
        }

        if !has_trigger {
            for slot in slots {
                match slot {
                    TakeSlot::TakeNow(row)
                    | TakeSlot::Piggyback(row)
                    | TakeSlot::Hold(row) => {
                        self.pending.push(row);
                    }
                }
            }
            self.prune_completed_versions(now_ms);
            return None;
        }

        let mut snapshot_rows = Vec::new();
        let mut in_flight_rows = Vec::new();
        for slot in slots {
            match slot {
                TakeSlot::Hold(row) => self.pending.push(row),
                TakeSlot::TakeNow(row) | TakeSlot::Piggyback(row) => {
                    #[cfg(test)]
                    let was_urgent = row.is_urgent();
                    let superseded_since_ms = row.retry.superseded_since_ms();
                    snapshot_rows.push(TaskEventRow {
                        task_id: row.task_id.clone(),
                        version: row.version,
                        #[cfg(test)]
                        since_ms: row.since_ms,
                        changes: row.changes.clone(),
                    });
                    in_flight_rows.push(InFlightRow {
                        task_id: row.task_id,
                        version: row.version,
                        order_key: row.order_key,
                        since_ms: row.since_ms,
                        changes: row.changes,
                        #[cfg(test)]
                        was_urgent,
                        superseded_since_ms,
                        #[cfg(test)]
                        silenced: false,
                        settled: false,
                    });
                }
            }
        }

        let batch_id = BatchId(self.alloc_batch_seq());
        let previous_batch_started_at_ms = self.last_batch_started_at_ms;
        self.last_batch_started_at_ms = Some(now_ms);
        self.in_flight = Some(InFlightBatch {
            batch_id,
            previous_batch_started_at_ms,
            had_effective_settlement: false,
            rows: in_flight_rows,
        });
        self.prune_completed_versions(now_ms);
        Some(BatchSnapshot {
            batch_id,
            rows: snapshot_rows,
        })
    }

    pub fn settle(
        &mut self,
        batch_id: BatchId,
        task_id: &str,
        outcome: RowOutcome,
        now_ms: u64,
    ) -> bool {
        matches!(self.settle_inner(batch_id, task_id, outcome, now_ms), 1)
    }

    #[cfg(test)]
    pub fn settle_row(
        &mut self,
        batch_id: BatchId,
        task_id: &str,
        outcome: RowOutcome,
        now_ms: u64,
    ) -> SettleRowResult {
        match self.settle_inner(batch_id, task_id, outcome, now_ms) {
            0 => SettleRowResult::Settled {
                batch_completed: false,
            },
            1 => SettleRowResult::Settled {
                batch_completed: true,
            },
            2 => SettleRowResult::AlreadySettled,
            3 => SettleRowResult::UnknownRow,
            _ => SettleRowResult::StaleBatch,
        }
    }

    fn settle_inner(
        &mut self,
        batch_id: BatchId,
        task_id: &str,
        outcome: RowOutcome,
        now_ms: u64,
    ) -> u8 {
        let Some(batch) = self.in_flight.as_mut() else {
            return 4;
        };
        if batch.batch_id != batch_id {
            return 4;
        }
        let Some(idx) =
            batch.rows.iter().position(|row| row.task_id == task_id)
        else {
            return 3;
        };
        if batch.rows[idx].settled {
            return 2;
        }

        let settled_row = Self::take_in_flight_row(batch, idx, outcome);
        let all_settled = batch.rows.iter().all(|row| row.settled);
        self.apply_settled_row(settled_row, outcome, now_ms);
        if all_settled {
            self.finish_in_flight_batch();
        }
        self.prune_completed_versions(now_ms);
        u8::from(all_settled)
    }

    #[cfg(test)]
    pub fn in_flight_batch(&self) -> Option<BatchId> {
        self.in_flight.as_ref().map(|batch| batch.batch_id)
    }

    fn alloc_batch_seq(&mut self) -> u64 {
        self.next_batch_seq = self.next_batch_seq.saturating_add(1);
        self.next_batch_seq
    }

    fn alloc_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        self.next_seq
    }

    fn advance_highest_version(&mut self, task_id: &str, version: TaskVersion) {
        let touched_seq = self.alloc_seq();
        if let Some(entry) = self.highest_versions.get_mut(task_id) {
            if version > entry.version {
                entry.version = version;
            }
            entry.touched_seq = touched_seq;
        } else {
            self.highest_versions.insert(
                task_id.to_owned(),
                VersionEntry {
                    version,
                    touched_seq,
                },
            );
        }
    }

    fn touch_version(&mut self, task_id: &str) {
        let touched_seq = self.alloc_seq();
        if let Some(entry) = self.highest_versions.get_mut(task_id) {
            entry.touched_seq = touched_seq;
        }
    }

    fn prune_expired_silences(&mut self, now_ms: u64) {
        #[cfg(test)]
        self.silenced_until.retain(|_, until| now_ms < *until);
        #[cfg(not(test))]
        let _ = now_ms;
    }

    fn prune_completed_versions(&mut self, now_ms: u64) {
        self.prune_expired_silences(now_ms);
        if self.highest_versions.len() <= MAX_COMPLETED_VERSION_CACHE {
            return;
        }

        let mut active = HashSet::new();
        for row in &self.pending {
            active.insert(row.task_id.as_str());
        }
        if let Some(batch) = &self.in_flight {
            for row in &batch.rows {
                if !row.settled {
                    active.insert(row.task_id.as_str());
                }
            }
        }
        #[cfg(test)]
        for task_id in self.silenced_until.keys() {
            active.insert(task_id.as_str());
        }

        let inactive_count = self
            .highest_versions
            .keys()
            .filter(|task_id| !active.contains(task_id.as_str()))
            .count();
        if inactive_count <= MAX_COMPLETED_VERSION_CACHE {
            return;
        }

        let mut inactive: Vec<(u64, String)> = self
            .highest_versions
            .iter()
            .filter(|(task_id, _)| !active.contains(task_id.as_str()))
            .map(|(task_id, entry)| (entry.touched_seq, task_id.clone()))
            .collect();
        let evict_count = inactive.len() - MAX_COMPLETED_VERSION_CACHE;
        inactive.select_nth_unstable_by_key(evict_count - 1, |entry| entry.0);
        for (_, task_id) in inactive.into_iter().take(evict_count) {
            self.highest_versions.remove(&task_id);
        }
    }

    fn take_in_flight_row(
        batch: &mut InFlightBatch,
        idx: usize,
        outcome: RowOutcome,
    ) -> SettledRowData {
        if matches!(
            outcome,
            RowOutcome::Succeeded
                | RowOutcome::Stopped
                | RowOutcome::UncertainOutbound
        ) {
            batch.had_effective_settlement = true;
        }
        let row = &mut batch.rows[idx];
        row.settled = true;
        SettledRowData {
            task_id: row.task_id.clone(),
            version: row.version,
            order_key: row.order_key,
            since_ms: row.since_ms,
            changes: std::mem::take(&mut row.changes),
            #[cfg(test)]
            was_urgent: row.was_urgent,
            superseded_since_ms: row.superseded_since_ms,
            #[cfg(test)]
            silenced: row.silenced,
        }
    }

    fn apply_settled_row(
        &mut self,
        row: SettledRowData,
        outcome: RowOutcome,
        now_ms: u64,
    ) {
        match outcome {
            RowOutcome::Succeeded
            | RowOutcome::Stopped
            | RowOutcome::UncertainOutbound => {
                self.touch_version(&row.task_id);
            }
            #[cfg(test)]
            RowOutcome::NotStarted | RowOutcome::FailedNotApplied => {
                if row.silenced
                    || self.is_stale_version(&row.task_id, row.version)
                {
                    return;
                }
                let later =
                    self.take_same_version_pending(&row.task_id, row.version);
                let later_urgent =
                    later.as_ref().is_some_and(PendingRow::is_urgent);
                let retry = if !row.was_urgent && later_urgent {
                    RetryState::FailureBackoff {
                        until_ms: now_ms.saturating_add(SHORT_DELAY_MS),
                        allow_urgent_interrupt: false,
                    }
                } else {
                    RetryState::FailureBackoff {
                        until_ms: now_ms.saturating_add(BACKOFF_WINDOW_MS),
                        allow_urgent_interrupt: !row.was_urgent,
                    }
                };
                self.reinsert_merged_row(row, later, retry);
            }
            RowOutcome::Superseded => {
                #[cfg(test)]
                if row.silenced {
                    return;
                }
                if self.is_stale_version(&row.task_id, row.version) {
                    return;
                }
                let retry = match row.superseded_since_ms {
                    None => RetryState::Superseded {
                        since_ms: now_ms,
                        next_check_ms: now_ms.saturating_add(SHORT_DELAY_MS),
                    },
                    Some(first_since) => {
                        let cap = first_since.saturating_add(BACKOFF_WINDOW_MS);
                        if now_ms >= cap {
                            return;
                        }
                        RetryState::Superseded {
                            since_ms: first_since,
                            next_check_ms: now_ms
                                .saturating_add(MIN_BATCH_GAP_MS)
                                .min(cap),
                        }
                    }
                };
                let later =
                    self.take_same_version_pending(&row.task_id, row.version);
                self.reinsert_merged_row(row, later, retry);
            }
        }
    }

    fn is_stale_version(&self, task_id: &str, version: TaskVersion) -> bool {
        self.highest_versions
            .get(task_id)
            .is_some_and(|entry| version < entry.version)
    }

    fn take_same_version_pending(
        &mut self,
        task_id: &str,
        version: TaskVersion,
    ) -> Option<PendingRow> {
        let pos = self
            .pending
            .iter()
            .position(|row| row.task_id == task_id && row.version == version)?;
        Some(self.pending.remove(pos))
    }

    fn reinsert_merged_row(
        &mut self,
        mut original: SettledRowData,
        later: Option<PendingRow>,
        retry: RetryState,
    ) {
        let (order_key, since_ms) = match later {
            Some(later_row) => {
                for change in later_row.changes {
                    if !original.changes.contains(&change) {
                        original.changes.push(change);
                    }
                }
                (
                    original.order_key.min(later_row.order_key),
                    original.since_ms.min(later_row.since_ms),
                )
            }
            None => (original.order_key, original.since_ms),
        };
        let merged = PendingRow {
            task_id: original.task_id,
            version: original.version,
            order_key,
            since_ms,
            changes: original.changes,
            retry,
        };
        let insert_at = self
            .pending
            .iter()
            .position(|row| row.order_key > merged.order_key)
            .unwrap_or(self.pending.len());
        self.pending.insert(insert_at, merged);
    }

    fn finish_in_flight_batch(&mut self) {
        let Some(finished) = self.in_flight.take() else {
            return;
        };
        if !finished.had_effective_settlement {
            self.last_batch_started_at_ms =
                finished.previous_batch_started_at_ms;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(text: &str) -> TaskChange {
        TaskChange::Progress(text.to_owned())
    }

    fn take_ready(
        batcher: &mut TaskEventBatcher,
        now_ms: u64,
    ) -> BatchSnapshot {
        batcher
            .try_take(now_ms, |_| false)
            .unwrap_or_else(|| panic!("expected ready batch at {now_ms}ms"))
    }

    fn settle_all_rows(
        batcher: &mut TaskEventBatcher,
        batch: &BatchSnapshot,
        outcome: RowOutcome,
        now_ms: u64,
    ) {
        for (idx, row) in batch.rows.iter().enumerate() {
            let expected_done = idx + 1 == batch.rows.len();
            assert_eq!(
                batcher.settle_row(
                    batch.batch_id,
                    &row.task_id,
                    outcome,
                    now_ms
                ),
                SettleRowResult::Settled {
                    batch_completed: expected_done,
                }
            );
        }
    }

    #[test]
    fn b1_in_review_with_b2_and_a_progress_late_b1_success_and_failure_preserve_a_and_b2()
     {
        for late_outcome in [
            RowOutcome::Succeeded,
            RowOutcome::FailedNotApplied,
            RowOutcome::NotStarted,
            RowOutcome::Superseded,
        ] {
            let mut batcher = TaskEventBatcher::new();
            assert_eq!(
                batcher.record(
                    "B",
                    TaskVersion::new(1, 0),
                    TaskChange::Report,
                    0
                ),
                RecordOutcome::Accepted
            );
            let b1_batch = take_ready(&mut batcher, SHORT_DELAY_MS);
            assert_eq!(b1_batch.rows.len(), 1);
            assert_eq!(b1_batch.rows[0].task_id, "B");
            assert_eq!(b1_batch.rows[0].version, TaskVersion::new(1, 0));
            assert_eq!(b1_batch.rows[0].changes, vec![TaskChange::Report]);

            // While B1 is in review, B advances to B2 and A emits progress.
            assert_eq!(
                batcher.record(
                    "B",
                    TaskVersion::new(2, 0),
                    progress("B2 progress"),
                    2_500
                ),
                RecordOutcome::Accepted
            );
            assert_eq!(
                batcher.record(
                    "A",
                    TaskVersion::new(1, 0),
                    progress("A progress"),
                    2_600
                ),
                RecordOutcome::Accepted
            );
            assert_eq!(batcher.next_deadline_ms(), None);
            assert_eq!(batcher.in_flight_batch(), Some(b1_batch.batch_id));

            // Late B1 settlement must never resurrect B1, merge B1 into B2, or back off B2.
            settle_all_rows(&mut batcher, &b1_batch, late_outcome, 3_000);
            assert_eq!(batcher.in_flight_batch(), None);
            assert_eq!(batcher.pending.len(), 2);

            let expected_due = 2_500 + NORMAL_DELAY_MS;
            assert_eq!(batcher.next_deadline_ms(), Some(expected_due));
            assert_eq!(batcher.try_take(expected_due - 1, |_| false), None);

            let next_batch = take_ready(&mut batcher, expected_due);
            assert_eq!(next_batch.rows.len(), 2);
            assert_eq!(next_batch.rows[0].task_id, "B");
            assert_eq!(next_batch.rows[0].version, TaskVersion::new(2, 0));
            assert_eq!(
                next_batch.rows[0].changes,
                vec![progress("B2 progress")]
            );
            assert_eq!(next_batch.rows[1].task_id, "A");
            assert_eq!(next_batch.rows[1].version, TaskVersion::new(1, 0));
            assert_eq!(
                next_batch.rows[1].changes,
                vec![progress("A progress")]
            );
        }
    }

    #[test]
    fn older_revision_or_review_attempt_never_merges_into_or_overwrites_newer_identity()
     {
        let mut batcher = TaskEventBatcher::new();
        assert_eq!(
            batcher.record("B", TaskVersion::new(1, 0), TaskChange::Report, 0),
            RecordOutcome::Accepted
        );
        let b1 = take_ready(&mut batcher, 2_000);

        // Same revision, higher review_attempt.
        assert_eq!(
            batcher.record(
                "B",
                TaskVersion::new(1, 1),
                progress("attempt 1 progress"),
                2_200,
            ),
            RecordOutcome::Accepted
        );
        assert_eq!(
            batcher.record(
                "A",
                TaskVersion::new(1, 0),
                progress("A step"),
                2_300
            ),
            RecordOutcome::Accepted
        );
        settle_all_rows(&mut batcher, &b1, RowOutcome::FailedNotApplied, 2_500);

        // Stale revision or attempt arriving directly via record must be rejected.
        assert_eq!(
            batcher.record(
                "B",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                2_600
            ),
            RecordOutcome::IgnoredStaleVersion
        );
        assert_eq!(
            batcher.record(
                "B",
                TaskVersion::new(0, 9),
                TaskChange::Report,
                2_700
            ),
            RecordOutcome::IgnoredStaleVersion
        );

        // Newer revision replacing pending (1, 1) resets changes and since without merging old state.
        assert_eq!(
            batcher.record(
                "B",
                TaskVersion::new(2, 0),
                progress("rev 2 clean"),
                5_000
            ),
            RecordOutcome::Accepted
        );
        assert_eq!(
            batcher.record(
                "B",
                TaskVersion::new(1, 1),
                TaskChange::Report,
                5_100
            ),
            RecordOutcome::IgnoredStaleVersion
        );

        // A was dirtied at 2_300 -> due at 62_300 (earlier than B rev2's 65_000).
        let due = 2_300 + NORMAL_DELAY_MS;
        assert_eq!(batcher.next_deadline_ms(), Some(due));
        let snap = take_ready(&mut batcher, due);
        assert_eq!(snap.rows.len(), 2);
        assert_eq!(snap.rows[0].task_id, "B");
        assert_eq!(snap.rows[0].version, TaskVersion::new(2, 0));
        assert_eq!(snap.rows[0].since_ms, 5_000);
        assert_eq!(snap.rows[0].changes, vec![progress("rev 2 clean")]);
        assert_eq!(snap.rows[1].task_id, "A");
        assert_eq!(snap.rows[1].changes, vec![progress("A step")]);
    }

    #[test]
    fn exact_deadline_boundaries_for_urgent_soon_normal_and_min_batch_gap() {
        // Urgent: Report (2s)
        let mut batcher = TaskEventBatcher::new();
        assert_eq!(batcher.next_deadline_ms(), None);
        batcher.record("T1", TaskVersion::new(1, 0), TaskChange::Report, 1_000);
        assert_eq!(batcher.next_deadline_ms(), Some(3_000));
        assert_eq!(batcher.try_take(2_999, |_| false), None);
        let b1 = take_ready(&mut batcher, 3_000);
        settle_all_rows(&mut batcher, &b1, RowOutcome::Succeeded, 3_500);

        // Urgent: WaitingApproval (2s), clamped to last_batch_started_at + 10s = 13_000.
        batcher.record(
            "T2",
            TaskVersion::new(1, 0),
            TaskChange::WaitingApproval,
            4_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(13_000));
        assert_eq!(batcher.try_take(12_999, |_| false), None);
        let b2 = take_ready(&mut batcher, 13_000);
        assert_ne!(b2.batch_id, b1.batch_id);
        settle_all_rows(&mut batcher, &b2, RowOutcome::Succeeded, 13_200);

        // Link-hint progress (2s), 22_000 + 2_000 = 24_000 > 13_000 + 10_000 = 23_000.
        batcher.record(
            "T3",
            TaskVersion::new(1, 0),
            progress("预览见：https://example.com/preview/1"),
            22_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(24_000));
        assert_eq!(batcher.try_take(23_999, |_| false), None);
        let b3 = take_ready(&mut batcher, 24_000);
        settle_all_rows(&mut batcher, &b3, RowOutcome::Succeeded, 24_100);

        // Urgent: WaitingQuestion (2s), same urgency as WaitingApproval;
        // 30_000 + 2_000 = 32_000 clamped to last_batch_started_at + 10s = 34_000.
        batcher.record(
            "T4",
            TaskVersion::new(1, 0),
            TaskChange::WaitingQuestion,
            30_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(34_000));
        assert_eq!(batcher.try_take(33_999, |_| false), None);
        let b4 = take_ready(&mut batcher, 34_000);
        assert_eq!(b4.rows[0].changes, vec![TaskChange::WaitingQuestion]);
        settle_all_rows(&mut batcher, &b4, RowOutcome::Succeeded, 34_100);

        // Fresh WaitingQuestion without gap clamp fires at exact +2s.
        let mut q_batcher = TaskEventBatcher::new();
        q_batcher.record(
            "TQ",
            TaskVersion::new(1, 0),
            TaskChange::WaitingQuestion,
            1_000,
        );
        assert_eq!(q_batcher.next_deadline_ms(), Some(3_000));
        assert_eq!(q_batcher.try_take(2_999, |_| false), None);
        let bq = take_ready(&mut q_batcher, 3_000);
        assert_eq!(bq.rows[0].changes, vec![TaskChange::WaitingQuestion]);

        // Ordinary progress stays at 60s and `since` stays at the first dirty timestamp.
        batcher.record(
            "T5",
            TaskVersion::new(1, 0),
            progress("phase started"),
            50_000,
        );
        batcher.record(
            "T5",
            TaskVersion::new(1, 0),
            progress("still working"),
            70_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(110_000));
        assert_eq!(batcher.try_take(109_999, |_| false), None);
        let b5 = take_ready(&mut batcher, 110_000);
        assert_eq!(b5.rows[0].since_ms, 50_000);
        assert_eq!(b5.rows[0].changes.len(), 2);
    }

    #[test]
    fn link_hint_matches_exact_regex_semantics_and_keeps_plain_and_ftp_at_60s()
    {
        // Exact `/https?:\/\/|\]\(/i` matches -> 2s scheduling hint only (no URL validation).
        for matched in [
            "https://example.com",
            "http://example.org/path?a=1#frag",
            "HTTPS://UPPER.EXAMPLE/OK",
            "HtTp://mixed-case",
            "https://",
            "http:///",
            "prefixhttp://anything",
            "详情见[报告](report.md)",
            "[附件](ftp://example.com/archive.tar.gz)",
            "结果](path",
        ] {
            assert!(
                has_link_hint(matched),
                "expected link hint for: {matched}"
            );
            let mut batcher = TaskEventBatcher::new();
            batcher.record(
                "L",
                TaskVersion::new(1, 0),
                progress(matched),
                1_000,
            );
            assert_eq!(
                batcher.next_deadline_ms(),
                Some(1_000 + SHORT_DELAY_MS),
                "expected 2s delay for: {matched}"
            );
            assert_eq!(batcher.try_take(2_999, |_| false), None);
            let snap = take_ready(&mut batcher, 3_000);
            assert_eq!(snap.rows[0].changes, vec![progress(matched)]);
        }

        // Plain text and bare ftp:// (without `](`) -> stay at 60s.
        for unmatched in [
            "",
            "普通进度文字",
            "plain milestone without url",
            "ftp://example.com/file",
            "FTP://EXAMPLE.COM/ARCHIVE.TAR.GZ",
            "file:///C:/Users/demo/report.txt",
            "javascript:alert(1)",
            "example.com/no-scheme",
            "https:/missing-slash",
            "[仅中括号] (有空格)",
        ] {
            assert!(
                !has_link_hint(unmatched),
                "expected no link hint for: {unmatched}"
            );
            let mut batcher = TaskEventBatcher::new();
            batcher.record(
                "N",
                TaskVersion::new(1, 0),
                progress(unmatched),
                1_000,
            );
            assert_eq!(
                batcher.next_deadline_ms(),
                Some(1_000 + NORMAL_DELAY_MS),
                "expected 60s delay for: {unmatched}"
            );
            assert_eq!(batcher.try_take(60_999, |_| false), None);
            let snap = take_ready(&mut batcher, 61_000);
            assert_eq!(snap.rows[0].changes, vec![progress(unmatched)]);
        }
    }

    #[test]
    fn batch_coalescing_carries_non_backed_off_normal_rows_and_excludes_backed_off_rows()
     {
        let mut batcher = TaskEventBatcher::new();

        // A fails -> backed off until 61_000 + 300_000 = 361_000.
        batcher.record("A", TaskVersion::new(1, 0), progress("A1"), 0);
        let b1 = take_ready(&mut batcher, 60_000);
        settle_all_rows(
            &mut batcher,
            &b1,
            RowOutcome::FailedNotApplied,
            61_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(361_000));

        // B (urgent) and C (normal, un-expired) arrive while A is backed off.
        batcher.record("B", TaskVersion::new(1, 0), TaskChange::Report, 62_000);
        batcher.record("C", TaskVersion::new(1, 0), progress("C1"), 62_500);
        assert_eq!(batcher.next_deadline_ms(), Some(64_000));

        let b2 = take_ready(&mut batcher, 64_000);
        let ids: Vec<&str> =
            b2.rows.iter().map(|r| r.task_id.as_str()).collect();
        assert_eq!(ids, vec!["B", "C"]);
        assert_eq!(batcher.pending.len(), 1);

        // Single batch in-flight: cannot start another batch even past A's backoff expiry.
        assert_eq!(batcher.next_deadline_ms(), None);
        assert_eq!(batcher.try_take(400_000, |_| false), None);
        settle_all_rows(&mut batcher, &b2, RowOutcome::Succeeded, 65_000);

        // Now A remains backed off until exact 361_000.
        assert_eq!(batcher.next_deadline_ms(), Some(361_000));
        assert_eq!(batcher.try_take(360_999, |_| false), None);
        let b3 = take_ready(&mut batcher, 361_000);
        assert_eq!(b3.rows.len(), 1);
        assert_eq!(b3.rows[0].task_id, "A");
    }

    #[test]
    fn same_millisecond_post_snapshot_update_opens_new_round_on_success_stop_and_uncertain()
     {
        for outcome in [
            RowOutcome::Succeeded,
            RowOutcome::Stopped,
            RowOutcome::UncertainOutbound,
        ] {
            let mut batcher = TaskEventBatcher::new();
            batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 0);
            let b1 = take_ready(&mut batcher, 2_000);

            // Exact same millisecond, same task, same version, same change.
            assert_eq!(
                batcher.record(
                    "A",
                    TaskVersion::new(1, 0),
                    TaskChange::Report,
                    2_000
                ),
                RecordOutcome::Accepted
            );
            settle_all_rows(&mut batcher, &b1, outcome, 2_000);

            // Post-snapshot same-ms update must survive and open a new round at 2_000 + 10_000 = 12_000.
            assert_eq!(batcher.pending.len(), 1);
            assert_eq!(batcher.next_deadline_ms(), Some(12_000));
            assert_eq!(batcher.try_take(11_999, |_| false), None);
            let b2 = take_ready(&mut batcher, 12_000);
            assert_ne!(b2.batch_id, b1.batch_id);
            assert_eq!(b2.rows.len(), 1);
            assert_eq!(b2.rows[0].since_ms, 2_000);

            // Without post-snapshot updates, none of these outcomes ever auto-retry.
            settle_all_rows(&mut batcher, &b2, outcome, 12_100);
            assert_eq!(batcher.next_deadline_ms(), None);
            assert!(batcher.pending.is_empty());
        }
    }

    #[test]
    fn failure_prepends_original_rows_and_changes_before_later_ones_even_with_out_of_order_row_settlement()
     {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), progress("A-old"), 0);
        batcher.record("B", TaskVersion::new(1, 0), progress("B-old"), 100);
        let b1 = take_ready(&mut batcher, 60_000);

        // Post-snapshot: C arrives, then B gets a later update on the same version.
        batcher.record("C", TaskVersion::new(1, 0), progress("C-new"), 60_200);
        batcher.record("B", TaskVersion::new(1, 0), progress("B-new"), 60_300);

        // Settle B before A to verify row order is restored independently of settlement order.
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "B",
                RowOutcome::FailedNotApplied,
                60_500
            ),
            SettleRowResult::Settled {
                batch_completed: false,
            }
        );
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "A",
                RowOutcome::NotStarted,
                60_600
            ),
            SettleRowResult::Settled {
                batch_completed: true,
            }
        );

        // C triggers at 60_200 + 60_000 = 120_200 while A and B are backed off.
        let b2 = take_ready(&mut batcher, 120_200);
        assert_eq!(b2.rows.len(), 1);
        assert_eq!(b2.rows[0].task_id, "C");
        settle_all_rows(&mut batcher, &b2, RowOutcome::Succeeded, 120_300);

        // Wait until both B (360_500) and A (360_600) are out of backoff.
        let b3 = take_ready(&mut batcher, 360_600);
        assert_eq!(b3.rows.len(), 2);
        assert_eq!(b3.rows[0].task_id, "A");
        assert_eq!(b3.rows[0].changes, vec![progress("A-old")]);
        assert_eq!(b3.rows[1].task_id, "B");
        assert_eq!(b3.rows[1].since_ms, 100);
        assert_eq!(
            b3.rows[1].changes,
            vec![progress("B-old"), progress("B-new")]
        );
    }

    #[test]
    fn normal_failure_backoff_interrupted_once_by_first_urgent_but_not_by_soon_or_second_urgent()
     {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), progress("step 1"), 0);
        let b1 = take_ready(&mut batcher, 60_000);
        settle_all_rows(
            &mut batcher,
            &b1,
            RowOutcome::FailedNotApplied,
            61_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(361_000));

        // Link-hint progress does NOT interrupt failure backoff (only urgent does).
        batcher.record(
            "A",
            TaskVersion::new(1, 0),
            progress("https://example.com/interim"),
            62_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(361_000));

        // First urgent after normal failure DOES interrupt backoff.
        batcher.record(
            "A",
            TaskVersion::new(1, 0),
            TaskChange::WaitingApproval,
            65_000,
        );
        let b2 = take_ready(&mut batcher, 65_000);
        assert_eq!(
            b2.rows[0].changes,
            vec![
                progress("step 1"),
                progress("https://example.com/interim"),
                TaskChange::WaitingApproval,
            ]
        );

        // If this urgent retry fails too, it enters full 5-min backoff and a second urgent
        // on the same identity does NOT interrupt backoff again.
        settle_all_rows(
            &mut batcher,
            &b2,
            RowOutcome::FailedNotApplied,
            66_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(366_000));
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 67_000);
        assert_eq!(batcher.next_deadline_ms(), Some(366_000));
        assert_eq!(batcher.try_take(365_999, |_| false), None);
        let b3 = take_ready(&mut batcher, 366_000);
        assert!(b3.rows[0].changes.contains(&TaskChange::Report));
        // WaitingQuestion also interrupts normal failure backoff once (same as WaitingApproval).
        let mut q_batcher = TaskEventBatcher::new();
        q_batcher.record("Q", TaskVersion::new(1, 0), progress("step 1"), 0);
        let q1 = take_ready(&mut q_batcher, 60_000);
        settle_all_rows(
            &mut q_batcher,
            &q1,
            RowOutcome::FailedNotApplied,
            61_000,
        );
        assert_eq!(q_batcher.next_deadline_ms(), Some(361_000));
        q_batcher.record(
            "Q",
            TaskVersion::new(1, 0),
            TaskChange::WaitingQuestion,
            65_000,
        );
        let q2 = take_ready(&mut q_batcher, 65_000);
        assert_eq!(
            q2.rows[0].changes,
            vec![progress("step 1"), TaskChange::WaitingQuestion]
        );
        settle_all_rows(
            &mut q_batcher,
            &q2,
            RowOutcome::FailedNotApplied,
            66_000,
        );
        assert_eq!(q_batcher.next_deadline_ms(), Some(366_000));
        q_batcher.record(
            "Q",
            TaskVersion::new(1, 0),
            TaskChange::Report,
            67_000,
        );
        assert_eq!(q_batcher.next_deadline_ms(), Some(366_000));
    }

    #[test]
    fn in_flight_first_urgent_schedules_retry_at_failure_plus_2s_and_only_once()
    {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), progress("step 1"), 0);
        let b1 = take_ready(&mut batcher, 60_000);

        // First urgent arrives while ordinary batch is in-flight.
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 60_500);
        settle_all_rows(
            &mut batcher,
            &b1,
            RowOutcome::FailedNotApplied,
            61_000,
        );

        // Must schedule at exact fail_at + 2_000 = 63_000.
        assert_eq!(batcher.next_deadline_ms(), Some(63_000));
        assert_eq!(batcher.try_take(62_999, |_| false), None);
        let b2 = take_ready(&mut batcher, 63_000);
        assert_eq!(
            b2.rows[0].changes,
            vec![progress("step 1"), TaskChange::Report]
        );

        // If that urgent batch fails again, even with another urgent in-flight, back off 5 min.
        batcher.record(
            "A",
            TaskVersion::new(1, 0),
            TaskChange::WaitingApproval,
            63_200,
        );
        settle_all_rows(
            &mut batcher,
            &b2,
            RowOutcome::FailedNotApplied,
            63_500,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(363_500));

        // WaitingQuestion arriving in-flight during normal batch failure also gets fail_at + 2s once.
        let mut q_batcher = TaskEventBatcher::new();
        q_batcher.record("Q", TaskVersion::new(1, 0), progress("p1"), 0);
        let q1 = take_ready(&mut q_batcher, 60_000);
        q_batcher.record(
            "Q",
            TaskVersion::new(1, 0),
            TaskChange::WaitingQuestion,
            60_500,
        );
        settle_all_rows(
            &mut q_batcher,
            &q1,
            RowOutcome::FailedNotApplied,
            61_000,
        );
        assert_eq!(q_batcher.next_deadline_ms(), Some(63_000));
        assert_eq!(q_batcher.try_take(62_999, |_| false), None);
        let q2 = take_ready(&mut q_batcher, 63_000);
        assert_eq!(
            q2.rows[0].changes,
            vec![progress("p1"), TaskChange::WaitingQuestion]
        );

        // Link-hint progress arriving in-flight during normal batch failure gets full 5 min.
        let mut batcher2 = TaskEventBatcher::new();
        batcher2.record("S", TaskVersion::new(1, 0), progress("p1"), 0);
        let s1 = take_ready(&mut batcher2, 60_000);
        batcher2.record(
            "S",
            TaskVersion::new(1, 0),
            progress("https://example.com/s"),
            60_500,
        );
        settle_all_rows(
            &mut batcher2,
            &s1,
            RowOutcome::FailedNotApplied,
            61_000,
        );
        assert_eq!(batcher2.next_deadline_ms(), Some(361_000));
    }

    #[test]
    fn silence_clears_pending_suppresses_5min_and_blocks_late_receipts_even_after_expiry()
     {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 0);
        batcher.record("B", TaskVersion::new(1, 0), progress("B pending"), 100);

        let b1 = take_ready(&mut batcher, 2_000);
        assert_eq!(b1.rows.len(), 2);

        // Add pending rows for A and C while b1 is in-flight, then silence A only at 10_000.
        batcher.record(
            "A",
            TaskVersion::new(1, 0),
            progress("A pending"),
            3_000,
        );
        batcher.record(
            "C",
            TaskVersion::new(1, 0),
            progress("C pending"),
            3_100,
        );
        batcher.silence(["A"], 10_000);

        // Pending A is cleared; C remains untouched.
        assert_eq!(batcher.pending.len(), 1);
        assert_eq!(
            batcher.record(
                "A",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                10_000
            ),
            RecordOutcome::IgnoredSilenced
        );
        assert_eq!(
            batcher.record(
                "A",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                309_999
            ),
            RecordOutcome::IgnoredSilenced
        );

        // At exact 310_000, silence expires and a new round for A is accepted.
        assert_eq!(
            batcher.record(
                "A",
                TaskVersion::new(1, 0),
                progress("A fresh round"),
                310_000
            ),
            RecordOutcome::Accepted
        );

        // Late failure receipt from b1 (which started before silence) must neither resurrect
        // old A changes nor put A's fresh round into failure backoff.
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "A",
                RowOutcome::FailedNotApplied,
                310_500
            ),
            SettleRowResult::Settled {
                batch_completed: false,
            }
        );
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "B",
                RowOutcome::Succeeded,
                310_500
            ),
            SettleRowResult::Settled {
                batch_completed: true,
            }
        );

        // C (since 3_100, due 63_100) fires immediately; A's fresh round piggybacks cleanly.
        let b2 = take_ready(&mut batcher, 310_500);
        assert_eq!(b2.rows.len(), 2);
        assert_eq!(b2.rows[0].task_id, "C");
        assert_eq!(b2.rows[1].task_id, "A");
        assert_eq!(b2.rows[1].since_ms, 310_000);
        assert_eq!(b2.rows[1].changes, vec![progress("A fresh round")]);
    }

    #[test]
    fn superseded_takeable_after_2s_and_gap_when_released_else_polls_10s_up_to_5min()
     {
        // 1. Released at +2s with no recent effective batch -> immediately takeable.
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 8_000);
        let b1 = take_ready(&mut batcher, 10_000);
        settle_all_rows(&mut batcher, &b1, RowOutcome::Superseded, 10_000);
        assert_eq!(batcher.next_deadline_ms(), Some(12_000));
        assert_eq!(batcher.try_take(11_999, |_| false), None);
        let b2 = batcher
            .try_take(12_000, |_| false)
            .expect("released superseded row must be takeable at +2s");
        assert_eq!(b2.rows.len(), 1);
        assert_eq!(b2.rows[0].task_id, "A");

        // 2. When an effective batch ran at 10_000, superseded A must satisfy BOTH +2s AND 10s gap.
        let mut gated = TaskEventBatcher::new();
        gated.record("X", TaskVersion::new(1, 0), TaskChange::Report, 8_000);
        gated.record("A", TaskVersion::new(1, 0), progress("A1"), 8_100);
        let g1 = take_ready(&mut gated, 10_000);
        assert_eq!(
            gated.settle_row(g1.batch_id, "X", RowOutcome::Succeeded, 10_500),
            SettleRowResult::Settled {
                batch_completed: false,
            }
        );
        assert_eq!(
            gated.settle_row(g1.batch_id, "A", RowOutcome::Superseded, 10_500),
            SettleRowResult::Settled {
                batch_completed: true,
            }
        );
        assert_eq!(gated.next_deadline_ms(), Some(20_000));
        assert_eq!(gated.try_take(12_500, |_| false), None);
        assert_eq!(gated.try_take(19_999, |_| false), None);
        let g2 = gated
            .try_take(20_000, |_| false)
            .expect("released superseded row must be takeable once +2s and 10s gap are met");
        assert_eq!(g2.rows.len(), 1);
        assert_eq!(g2.rows[0].task_id, "A");

        // 3. Still taken over -> no batch emitted, unrelated normal row does not fire early,
        //    rechecks every 10s up to exact 5-minute limit and then drops.
        let mut polling = TaskEventBatcher::new();
        polling.record("A", TaskVersion::new(1, 0), TaskChange::Report, 8_000);
        let p1 = take_ready(&mut polling, 10_000);
        settle_all_rows(&mut polling, &p1, RowOutcome::Superseded, 10_000);
        polling.record(
            "B",
            TaskVersion::new(1, 0),
            progress("B normal"),
            11_000,
        );

        assert_eq!(polling.next_deadline_ms(), Some(12_000));
        for check_at in [12_000, 22_000, 32_000, 42_000, 52_000, 62_000] {
            assert_eq!(polling.try_take(check_at, |id| id == "A"), None);
        }
        // B is due at 71_000 while A's next check is 72_000 -> B fires alone without A.
        assert_eq!(polling.next_deadline_ms(), Some(71_000));
        let b_only = polling
            .try_take(71_000, |id| id == "A")
            .expect("normal B should fire at 71_000");
        assert_eq!(b_only.rows.len(), 1);
        assert_eq!(b_only.rows[0].task_id, "B");
        settle_all_rows(&mut polling, &b_only, RowOutcome::Succeeded, 71_100);

        // After B started at 71_000, A waits for 10s batch gap (81_000), then polls every 10s to 310_000.
        let cap = 10_000 + BACKOFF_WINDOW_MS;
        let mut now = 81_000;
        assert_eq!(polling.next_deadline_ms(), Some(now));
        while now < cap {
            assert_eq!(polling.try_take(now, |id| id == "A"), None);
            let expected_next = (now + MIN_BATCH_GAP_MS).min(cap);
            assert_eq!(polling.next_deadline_ms(), Some(expected_next));
            assert_eq!(polling.try_take(expected_next - 1, |_| false), None);
            now = expected_next;
        }
        // Still taken over at exact 5-minute mark -> stops polling and drops row.
        assert_eq!(polling.try_take(cap, |id| id == "A"), None);
        assert_eq!(polling.next_deadline_ms(), None);
        assert!(polling.pending.is_empty());

        // 4. Still taken over at +2s, released on next 10s check -> taken immediately at +12s.
        let mut later_release = TaskEventBatcher::new();
        later_release.record(
            "A",
            TaskVersion::new(1, 0),
            TaskChange::Report,
            8_000,
        );
        let lr1 = take_ready(&mut later_release, 10_000);
        settle_all_rows(
            &mut later_release,
            &lr1,
            RowOutcome::Superseded,
            10_000,
        );
        assert_eq!(later_release.try_take(12_000, |_| true), None);
        assert_eq!(later_release.next_deadline_ms(), Some(22_000));
        assert_eq!(later_release.try_take(21_999, |_| false), None);
        let lr2 = later_release
            .try_take(22_000, |_| false)
            .expect("released on 10s check must be takeable");
        assert_eq!(lr2.rows[0].task_id, "A");
    }

    #[test]
    fn duplicate_stale_and_reentrant_settlements_never_harm_current_batch() {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 0);
        batcher.record("B", TaskVersion::new(1, 0), progress("B1"), 0);
        let b1 = take_ready(&mut batcher, 2_000);

        // Unknown row & wrong batch id rejected with zero side effects.
        assert_eq!(
            batcher.settle_row(b1.batch_id, "Z", RowOutcome::Succeeded, 2_100),
            SettleRowResult::UnknownRow
        );
        assert_eq!(
            batcher.settle_row(BatchId(99), "A", RowOutcome::Succeeded, 2_100),
            SettleRowResult::StaleBatch
        );

        // Settle A, then re-enter A with conflicting outcome -> AlreadySettled, no rollback.
        assert_eq!(
            batcher.settle_row(b1.batch_id, "A", RowOutcome::Succeeded, 2_100),
            SettleRowResult::Settled {
                batch_completed: false,
            }
        );
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "A",
                RowOutcome::FailedNotApplied,
                2_200
            ),
            SettleRowResult::AlreadySettled
        );
        assert_eq!(batcher.in_flight_batch(), Some(b1.batch_id));

        // Settle B -> completes b1 cleanly without replaying A.
        assert_eq!(
            batcher.settle_row(b1.batch_id, "B", RowOutcome::Succeeded, 2_300),
            SettleRowResult::Settled {
                batch_completed: true,
            }
        );
        assert_eq!(batcher.in_flight_batch(), None);
        assert!(batcher.pending.is_empty());

        // Duplicate settlement of old b1 while idle -> StaleBatch.
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "A",
                RowOutcome::FailedNotApplied,
                2_400
            ),
            SettleRowResult::StaleBatch
        );

        // Start b2, then replay old b1 settlement -> must NOT settle or corrupt b2.
        batcher.record("C", TaskVersion::new(1, 0), TaskChange::Report, 10_000);
        let b2 = take_ready(&mut batcher, 12_000);
        assert_ne!(b2.batch_id, b1.batch_id);
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "A",
                RowOutcome::FailedNotApplied,
                12_100
            ),
            SettleRowResult::StaleBatch
        );
        assert_eq!(
            batcher.settle_row(b1.batch_id, "C", RowOutcome::Succeeded, 12_100),
            SettleRowResult::StaleBatch
        );
        assert_eq!(batcher.in_flight_batch(), Some(b2.batch_id));
        assert!(batcher.pending.is_empty());
        assert_eq!(
            batcher.settle_row(b2.batch_id, "C", RowOutcome::Succeeded, 12_200),
            SettleRowResult::Settled {
                batch_completed: true,
            }
        );
    }

    #[test]
    fn mixed_batch_per_row_settlement_isolates_succeeded_superseded_failed_and_uncertain()
     {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 0);
        batcher.record("B", TaskVersion::new(1, 0), progress("B1"), 10);
        batcher.record("C", TaskVersion::new(1, 0), progress("C1"), 20);
        batcher.record("D", TaskVersion::new(1, 0), progress("D1"), 30);

        let b1 = take_ready(&mut batcher, 2_000);
        assert_eq!(b1.rows.len(), 4);

        assert_eq!(
            batcher.settle_row(b1.batch_id, "A", RowOutcome::Succeeded, 2_500),
            SettleRowResult::Settled {
                batch_completed: false,
            }
        );
        assert_eq!(
            batcher.settle_row(b1.batch_id, "B", RowOutcome::Superseded, 2_500),
            SettleRowResult::Settled {
                batch_completed: false,
            }
        );
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "C",
                RowOutcome::FailedNotApplied,
                2_500
            ),
            SettleRowResult::Settled {
                batch_completed: false,
            }
        );
        assert_eq!(
            batcher.settle_row(
                b1.batch_id,
                "D",
                RowOutcome::UncertainOutbound,
                2_500
            ),
            SettleRowResult::Settled {
                batch_completed: true,
            }
        );

        // A and D are cleared; B (superseded at 2_500 -> 4_500, gated by A's effective batch start
        // 2_000 + 10_000 = 12_000) fires at 12_000 when released; C stays backed off until 302_500.
        assert_eq!(batcher.pending.len(), 2);
        assert_eq!(batcher.next_deadline_ms(), Some(12_000));
        let b2 = take_ready(&mut batcher, 12_000);
        assert_eq!(b2.rows.len(), 1);
        assert_eq!(b2.rows[0].task_id, "B");
        settle_all_rows(&mut batcher, &b2, RowOutcome::Succeeded, 12_100);

        assert_eq!(batcher.next_deadline_ms(), Some(302_500));
        let b3 = take_ready(&mut batcher, 302_500);
        assert_eq!(b3.rows.len(), 1);
        assert_eq!(b3.rows[0].task_id, "C");
    }

    #[test]
    fn superseded_keeps_cadence_on_same_version_urgent_and_resets_on_newer_version()
     {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 8_000);
        let b1 = take_ready(&mut batcher, 10_000);
        settle_all_rows(&mut batcher, &b1, RowOutcome::Superseded, 10_000);
        assert_eq!(batcher.next_deadline_ms(), Some(12_000));

        // Same-version urgent merges without breaking the 2s superseded timer.
        batcher.record(
            "A",
            TaskVersion::new(1, 0),
            TaskChange::WaitingApproval,
            11_000,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(12_000));

        // Still taken over at 12_000 -> reschedules +10s to 22_000 while keeping merged changes.
        assert_eq!(batcher.try_take(12_000, |_| true), None);
        assert_eq!(batcher.next_deadline_ms(), Some(22_000));
        assert_eq!(
            batcher.pending[0].changes,
            vec![TaskChange::Report, TaskChange::WaitingApproval]
        );

        // Newer version replaces superseded old identity cleanly.
        assert_eq!(
            batcher.record(
                "A",
                TaskVersion::new(2, 0),
                progress("rev 2"),
                15_000
            ),
            RecordOutcome::Accepted
        );
        assert_eq!(batcher.next_deadline_ms(), Some(75_000));
        let b2 = take_ready(&mut batcher, 75_000);
        assert_eq!(b2.rows[0].version, TaskVersion::new(2, 0));
        assert_eq!(b2.rows[0].changes, vec![progress("rev 2")]);
    }

    #[test]
    fn normal_row_upgraded_to_soon_or_urgent_preserves_first_dirty_since() {
        // Normal -> link-hint progress: since stays 1_000 -> due at 3_000.
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), progress("step 1"), 1_000);
        assert_eq!(batcher.next_deadline_ms(), Some(61_000));
        batcher.record(
            "A",
            TaskVersion::new(1, 0),
            progress("https://example.com/live"),
            2_500,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(3_000));
        assert_eq!(batcher.try_take(2_999, |_| false), None);
        let b1 = take_ready(&mut batcher, 3_000);
        assert_eq!(b1.rows[0].since_ms, 1_000);

        // Normal at 1_000 -> Urgent at 5_000: since + 2_000 = 3_000 <= 5_000 -> ready immediately.
        let mut batcher2 = TaskEventBatcher::new();
        batcher2.record("B", TaskVersion::new(1, 0), progress("step 1"), 1_000);
        batcher2.record("B", TaskVersion::new(1, 0), TaskChange::Report, 5_000);
        assert_eq!(batcher2.next_deadline_ms(), Some(3_000));
        let b2 = take_ready(&mut batcher2, 5_000);
        assert_eq!(b2.rows[0].since_ms, 1_000);
        assert!(b2.rows[0].changes.contains(&TaskChange::Report));
    }

    #[test]
    fn silence_advances_version_high_water_so_stale_version_cannot_resurrect_after_expiry()
     {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), progress("v1"), 0);
        batcher.silence(["A"], 1_000);

        // v2 arrives during silence -> suppressed, but high-water moves to (2, 0).
        assert_eq!(
            batcher.record("A", TaskVersion::new(2, 0), progress("v2"), 50_000),
            RecordOutcome::IgnoredSilenced
        );
        // After expiry at 301_000, stale v1 must be rejected while v2 is accepted.
        assert_eq!(
            batcher.record(
                "A",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                301_000
            ),
            RecordOutcome::IgnoredStaleVersion
        );
        assert_eq!(
            batcher.record(
                "A",
                TaskVersion::new(2, 0),
                progress("v2 fresh"),
                301_000
            ),
            RecordOutcome::Accepted
        );
    }

    #[test]
    fn direct_urgent_failure_enters_5min_backoff_and_not_started_reverts_batch_gap()
     {
        let mut batcher = TaskEventBatcher::new();
        batcher.record("A", TaskVersion::new(1, 0), TaskChange::Report, 0);
        let b1 = take_ready(&mut batcher, 2_000);
        settle_all_rows(&mut batcher, &b1, RowOutcome::NotStarted, 2_100);

        // Direct urgent failure -> 5-min backoff, NOT interruptible by another urgent.
        assert_eq!(batcher.next_deadline_ms(), Some(302_100));
        batcher.record(
            "A",
            TaskVersion::new(1, 0),
            TaskChange::WaitingApproval,
            2_500,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(302_100));

        // Because b1 never started, an unrelated fresh urgent B is NOT blocked by a 10s gap.
        batcher.record("B", TaskVersion::new(1, 0), TaskChange::Report, 3_000);
        assert_eq!(batcher.next_deadline_ms(), Some(5_000));
        let b2 = take_ready(&mut batcher, 5_000);
        assert_eq!(b2.rows.len(), 1);
        assert_eq!(b2.rows[0].task_id, "B");
    }

    #[test]
    fn saturating_clock_near_u64_max_never_overflows() {
        let mut batcher = TaskEventBatcher::new();
        let near_max = u64::MAX - 500;
        assert_eq!(
            batcher.record(
                "M",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                near_max
            ),
            RecordOutcome::Accepted
        );
        assert_eq!(batcher.next_deadline_ms(), Some(u64::MAX));
        let b1 = take_ready(&mut batcher, u64::MAX);
        settle_all_rows(&mut batcher, &b1, RowOutcome::Superseded, u64::MAX);
        assert_eq!(batcher.next_deadline_ms(), Some(u64::MAX));
        // Still taken over at u64::MAX reaches cap and drops cleanly without looping.
        assert_eq!(batcher.try_take(u64::MAX, |_| true), None);
        assert_eq!(batcher.next_deadline_ms(), None);

        batcher.record(
            "M2",
            TaskVersion::new(1, 0),
            TaskChange::Report,
            near_max,
        );
        let b2 = take_ready(&mut batcher, u64::MAX);
        settle_all_rows(
            &mut batcher,
            &b2,
            RowOutcome::FailedNotApplied,
            u64::MAX,
        );
        assert_eq!(batcher.next_deadline_ms(), Some(u64::MAX));
        batcher.silence(["M2"], u64::MAX);
        assert_eq!(batcher.next_deadline_ms(), None);
    }

    #[test]
    fn completed_task_version_and_expired_silence_caches_stay_bounded() {
        let mut batcher = TaskEventBatcher::new();

        // Keep an active backed-off task and an active silenced task while hundreds complete.
        batcher.record(
            "active-backed-off",
            TaskVersion::new(2, 0),
            TaskChange::Report,
            0,
        );
        let temp_silenced: Vec<String> =
            (0..20).map(|i| format!("temp-silenced-{i}")).collect();
        batcher.silence(&temp_silenced, 0);
        let b0 = take_ready(&mut batcher, 2_000);
        settle_all_rows(&mut batcher, &b0, RowOutcome::FailedNotApplied, 2_000);

        batcher.record(
            "active-silenced",
            TaskVersion::new(2, 0),
            TaskChange::Report,
            3_000,
        );
        batcher.silence(["active-silenced"], 3_000);

        // Complete MAX_COMPLETED_VERSION_CACHE + 64 tasks across 10 batches.
        let batch_size = 32;
        let total_done = MAX_COMPLETED_VERSION_CACHE + 64;
        for batch_idx in 0..(total_done / batch_size) {
            let start = batch_idx * batch_size;
            let take_at = 20_000 + (batch_idx as u64) * MIN_BATCH_GAP_MS;
            for offset in 0..batch_size {
                let id = format!("done-{}", start + offset);
                batcher.record(
                    id,
                    TaskVersion::new(2, 0),
                    TaskChange::Report,
                    take_at - 2_000,
                );
            }
            let snap = take_ready(&mut batcher, take_at);
            assert_eq!(snap.rows.len(), batch_size);
            settle_all_rows(
                &mut batcher,
                &snap,
                RowOutcome::Succeeded,
                take_at,
            );
        }

        // Completed version cache stays bounded while active tasks stay protected.
        assert_eq!(
            batcher.highest_versions.len(),
            MAX_COMPLETED_VERSION_CACHE + 2
        );
        assert!(!batcher.highest_versions.contains_key("done-0"));
        let newest_done = format!("done-{}", total_done - 1);
        assert_eq!(
            batcher.record(
                newest_done,
                TaskVersion::new(1, 0),
                TaskChange::Report,
                115_000
            ),
            RecordOutcome::IgnoredStaleVersion
        );
        assert_eq!(
            batcher.record(
                "active-backed-off",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                115_000,
            ),
            RecordOutcome::IgnoredStaleVersion
        );
        assert_eq!(
            batcher.record(
                "active-silenced",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                115_000,
            ),
            RecordOutcome::IgnoredStaleVersion
        );

        // Expire all silences and verify in-flight task protection + silence table cleanup.
        batcher.record(
            "active-inflight",
            TaskVersion::new(2, 0),
            TaskChange::Report,
            305_000,
        );
        let inflight = take_ready(&mut batcher, 307_000);
        assert!(batcher.silenced_until.is_empty());
        assert_eq!(batcher.in_flight_batch(), Some(inflight.batch_id));

        let extra: Vec<String> =
            (0..300).map(|i| format!("extra-{i}")).collect();
        for id in &extra {
            batcher.record(
                id.clone(),
                TaskVersion::new(2, 0),
                TaskChange::Report,
                307_100,
            );
        }
        batcher.silence(&extra, 307_100);

        // After extra silences expire, pruning reclaims them and keeps active-inflight protected.
        batcher.record(
            "trigger",
            TaskVersion::new(1, 0),
            TaskChange::Report,
            608_000,
        );
        assert!(batcher.silenced_until.is_empty());
        assert_eq!(
            batcher.highest_versions.len(),
            MAX_COMPLETED_VERSION_CACHE + 3
        );
        assert_eq!(
            batcher.record(
                "active-inflight",
                TaskVersion::new(1, 0),
                TaskChange::Report,
                608_000,
            ),
            RecordOutcome::IgnoredStaleVersion
        );
    }

    #[test]
    fn queued_batch_readiness_respects_gap_and_stale_batch_cannot_settle_next()
    {
        let mut batcher = TaskEventBatcher::new();
        assert_eq!(
            batcher.record("B", TaskVersion::new(1, 0), TaskChange::Report, 0),
            RecordOutcome::Accepted
        );
        let b1 = take_ready(&mut batcher, SHORT_DELAY_MS);
        assert_eq!(
            batcher.record(
                "B",
                TaskVersion::new(1, 1),
                TaskChange::Report,
                2_100
            ),
            RecordOutcome::Accepted
        );
        assert_eq!(batcher.next_deadline_ms(), None);
        assert_eq!(
            batcher.min_next_batch_ms(),
            SHORT_DELAY_MS + MIN_BATCH_GAP_MS
        );
        assert_eq!(
            batcher.next_queued_batch_ms(),
            Some(SHORT_DELAY_MS + MIN_BATCH_GAP_MS)
        );
        assert!(!batcher.has_ready_pending(11_999, |_| false));
        assert!(batcher.has_ready_pending(12_000, |_| false));

        settle_all_rows(&mut batcher, &b1, RowOutcome::Stopped, 12_000);
        let b2 = take_ready(&mut batcher, 12_000);
        assert_ne!(b2.batch_id, b1.batch_id);
        assert_eq!(b2.rows[0].version, TaskVersion::new(1, 1));
        assert_eq!(
            batcher.settle_row(b1.batch_id, "B", RowOutcome::Succeeded, 12_050),
            SettleRowResult::StaleBatch
        );
        assert_eq!(batcher.in_flight_batch(), Some(b2.batch_id));
    }
}
