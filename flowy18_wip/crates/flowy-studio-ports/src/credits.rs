//! Explicit account-data and Progress Board billing states.
//!
//! Unknown or unavailable data is never represented as a zero balance.

use std::collections::{BTreeMap, BTreeSet};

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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnCallEntry {
    pub chat_id: i64,
    pub model_name: String,
    pub channel_model_id: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cache_tokens: i64,
    pub credit_consumed: i64,
    pub call_status: String,
    pub created_at: Option<String>,
}

/// Aggregated cloud credit consumption for a single tracked `turn_id`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnCreditsUsage {
    pub turn_id: String,
    pub session_id: Option<String>,
    pub call_count: usize,
    pub credits_consumed: i64,
    pub calls: Vec<TurnCallEntry>,
}

/// Pure UI-bound snapshot of cloud billing, daily check-in, consumption series,
/// ledger, model calls, and per-turn usage for the Progress Board.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    pub turn_usage: BTreeMap<String, TurnCreditsUsage>,
    pub turn_usage_loading: BTreeSet<String>,
    pub turn_usage_errors: BTreeSet<String>,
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
            turn_usage: BTreeMap::new(),
            turn_usage_loading: BTreeSet::new(),
            turn_usage_errors: BTreeSet::new(),
        };
        snapshot.reset_for_mode(BillingMode::SignedOut);
        snapshot
    }
}

impl BoardCreditsSnapshot {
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
        self.turn_usage.clear();
        self.turn_usage_loading.clear();
        self.turn_usage_errors.clear();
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
        snap.turn_usage.insert(
            "turn-1".into(),
            TurnCreditsUsage {
                turn_id: "turn-1".into(),
                session_id: Some("s-1".into()),
                call_count: 1,
                credits_consumed: 45,
                calls: Vec::new(),
            },
        );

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
}
