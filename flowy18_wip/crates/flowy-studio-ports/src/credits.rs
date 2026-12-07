//! Explicit account-data and Progress Board billing states.
//!
//! Unknown or unavailable data is never represented as a zero balance.

use std::collections::BTreeMap;
use std::sync::Arc;

use flowy_agent::SessionTurnUsageIndex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CreditsViewState {
    Loading,
    Ready {
        total: u64,
        free: Option<u64>,
        daily: Option<u64>,
    },
    #[default]
    Unavailable,
    Error,
}

impl CreditsViewState {
    #[must_use]
    pub fn format_label(&self, localize: impl Fn(&str) -> String) -> String {
        match self {
            Self::Loading => localize("credits.loading"),
            Self::Ready { total, .. } => grouped(*total),
            Self::Unavailable => localize("credits.unavailable"),
            Self::Error => localize("credits.error"),
        }
    }
}

#[must_use]
pub fn grouped(value: u64) -> String {
    let raw = value.to_string();
    let mut out = String::new();
    for (index, ch) in raw.chars().rev().enumerate() {
        if index > 0 && index.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Four-tier honest billing capability model for the Progress Board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BillingMode {
    /// Signed in with a Flowy cloud JWT: full billing, check-in, charts, ledger, and turn usage.
    FlowyCloudJwt,
    /// Authenticated with a `flowy-` prefixed user API key: balance-only (`authKey` middleware).
    FlowyApiKey,
    /// Third-party / BYOK LLM provider: no Flowy billing endpoints; local activity only.
    CustomThirdPartyKey { provider: String },
    /// No active Flowy session or API key.
    #[default]
    SignedOut,
}

impl BillingMode {
    #[must_use]
    pub const fn supports_full_billing(&self) -> bool {
        matches!(self, Self::FlowyCloudJwt)
    }

    #[must_use]
    pub const fn supports_balance(&self) -> bool {
        matches!(self, Self::FlowyCloudJwt | Self::FlowyApiKey)
    }

    #[must_use]
    pub const fn supports_auto_checkin(&self) -> bool {
        matches!(self, Self::FlowyCloudJwt)
    }
}

/// Time-bucket granularity for credit consumption charts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConsumptionDim {
    #[default]
    Day,
    Week,
    Month,
}

/// Explicit loading lifecycle for remote cloud sections; never fabricates empty
/// or zero values while loading, unavailable, or failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RemoteLoadState<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Unavailable,
    Error,
}

impl<T> RemoteLoadState<T> {
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    #[must_use]
    pub const fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    #[must_use]
    pub const fn data(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            Self::Idle | Self::Loading | Self::Unavailable | Self::Error => {
                None
            }
        }
    }
}

/// Lifecycle of the automatic daily check-in for [`BillingMode::FlowyCloudJwt`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AutoCheckinState {
    #[default]
    Idle,
    InFlight,
    Completed {
        credits_granted: i64,
        checked_at: Option<String>,
        already_checked: bool,
    },
    Failed,
}

/// One checked-in calendar day for the Board monthly attendance calendar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckinDayEntry {
    pub date: String,
    pub day: u32,
    pub day_key: i64,
    pub check_in_at: Option<String>,
    pub granted_points: i64,
}

/// One time-series point on the Board consumption chart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsumptionPoint {
    pub bucket: String,
    pub consumed: i64,
}

/// Time-series credit consumption payload for one [`ConsumptionDim`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsumptionSeries {
    pub dim: ConsumptionDim,
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    pub total: i64,
    pub points: Vec<ConsumptionPoint>,
}

/// One credit batch bucket inside [`UsageTypeSummary`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageBucketSummary {
    pub expire_at: Option<String>,
    pub total: i64,
    pub used: i64,
    pub remaining: i64,
    pub team_id: i64,
    pub period_id: i64,
    pub source_code: Option<String>,
    pub expired: bool,
    pub forfeited: i64,
}

/// Source-grouped credit usage item for the Board breakdown chart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageTypeSummary {
    pub kind: String,
    pub title: String,
    pub title_en: String,
    pub title_ja: String,
    pub total: i64,
    pub used: i64,
    pub remaining: i64,
    pub buckets: Vec<UsageBucketSummary>,
}

/// Spendable usage breakdown plus `FlowyClaw` PR #712 expired-bucket audit totals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageByTypeSnapshot {
    pub server_time: Option<String>,
    pub include_team_seat: bool,
    pub balance: Option<i64>,
    pub spendable: Vec<UsageTypeSummary>,
    pub expired_audit: Vec<UsageTypeSummary>,
    pub expired_bucket_count: usize,
    pub expired_used_total: i64,
    pub expired_forfeited_total: i64,
}

/// One credit ledger transaction row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerEntry {
    pub id: i64,
    pub delta: i64,
    pub reason: String,
    pub explanation: String,
    pub explanation_en: String,
    pub explanation_ja: String,
    pub occurred_at: Option<String>,
    pub expire_at: Option<String>,
}

/// Paginated ledger snapshot shown on the Board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerSnapshot {
    pub balance: Option<i64>,
    pub total: i64,
    pub entries: Vec<LedgerEntry>,
}

/// One cloud model call record (`GET /model/calls`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelCallEntry {
    pub chat_id: i64,
    pub model_name: String,
    pub channel_model_id: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cache_tokens: i64,
    pub credit_consumed: i64,
    pub created_at: Option<String>,
}

/// Paginated cloud model call snapshot shown on the Board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelCallsSnapshot {
    pub total: i64,
    pub entries: Vec<ModelCallEntry>,
}

/// One model call entry inside a per-turn credit usage breakdown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCallEntry {
    pub chat_id: i64,
    pub model_name: String,
    pub channel_model_id: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cache_tokens: i64,
    pub credit_consumed: i64,
    pub call_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

/// Aggregated cloud credit consumption for a single tracked `turn_id`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCreditsUsage {
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub call_count: usize,
    pub credits_consumed: i64,
    #[serde(default)]
    pub calls: Vec<TurnCallEntry>,
}

/// Explicit lifecycle state for one tracked `turn_id`'s cloud credit lookup.
///
/// Illegal combinations (simultaneously loading and errored, or mistaking an
/// in-flight snapshot for an immutable settled row) are unrepresentable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnUsageEntry {
    /// Cloud lookup is in flight; retains any prior usage to avoid UI flicker.
    Loading { previous: Option<TurnCreditsUsage> },
    /// Partial or pending-settlement usage fetched while a turn was active or
    /// awaiting delayed cloud billing confirmation; never persisted to disk.
    Provisional(TurnCreditsUsage),
    /// Immutable post-settlement usage confirmed after the turn finished.
    Settled(TurnCreditsUsage),
    /// Lookup failed; retains any prior usage and awaits manual or re-entry retry.
    Failed { previous: Option<TurnCreditsUsage> },
}

impl TurnUsageEntry {
    #[must_use]
    pub const fn usage(&self) -> Option<&TurnCreditsUsage> {
        match self {
            Self::Provisional(usage) | Self::Settled(usage) => Some(usage),
            Self::Loading { previous } | Self::Failed { previous } => {
                previous.as_ref()
            }
        }
    }

    #[must_use]
    pub const fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    #[must_use]
    pub const fn is_provisional(&self) -> bool {
        matches!(self, Self::Provisional(_))
    }

    #[must_use]
    pub const fn is_settled(&self) -> bool {
        matches!(self, Self::Settled(_))
    }

    #[must_use]
    pub const fn is_failed(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    fn into_previous(self) -> Option<TurnCreditsUsage> {
        match self {
            Self::Provisional(usage) | Self::Settled(usage) => Some(usage),
            Self::Loading { previous } | Self::Failed { previous } => previous,
        }
    }
}

/// Revisioned per-account cache of per-turn cloud credit attribution states.
///
/// Stored behind an `Arc` inside [`BoardCreditsSnapshot`] so cloning board
/// snapshots on UI frames is O(1) while [`Self::revision`] tracks mutations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnUsageCache {
    revision: u64,
    entries: BTreeMap<String, TurnUsageEntry>,
}

impl TurnUsageCache {
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub fn get(&self, turn_id: &str) -> Option<&TurnUsageEntry> {
        self.entries.get(turn_id)
    }

    #[must_use]
    pub fn usage(&self, turn_id: &str) -> Option<&TurnCreditsUsage> {
        self.entries.get(turn_id).and_then(TurnUsageEntry::usage)
    }

    #[must_use]
    pub fn is_loading(&self, turn_id: &str) -> bool {
        self.entries
            .get(turn_id)
            .is_some_and(TurnUsageEntry::is_loading)
    }

    #[must_use]
    pub fn is_settled(&self, turn_id: &str) -> bool {
        self.entries
            .get(turn_id)
            .is_some_and(TurnUsageEntry::is_settled)
    }

    #[must_use]
    pub fn is_failed(&self, turn_id: &str) -> bool {
        self.entries
            .get(turn_id)
            .is_some_and(TurnUsageEntry::is_failed)
    }

    /// Iterates only confirmed [`TurnUsageEntry::Settled`] entries for local
    /// durable persistence.
    pub fn settled_entries(
        &self,
    ) -> impl Iterator<Item = (&str, &TurnCreditsUsage)> {
        self.entries
            .iter()
            .filter_map(|(turn_id, entry)| match entry {
                TurnUsageEntry::Settled(usage) => {
                    Some((turn_id.as_str(), usage))
                }
                TurnUsageEntry::Loading { .. }
                | TurnUsageEntry::Provisional(_)
                | TurnUsageEntry::Failed { .. } => None,
            })
    }

    /// Reports whether `turn_id` should be queued for a cloud lookup.
    ///
    /// - `Settled` turns never re-fetch on automatic sync (0 network cost).
    /// - `Provisional` turns re-fetch when the turn exits `active_turn_ids` or
    ///   when local `observed_llm_calls` outgrows the last snapshot (live
    ///   mid-turn updates without polling timers).
    /// - `Failed` turns only re-fetch when `retry_failed` is requested (e.g.
    ///   explicit session open or user click), avoiding offline retry storms.
    #[must_use]
    pub fn needs_fetch(
        &self,
        turn_id: &str,
        is_active: bool,
        observed_llm_calls: usize,
        retry_failed: bool,
    ) -> bool {
        match self.entries.get(turn_id) {
            None => true,
            Some(TurnUsageEntry::Loading { .. })
            | Some(TurnUsageEntry::Settled(_)) => false,
            Some(TurnUsageEntry::Provisional(usage)) => {
                !is_active || observed_llm_calls > usage.call_count
            }
            Some(TurnUsageEntry::Failed { .. }) => retry_failed,
        }
    }

    pub fn mark_loading(&mut self, turn_id: String) -> bool {
        if self.is_loading(&turn_id) {
            return false;
        }
        let previous = self
            .entries
            .remove(&turn_id)
            .and_then(TurnUsageEntry::into_previous);
        self.entries
            .insert(turn_id, TurnUsageEntry::Loading { previous });
        self.bump_revision();
        true
    }

    pub fn apply_provisional(&mut self, usage: TurnCreditsUsage) -> bool {
        let turn_id = usage.turn_id.clone();
        let next = TurnUsageEntry::Provisional(usage);
        if self.entries.get(&turn_id) == Some(&next) {
            return false;
        }
        self.entries.insert(turn_id, next);
        self.bump_revision();
        true
    }

    pub fn apply_settled(&mut self, usage: TurnCreditsUsage) -> bool {
        let turn_id = usage.turn_id.clone();
        let next = TurnUsageEntry::Settled(usage);
        if self.entries.get(&turn_id) == Some(&next) {
            return false;
        }
        self.entries.insert(turn_id, next);
        self.bump_revision();
        true
    }

    pub fn mark_failed(&mut self, turn_id: String) -> bool {
        if self.is_failed(&turn_id) {
            return false;
        }
        let previous = self
            .entries
            .remove(&turn_id)
            .and_then(TurnUsageEntry::into_previous);
        self.entries
            .insert(turn_id, TurnUsageEntry::Failed { previous });
        self.bump_revision();
        true
    }

    /// Unsticks a `Loading` entry (e.g. after generation drop) by restoring any
    /// prior usage as `Provisional` or removing the empty placeholder.
    pub fn clear_loading(&mut self, turn_id: &str) -> bool {
        if !self.is_loading(turn_id) {
            return false;
        }
        let previous = self
            .entries
            .remove(turn_id)
            .and_then(TurnUsageEntry::into_previous);
        if let Some(prev) = previous {
            self.entries
                .insert(turn_id.to_owned(), TurnUsageEntry::Provisional(prev));
        }
        self.bump_revision();
        true
    }

    /// Hydrates persisted `Settled` rows from local disk storage on startup or
    /// sign-in. Returns the number of newly inserted or updated entries.
    pub fn hydrate_settled(
        &mut self,
        entries: impl IntoIterator<Item = TurnCreditsUsage>,
    ) -> usize {
        let mut applied = 0_usize;
        for usage in entries {
            let turn_id = usage.turn_id.trim();
            if turn_id.is_empty() {
                continue;
            }
            let key = turn_id.to_owned();
            let next = TurnUsageEntry::Settled(usage);
            if self.entries.get(&key) == Some(&next) {
                continue;
            }
            self.entries.insert(key, next);
            applied = applied.saturating_add(1);
        }
        if applied > 0 {
            self.bump_revision();
        }
        applied
    }

    pub fn clear(&mut self) {
        if !self.entries.is_empty() {
            self.entries.clear();
            self.bump_revision();
        }
    }

    const fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

/// Honesty classification for a session's aggregated cloud credit total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionCreditsCompleteness {
    /// Every tracked turn is `Settled`, none are active, and no legacy
    /// untracked turns exist.
    Complete,
    /// One or more tracked turns are still active, loading, provisional, or
    /// uncached; the displayed sum is an in-progress lower bound (`N+`).
    Syncing,
    /// No tracked turns are currently in flight, but failed lookups or legacy
    /// untracked turns prevent asserting a complete total.
    PartialWithErrors,
}

/// Single-source session credit aggregation shared by Single-Session Board and
/// Global Multi-Task Board views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionCreditsSummary {
    pub total_credits: u64,
    pub total_calls: usize,
    pub settled_turns: usize,
    pub loaded_turns: usize,
    pub total_tracked_turns: usize,
    pub pending_turns: usize,
    pub failed_turns: usize,
    pub has_active_turns: bool,
    pub untracked_turn_count: usize,
    pub completeness: SessionCreditsCompleteness,
}

/// Aggregates a session's tracked turn usage from [`TurnUsageCache`] using one
/// consistent completeness contract across Single-Session and Global boards.
#[must_use]
pub fn summarize_session_credits(
    index: &SessionTurnUsageIndex,
    cache: &TurnUsageCache,
) -> SessionCreditsSummary {
    let mut total_credits = 0_u64;
    let mut total_calls = 0_usize;
    let mut settled_turns = 0_usize;
    let mut loaded_turns = 0_usize;
    let mut pending_turns = 0_usize;
    let mut failed_turns = 0_usize;
    let mut has_active_turns = false;

    for tid in &index.tracked_turn_ids {
        let is_active = index.is_turn_active(tid);
        if is_active {
            has_active_turns = true;
        }
        match cache.get(tid) {
            Some(TurnUsageEntry::Settled(usage)) => {
                total_credits = total_credits.saturating_add(
                    u64::try_from(usage.credits_consumed.max(0)).unwrap_or(0),
                );
                total_calls = total_calls.saturating_add(usage.call_count);
                loaded_turns = loaded_turns.saturating_add(1);
                if is_active {
                    pending_turns = pending_turns.saturating_add(1);
                } else {
                    settled_turns = settled_turns.saturating_add(1);
                }
            }
            Some(TurnUsageEntry::Provisional(usage)) => {
                total_credits = total_credits.saturating_add(
                    u64::try_from(usage.credits_consumed.max(0)).unwrap_or(0),
                );
                total_calls = total_calls.saturating_add(usage.call_count);
                loaded_turns = loaded_turns.saturating_add(1);
                pending_turns = pending_turns.saturating_add(1);
            }
            Some(TurnUsageEntry::Loading { previous }) => {
                if let Some(usage) = previous {
                    total_credits = total_credits.saturating_add(
                        u64::try_from(usage.credits_consumed.max(0))
                            .unwrap_or(0),
                    );
                    total_calls = total_calls.saturating_add(usage.call_count);
                    loaded_turns = loaded_turns.saturating_add(1);
                }
                pending_turns = pending_turns.saturating_add(1);
            }
            Some(TurnUsageEntry::Failed { previous }) => {
                if let Some(usage) = previous {
                    total_credits = total_credits.saturating_add(
                        u64::try_from(usage.credits_consumed.max(0))
                            .unwrap_or(0),
                    );
                    total_calls = total_calls.saturating_add(usage.call_count);
                    loaded_turns = loaded_turns.saturating_add(1);
                }
                failed_turns = failed_turns.saturating_add(1);
            }
            None => {
                pending_turns = pending_turns.saturating_add(1);
            }
        }
    }

    let total_tracked_turns = index.tracked_turn_ids.len();
    let completeness =
        if total_tracked_turns == 0 && index.untracked_turn_count == 0 {
            SessionCreditsCompleteness::Complete
        } else if pending_turns > 0 || has_active_turns {
            SessionCreditsCompleteness::Syncing
        } else if failed_turns > 0 || index.untracked_turn_count > 0 {
            SessionCreditsCompleteness::PartialWithErrors
        } else {
            SessionCreditsCompleteness::Complete
        };

    SessionCreditsSummary {
        total_credits,
        total_calls,
        settled_turns,
        loaded_turns,
        total_tracked_turns,
        pending_turns,
        failed_turns,
        has_active_turns,
        untracked_turn_count: index.untracked_turn_count,
        completeness,
    }
}

/// Pure UI-bound snapshot of cloud billing, daily check-in, consumption series,
/// ledger, model calls, and per-turn usage for the Progress Board.
#[derive(Clone, Debug, Eq)]
pub struct BoardCreditsSnapshot {
    pub billing_mode: BillingMode,
    pub balance: CreditsViewState,
    pub checkin_state: AutoCheckinState,
    pub checkin_month: String,
    pub checkin_days: RemoteLoadState<Vec<CheckinDayEntry>>,
    pub total_checkin_days: Option<i64>,
    pub consumption_day: RemoteLoadState<ConsumptionSeries>,
    pub consumption_week: RemoteLoadState<ConsumptionSeries>,
    pub consumption_month: RemoteLoadState<ConsumptionSeries>,
    pub usage_by_type: RemoteLoadState<UsageByTypeSnapshot>,
    pub ledger: RemoteLoadState<LedgerSnapshot>,
    pub model_calls: RemoteLoadState<ModelCallsSnapshot>,
    pub turn_usage: Arc<TurnUsageCache>,
}

impl PartialEq for BoardCreditsSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.billing_mode == other.billing_mode
            && self.balance == other.balance
            && self.checkin_state == other.checkin_state
            && self.checkin_month == other.checkin_month
            && self.checkin_days == other.checkin_days
            && self.total_checkin_days == other.total_checkin_days
            && self.consumption_day == other.consumption_day
            && self.consumption_week == other.consumption_week
            && self.consumption_month == other.consumption_month
            && self.usage_by_type == other.usage_by_type
            && self.ledger == other.ledger
            && self.model_calls == other.model_calls
            && (Arc::ptr_eq(&self.turn_usage, &other.turn_usage)
                || self.turn_usage == other.turn_usage)
    }
}

impl Default for BoardCreditsSnapshot {
    fn default() -> Self {
        let mut snapshot = Self {
            billing_mode: BillingMode::SignedOut,
            balance: CreditsViewState::Unavailable,
            checkin_state: AutoCheckinState::Idle,
            checkin_month: String::new(),
            checkin_days: RemoteLoadState::Unavailable,
            total_checkin_days: None,
            consumption_day: RemoteLoadState::Unavailable,
            consumption_week: RemoteLoadState::Unavailable,
            consumption_month: RemoteLoadState::Unavailable,
            usage_by_type: RemoteLoadState::Unavailable,
            ledger: RemoteLoadState::Unavailable,
            model_calls: RemoteLoadState::Unavailable,
            turn_usage: Arc::new(TurnUsageCache::default()),
        };
        snapshot.reset_for_mode(BillingMode::SignedOut);
        snapshot
    }
}

impl BoardCreditsSnapshot {
    /// Returns a copy-on-write mutable handle to [`Self::turn_usage`].
    pub fn turn_usage_mut(&mut self) -> &mut TurnUsageCache {
        Arc::make_mut(&mut self.turn_usage)
    }

    /// Clears all account-scoped data and transitions cleanly into `mode`.
    /// Never leaves prior account data or fabricated zeros behind.
    pub fn reset_for_mode(&mut self, mode: BillingMode) {
        let jwt_section = if mode.supports_full_billing() {
            RemoteLoadState::Idle
        } else {
            RemoteLoadState::Unavailable
        };
        self.billing_mode = mode;
        self.balance = CreditsViewState::Unavailable;
        self.checkin_state = AutoCheckinState::Idle;
        self.checkin_month.clear();
        self.checkin_days = if self.billing_mode.supports_full_billing() {
            RemoteLoadState::Idle
        } else {
            RemoteLoadState::Unavailable
        };
        self.total_checkin_days = None;
        self.consumption_day = jwt_section.clone();
        self.consumption_week = jwt_section.clone();
        self.consumption_month = jwt_section;
        self.usage_by_type = if self.billing_mode.supports_full_billing() {
            RemoteLoadState::Idle
        } else {
            RemoteLoadState::Unavailable
        };
        self.ledger = if self.billing_mode.supports_full_billing() {
            RemoteLoadState::Idle
        } else {
            RemoteLoadState::Unavailable
        };
        self.model_calls = if self.billing_mode.supports_full_billing() {
            RemoteLoadState::Idle
        } else {
            RemoteLoadState::Unavailable
        };
        if !self.turn_usage.is_empty() {
            self.turn_usage_mut().clear();
        }
    }

    #[must_use]
    pub const fn consumption_for(
        &self,
        dim: ConsumptionDim,
    ) -> &RemoteLoadState<ConsumptionSeries> {
        match dim {
            ConsumptionDim::Day => &self.consumption_day,
            ConsumptionDim::Week => &self.consumption_week,
            ConsumptionDim::Month => &self.consumption_month,
        }
    }

    pub fn set_consumption(
        &mut self,
        dim: ConsumptionDim,
        state: RemoteLoadState<ConsumptionSeries>,
    ) {
        match dim {
            ConsumptionDim::Day => self.consumption_day = state,
            ConsumptionDim::Week => self.consumption_week = state,
            ConsumptionDim::Month => self.consumption_month = state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_error_loading_and_real_zero_are_distinct_across_localizers()
    {
        type Localizer = fn(&str) -> String;
        let localizers: [(&str, Localizer); 2] = [
            ("en", |key| match key {
                "credits.loading" => "Loading...".into(),
                "credits.unavailable" => "Unavailable".into(),
                "credits.error" => "Error".into(),
                other => other.to_owned(),
            }),
            ("zh-CN", |key| match key {
                "credits.loading" => "加载中…".into(),
                "credits.unavailable" => "不可用".into(),
                "credits.error" => "获取失败".into(),
                other => other.to_owned(),
            }),
        ];
        for (locale, localize) in localizers {
            let states = [
                CreditsViewState::Unavailable,
                CreditsViewState::Error,
                CreditsViewState::Loading,
                CreditsViewState::Ready {
                    total: 0,
                    free: Some(0),
                    daily: None,
                },
            ];
            let labels: Vec<_> = states
                .iter()
                .map(|state| state.format_label(localize))
                .collect();
            assert_eq!(labels[3], "0");
            for (i, label) in labels.iter().enumerate() {
                assert!(!label.starts_with("credits."), "{locale}");
                assert!(
                    labels
                        .iter()
                        .enumerate()
                        .all(|(j, other)| i == j || label != other)
                );
            }
        }
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn board_credits_snapshot_transitions_honestly_across_all_four_billing_modes()
     {
        let mut snap = BoardCreditsSnapshot::default();
        assert_eq!(snap.billing_mode, BillingMode::SignedOut);
        assert_eq!(snap.balance, CreditsViewState::Unavailable);
        assert_eq!(snap.total_checkin_days, None);
        assert_eq!(snap.consumption_day, RemoteLoadState::Unavailable);
        assert_eq!(snap.usage_by_type, RemoteLoadState::Unavailable);

        // Transition to FlowyCloudJwt: sections reset to Idle (never fake 0s).
        snap.reset_for_mode(BillingMode::FlowyCloudJwt);
        assert!(snap.billing_mode.supports_full_billing());
        assert!(snap.billing_mode.supports_balance());
        assert!(snap.billing_mode.supports_auto_checkin());
        assert_eq!(snap.balance, CreditsViewState::Unavailable);
        assert_eq!(snap.consumption_day, RemoteLoadState::Idle);
        assert_eq!(snap.usage_by_type, RemoteLoadState::Idle);
        assert_eq!(snap.ledger, RemoteLoadState::Idle);
        assert_eq!(snap.model_calls, RemoteLoadState::Idle);

        // Populate account data then switch to FlowyApiKey (balance-only).
        snap.balance = CreditsViewState::Ready {
            total: 9_800,
            free: None,
            daily: None,
        };
        snap.total_checkin_days = Some(12);
        snap.checkin_state = AutoCheckinState::Completed {
            credits_granted: 200,
            checked_at: Some("2026-03-11T08:00:00+08:00".into()),
            already_checked: false,
        };
        snap.turn_usage_mut().apply_settled(TurnCreditsUsage {
            turn_id: "turn-1".into(),
            session_id: Some("s-1".into()),
            call_count: 1,
            credits_consumed: 45,
            calls: Vec::new(),
        });

        snap.reset_for_mode(BillingMode::FlowyApiKey);
        assert!(!snap.billing_mode.supports_full_billing());
        assert!(snap.billing_mode.supports_balance());
        assert!(!snap.billing_mode.supports_auto_checkin());
        assert_eq!(snap.balance, CreditsViewState::Unavailable);
        assert_eq!(snap.total_checkin_days, None);
        assert_eq!(snap.checkin_state, AutoCheckinState::Idle);
        assert_eq!(snap.consumption_day, RemoteLoadState::Unavailable);
        assert_eq!(snap.checkin_days, RemoteLoadState::Unavailable);
        assert_eq!(snap.ledger, RemoteLoadState::Unavailable);
        assert_eq!(snap.model_calls, RemoteLoadState::Unavailable);
        assert_eq!(snap.turn_usage.len(), 0);

        // CustomThirdPartyKey clears everything and disables Flowy billing.
        snap.reset_for_mode(BillingMode::CustomThirdPartyKey {
            provider: "openai".into(),
        });
        assert!(!snap.billing_mode.supports_full_billing());
        assert!(!snap.billing_mode.supports_balance());
        assert!(!snap.billing_mode.supports_auto_checkin());
        assert_eq!(snap.balance, CreditsViewState::Unavailable);
        assert_eq!(snap.consumption_month, RemoteLoadState::Unavailable);
    }

    #[test]
    fn turn_usage_cache_state_machine_handles_provisional_mid_flight_settled_and_failed_transitions()
     {
        let mut cache = TurnUsageCache::default();
        assert_eq!(cache.revision(), 0);
        assert!(cache.needs_fetch("t2", true, 0, false));

        // 1. Loading deduplicates concurrent fetches and advances revision once.
        assert!(cache.mark_loading("t2".into()));
        let rev1 = cache.revision();
        assert!(!cache.mark_loading("t2".into()));
        assert_eq!(cache.revision(), rev1);
        assert!(!cache.needs_fetch("t2", true, 5, true));

        // 2. Active mid-turn snapshot arrives as Provisional (5 calls / 110 credits).
        let mid_flight = TurnCreditsUsage {
            turn_id: "t2".into(),
            session_id: Some("s-1".into()),
            call_count: 5,
            credits_consumed: 110,
            calls: Vec::new(),
        };
        assert!(cache.apply_provisional(mid_flight.clone()));
        assert!(cache.get("t2").is_some_and(TurnUsageEntry::is_provisional));
        assert_eq!(cache.settled_entries().count(), 0);
        // Same observed call count while active -> no wasted re-fetch.
        assert!(!cache.needs_fetch("t2", true, 5, false));
        // New LLM call observed mid-flight -> event-driven live refresh triggers.
        assert!(cache.needs_fetch("t2", true, 6, false));
        // Turn finishes -> final settlement fetch triggers.
        assert!(cache.needs_fetch("t2", false, 5, false));

        // 3. Re-entering Loading preserves `previous` so UI never flickers back to blank.
        assert!(cache.mark_loading("t2".into()));
        assert_eq!(cache.usage("t2"), Some(&mid_flight));

        // Stale drop unsticks Loading cleanly back to Provisional(previous).
        assert!(cache.clear_loading("t2"));
        assert!(cache.get("t2").is_some_and(TurnUsageEntry::is_provisional));
        assert_eq!(cache.usage("t2"), Some(&mid_flight));

        // 4. Final post-settlement fetch promotes to Settled -> never auto-fetches again.
        let settled = TurnCreditsUsage {
            turn_id: "t2".into(),
            session_id: Some("s-1".into()),
            call_count: 7,
            credits_consumed: 180,
            calls: vec![TurnCallEntry {
                chat_id: 42,
                model_name: "qwen3.8-flash".into(),
                channel_model_id: 9,
                prompt_tokens: 1000,
                completion_tokens: 200,
                cache_tokens: 500,
                credit_consumed: 180,
                call_status: "SUCCESS".into(),
                created_at: Some("2026-12-07T02:19:14Z".into()),
            }],
        };
        assert!(cache.apply_settled(settled.clone()));
        assert!(cache.is_settled("t2"));
        assert_eq!(cache.settled_entries().count(), 1);
        assert!(!cache.needs_fetch("t2", false, 7, true));
        // Even if observed_llm_calls > call_count (e.g. unbilled aborted call), Settled never loops.
        assert!(!cache.needs_fetch("t2", false, 8, true));

        // 5. Failed retains previous usage and respects `retry_failed` to avoid offline storms.
        assert!(cache.mark_failed("t4".into()));
        assert!(cache.is_failed("t4"));
        assert!(!cache.needs_fetch("t4", false, 1, false));
        assert!(cache.needs_fetch("t4", false, 1, true));

        // 6. Compact JSON serde roundtrip + hydrate_settled restores Settled cleanly.
        let json = serde_json::to_vec(&settled).expect("serialize usage");
        let decoded: TurnCreditsUsage =
            serde_json::from_slice(&json).expect("deserialize usage");
        assert_eq!(decoded, settled);
        let mut hydrated = TurnUsageCache::default();
        assert_eq!(hydrated.hydrate_settled([decoded]), 1);
        assert!(hydrated.is_settled("t2"));
        assert_eq!(hydrated.usage("t2"), Some(&settled));
    }

    #[test]
    fn summarize_session_credits_never_masks_missing_provisional_or_legacy_turns_as_complete()
     {
        use flowy_agent::SessionTurnTracking;
        use std::collections::BTreeSet;

        let make_usage =
            |id: &str, calls: usize, credits: i64| TurnCreditsUsage {
                turn_id: id.into(),
                session_id: Some("s-real".into()),
                call_count: calls,
                credits_consumed: credits,
                calls: Vec::new(),
            };

        let mut index = SessionTurnUsageIndex {
            total_turns: 4,
            tracked_turn_ids: vec![
                "t1".into(),
                "t2".into(),
                "t3".into(),
                "t4".into(),
            ],
            untracked_turn_count: 0,
            tracking: SessionTurnTracking::Ready,
            active_turn_ids: BTreeSet::from(["t2".to_owned()]),
            ..SessionTurnUsageIndex::default()
        };
        let mut cache = TurnUsageCache::default();
        cache.apply_settled(make_usage("t1", 2, 30));
        cache.apply_provisional(make_usage("t2", 5, 110));
        cache.apply_settled(make_usage("t3", 2, 20));
        // t4 is missing (not yet fetched) -> reproduces user's exact 160 vs 260 bug!

        let syncing = summarize_session_credits(&index, &cache);
        assert_eq!(syncing.total_credits, 160);
        assert_eq!(syncing.total_calls, 9);
        assert_eq!(syncing.loaded_turns, 3);
        assert_eq!(syncing.settled_turns, 2);
        assert_eq!(syncing.total_tracked_turns, 4);
        assert_eq!(syncing.pending_turns, 2); // provisional t2 + missing t4
        assert!(syncing.has_active_turns);
        assert_eq!(syncing.completeness, SessionCreditsCompleteness::Syncing);

        // Settle t2 (7 calls / 180) and mark t4 failed -> PartialWithErrors (never Complete).
        index.active_turn_ids.clear();
        cache.apply_settled(make_usage("t2", 7, 180));
        cache.mark_failed("t4".into());
        let failed = summarize_session_credits(&index, &cache);
        assert_eq!(failed.total_credits, 230);
        assert_eq!(failed.failed_turns, 1);
        assert_eq!(failed.pending_turns, 0);
        assert_eq!(
            failed.completeness,
            SessionCreditsCompleteness::PartialWithErrors
        );

        // Settle t4 (1 call / 20) + t1 title (+10 = 40) -> exact 260 Complete!
        cache.apply_settled(make_usage("t1", 3, 40));
        cache.apply_settled(make_usage("t4", 1, 20));
        let complete = summarize_session_credits(&index, &cache);
        assert_eq!(complete.total_credits, 260);
        assert_eq!(complete.total_calls, 13);
        assert_eq!(complete.settled_turns, 4);
        assert_eq!(complete.loaded_turns, 4);
        assert_eq!(complete.completeness, SessionCreditsCompleteness::Complete);

        // Legacy untracked turns alongside settled tracked turns -> never Complete.
        index.untracked_turn_count = 1;
        index.tracking = SessionTurnTracking::Partial;
        let partial_legacy = summarize_session_credits(&index, &cache);
        assert_eq!(
            partial_legacy.completeness,
            SessionCreditsCompleteness::PartialWithErrors
        );
    }
}
