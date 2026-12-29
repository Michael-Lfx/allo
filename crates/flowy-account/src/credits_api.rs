//! `FlowyClaw` cloud credit, check-in, ledger, and model-call APIs.
//!
//! All endpoints reuse [`AuthClient`]'s transport and `FlowyEnvelope` decoding.
//! Deserialization tolerates omitted or `null` optional fields so minor server
//! schema drift never crashes client polling.

use crate::client::AuthClient;
use crate::error::AuthError;
use serde::{Deserialize, Deserializer};
use serde_json::json;

/// Maximum client `turnId` byte length accepted by `FlowyClaw` (`MaxTurnIDLen`).
pub const MAX_TURN_ID_LEN: usize = 64;

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Aggregation bucket dimension for `GET /credits/consumptionStats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConsumptionDim {
    #[default]
    Day,
    Week,
    Month,
}

impl ConsumptionDim {
    #[must_use]
    pub const fn as_query_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }
}

/// Single time-series bucket returned by `GET /credits/consumptionStats`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditConsumptionPoint {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bucket: String,
    #[serde(default)]
    pub consumed: Option<i64>,
}

/// Time-series credit consumption statistics from `GET /credits/consumptionStats`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditConsumptionStats {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub dim: String,
    #[serde(default)]
    pub start_time: Option<String>,
    #[serde(default)]
    pub end_time: Option<String>,
    #[serde(default)]
    pub total: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub list: Vec<CreditConsumptionPoint>,
}

/// Outcome of `POST /credits/checkin`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyCheckinResult {
    #[serde(default)]
    pub already_checked_in: bool,
    #[serde(default)]
    pub granted_points: i64,
    #[serde(default)]
    pub balance: Option<i64>,
    #[serde(default)]
    pub check_in_at: Option<String>,
    #[serde(default)]
    pub day_key: Option<i64>,
}

/// One checked-in calendar day from `GET /credits/checkinRecords`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyCheckinRecord {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub date: String,
    #[serde(default)]
    pub day: u32,
    #[serde(default)]
    pub day_key: i64,
    #[serde(default)]
    pub check_in_at: Option<String>,
    #[serde(default)]
    pub granted_points: i64,
    #[serde(default)]
    pub time_zone: Option<String>,
}

/// Monthly check-in calendar payload from `GET /credits/checkinRecords`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyCheckinRecords {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub month: String,
    #[serde(default)]
    pub total_check_in_days: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub list: Vec<DailyCheckinRecord>,
}

/// Individual credit batch inside [`CreditUsageTypeItem::buckets`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditUsageBucket {
    #[serde(default)]
    pub expire_at: Option<String>,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub used: i64,
    #[serde(default)]
    pub remaining: i64,
    #[serde(default)]
    pub team_id: i64,
    #[serde(default)]
    pub period_id: i64,
    #[serde(default)]
    pub source_code: Option<String>,
    /// `FlowyClaw` PR #712: `true` for batches that expired after partial/full spend.
    #[serde(default)]
    pub expired: bool,
    /// `FlowyClaw` PR #712: unspent credits forfeited upon batch expiration.
    #[serde(default)]
    pub forfeited: i64,
}

/// Source-grouped credit usage summary returned by `GET /credits/usageByType`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditUsageTypeItem {
    #[serde(
        default,
        rename = "type",
        deserialize_with = "deserialize_null_default"
    )]
    pub kind: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub title: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub title_en: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub title_ja: String,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub used: i64,
    #[serde(default)]
    pub remaining: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub buckets: Vec<CreditUsageBucket>,
}

impl CreditUsageTypeItem {
    /// Returns `true` when this source group contains only expired audit batches.
    ///
    /// Matches `FlowyClaw` PR #712 spent-then-expired buckets (`remaining == 0`,
    /// non-empty buckets, and every bucket is marked `expired`).
    #[must_use]
    pub fn is_spent_expired_only(&self) -> bool {
        self.remaining == 0
            && !self.buckets.is_empty()
            && self.buckets.iter().all(|bucket| bucket.expired)
    }
}

/// Response payload from `GET /credits/usageByType`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditUsageByType {
    #[serde(default)]
    pub server_time: Option<String>,
    #[serde(default)]
    pub include_team_seat: bool,
    #[serde(default)]
    pub balance: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub list: Vec<CreditUsageTypeItem>,
}

/// Partition of `GET /credits/usageByType` into active spendable items and
/// PR #712 spent-then-expired audit summaries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpendableUsagePartition {
    pub spendable: Vec<CreditUsageTypeItem>,
    pub expired_audit: Vec<CreditUsageTypeItem>,
    pub expired_bucket_count: usize,
    pub expired_used_total: i64,
    pub expired_forfeited_total: i64,
}

/// Filters out `FlowyClaw` PR #712 spent-then-expired buckets from spendable
/// totals while preserving expired audit details separately.
#[must_use]
pub fn spendable_usage_items(
    items: &[CreditUsageTypeItem],
) -> SpendableUsagePartition {
    let mut partition = SpendableUsagePartition::default();
    for item in items {
        if item.is_spent_expired_only() {
            accumulate_expired_buckets(&mut partition, &item.buckets);
            partition.expired_audit.push(item.clone());
            continue;
        }
        let has_expired = item.buckets.iter().any(|bucket| bucket.expired);
        if !has_expired {
            partition.spendable.push(item.clone());
            continue;
        }
        let (expired_buckets, active_buckets): (Vec<_>, Vec<_>) = item
            .buckets
            .iter()
            .cloned()
            .partition(|bucket| bucket.expired);
        accumulate_expired_buckets(&mut partition, &expired_buckets);
        let expired_total = expired_buckets
            .iter()
            .fold(0_i64, |acc, bucket| acc.saturating_add(bucket.total));
        let expired_used = expired_buckets
            .iter()
            .fold(0_i64, |acc, bucket| acc.saturating_add(bucket.used));
        partition.expired_audit.push(CreditUsageTypeItem {
            kind: item.kind.clone(),
            title: item.title.clone(),
            title_en: item.title_en.clone(),
            title_ja: item.title_ja.clone(),
            total: expired_total,
            used: expired_used,
            remaining: 0,
            buckets: expired_buckets,
        });
        if !active_buckets.is_empty() {
            let active_total = active_buckets
                .iter()
                .fold(0_i64, |acc, bucket| acc.saturating_add(bucket.total));
            let active_used = active_buckets
                .iter()
                .fold(0_i64, |acc, bucket| acc.saturating_add(bucket.used));
            let active_remaining =
                active_buckets.iter().fold(0_i64, |acc, bucket| {
                    acc.saturating_add(bucket.remaining)
                });
            partition.spendable.push(CreditUsageTypeItem {
                kind: item.kind.clone(),
                title: item.title.clone(),
                title_en: item.title_en.clone(),
                title_ja: item.title_ja.clone(),
                total: active_total,
                used: active_used,
                remaining: active_remaining,
                buckets: active_buckets,
            });
        }
    }
    partition
}

fn accumulate_expired_buckets(
    partition: &mut SpendableUsagePartition,
    buckets: &[CreditUsageBucket],
) {
    partition.expired_bucket_count =
        partition.expired_bucket_count.saturating_add(buckets.len());
    for bucket in buckets {
        partition.expired_used_total = partition
            .expired_used_total
            .saturating_add(bucket.used.max(0));
        partition.expired_forfeited_total = partition
            .expired_forfeited_total
            .saturating_add(bucket.forfeited.max(0));
    }
}

/// One ledger row returned by `GET /credits/ledger`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditLedgerItem {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub delta: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub reason: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub explanation: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub explanation_en: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub explanation_ja: String,
    #[serde(default)]
    pub occurred_at: Option<String>,
    #[serde(default)]
    pub expire_at: Option<String>,
}

/// Paginated ledger response from `GET /credits/ledger`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreditLedgerPage {
    #[serde(default)]
    pub balance: Option<i64>,
    #[serde(default)]
    pub total: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub list: Vec<CreditLedgerItem>,
}

/// One model call record from `GET /model/calls` (wire format is `snake_case`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ModelCallItem {
    #[serde(default, alias = "chatId")]
    pub chat_id: i64,
    #[serde(
        default,
        alias = "modelName",
        deserialize_with = "deserialize_null_default"
    )]
    pub model_name: String,
    #[serde(default, alias = "channelModelId")]
    pub channel_model_id: i64,
    #[serde(default, alias = "promptTokens")]
    pub prompt_tokens: Option<i64>,
    #[serde(default, alias = "completionTokens")]
    pub completion_tokens: Option<i64>,
    #[serde(default, alias = "cacheTokens")]
    pub cache_tokens: Option<i64>,
    #[serde(default, alias = "creditConsumed")]
    pub credit_consumed: Option<i64>,
    #[serde(default, alias = "createdAt")]
    pub created_at: Option<String>,
}

/// Paginated response from `GET /model/calls`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ModelCallsPage {
    #[serde(default)]
    pub total: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub list: Vec<ModelCallItem>,
}

/// One model call row inside `GET /credits/usageByTurn` (`camelCase`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCreditUsageCall {
    #[serde(default)]
    pub chat_id: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub model_name: String,
    #[serde(default)]
    pub channel_model_id: i64,
    #[serde(default)]
    pub prompt_tokens: Option<i64>,
    #[serde(default)]
    pub completion_tokens: Option<i64>,
    #[serde(default)]
    pub cache_tokens: Option<i64>,
    #[serde(default)]
    pub credit_consumed: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub call_status: String,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// Turn-level credit aggregation returned by `GET /credits/usageByTurn`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCreditUsage {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub turn_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub call_count: Option<usize>,
    #[serde(default)]
    pub credits_consumed: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub calls: Vec<TurnCreditUsageCall>,
}

impl AuthClient {
    /// Fetches credit consumption time-series (`GET /credits/consumptionStats`).
    pub fn credits_consumption_stats(
        &self,
        access_token: &str,
        dim: ConsumptionDim,
        start_time: &str,
        end_time: &str,
    ) -> Result<CreditConsumptionStats, AuthError> {
        let path = build_consumption_stats_path(dim, start_time, end_time)?;
        let env = self.get(&path, Some(access_token))?;
        env.into_data()
    }

    /// Triggers daily credit check-in (`POST /credits/checkin`).
    ///
    /// Idempotently handles repeat check-ins — both `FlowyClaw`'s standard
    /// `alreadyCheckedIn: true` payload and legacy error envelopes reporting
    /// an already-checked-in state — without fabricating a zero balance.
    pub fn credits_checkin(
        &self,
        access_token: &str,
    ) -> Result<DailyCheckinResult, AuthError> {
        let body = json!({});
        match self.post("/credits/checkin", Some(access_token), &body) {
            Ok(env) => match env.into_data::<DailyCheckinResult>() {
                Ok(result) => Ok(result),
                Err(AuthError::Server(msg))
                    if is_already_checked_in_message(&msg) =>
                {
                    Ok(DailyCheckinResult {
                        already_checked_in: true,
                        granted_points: 0,
                        balance: None,
                        check_in_at: None,
                        day_key: None,
                    })
                }
                Err(error) => Err(error),
            },
            Err(AuthError::Server(msg))
                if is_already_checked_in_message(&msg) =>
            {
                Ok(DailyCheckinResult {
                    already_checked_in: true,
                    granted_points: 0,
                    balance: None,
                    check_in_at: None,
                    day_key: None,
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Fetches checked-in calendar days for `month` (`YYYY-MM`) via
    /// `GET /credits/checkinRecords`.
    pub fn credits_checkin_records(
        &self,
        access_token: &str,
        month: &str,
    ) -> Result<DailyCheckinRecords, AuthError> {
        let path = build_checkin_records_path(month)?;
        let env = self.get(&path, Some(access_token))?;
        env.into_data()
    }

    /// Fetches source-grouped credit balances and batch buckets via
    /// `GET /credits/usageByType`.
    pub fn credits_usage_by_type(
        &self,
        access_token: &str,
        include_team_seat: bool,
    ) -> Result<CreditUsageByType, AuthError> {
        let path = build_usage_by_type_path(include_team_seat)?;
        let env = self.get(&path, Some(access_token))?;
        env.into_data()
    }

    /// Fetches paginated credit ledger entries via `GET /credits/ledger`.
    pub fn credits_ledger(
        &self,
        access_token: &str,
        page: u32,
        page_size: u32,
    ) -> Result<CreditLedgerPage, AuthError> {
        let path = build_paged_path("/credits/ledger", page, page_size)?;
        let env = self.get(&path, Some(access_token))?;
        env.into_data()
    }

    /// Fetches paginated cloud model call records via `GET /model/calls`.
    pub fn model_calls(
        &self,
        access_token: &str,
        page: u32,
        page_size: u32,
    ) -> Result<ModelCallsPage, AuthError> {
        let path = build_paged_path("/model/calls", page, page_size)?;
        let env = self.get(&path, Some(access_token))?;
        env.into_data()
    }

    /// Fetches per-turn model call and credit consumption aggregation via
    /// `GET /credits/usageByTurn?turnId=...`.
    pub fn credits_usage_by_turn(
        &self,
        access_token: &str,
        turn_id: &str,
    ) -> Result<TurnCreditUsage, AuthError> {
        let path = build_usage_by_turn_path(turn_id)?;
        let env = self.get(&path, Some(access_token))?;
        env.into_data()
    }
}

fn is_already_checked_in_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("already checked")
        || lower.contains("already_checked")
        || lower.contains("already checkin")
        || lower.contains("already_checkin")
        || message.contains("已签到")
        || message.contains("重复签到")
}

fn build_query_path(
    base_path: &str,
    pairs: &[(&str, &str)],
) -> Result<String, AuthError> {
    let mut url = reqwest::Url::parse("https://billing.invalid/")
        .map_err(|_| AuthError::Transport)?;
    {
        let mut query = url.query_pairs_mut();
        for (key, value) in pairs {
            query.append_pair(key, value);
        }
    }
    let query = url.query().unwrap_or_default();
    if query.is_empty() {
        Ok(base_path.to_owned())
    } else {
        Ok(format!("{base_path}?{query}"))
    }
}

fn build_consumption_stats_path(
    dim: ConsumptionDim,
    start_time: &str,
    end_time: &str,
) -> Result<String, AuthError> {
    let mut pairs = vec![("dim", dim.as_query_str())];
    let start = start_time.trim();
    if !start.is_empty() {
        pairs.push(("startTime", start));
    }
    let end = end_time.trim();
    if !end.is_empty() {
        pairs.push(("endTime", end));
    }
    build_query_path("/credits/consumptionStats", &pairs)
}

fn build_checkin_records_path(month: &str) -> Result<String, AuthError> {
    let month = month.trim();
    if month.is_empty() {
        return Err(AuthError::Server("month query parameter is empty".into()));
    }
    build_query_path("/credits/checkinRecords", &[("month", month)])
}

fn build_usage_by_type_path(
    include_team_seat: bool,
) -> Result<String, AuthError> {
    let flag = if include_team_seat { "1" } else { "0" };
    build_query_path("/credits/usageByType", &[("includeTeamSeat", flag)])
}

fn build_paged_path(
    base_path: &str,
    page: u32,
    page_size: u32,
) -> Result<String, AuthError> {
    let page = page.max(1).to_string();
    let page_size = page_size.clamp(1, 200).to_string();
    build_query_path(
        base_path,
        &[("page", page.as_str()), ("pageSize", page_size.as_str())],
    )
}

fn build_usage_by_turn_path(turn_id: &str) -> Result<String, AuthError> {
    let trimmed = turn_id.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TURN_ID_LEN {
        return Err(AuthError::Server("invalid turnId".into()));
    }
    build_query_path("/credits/usageByTurn", &[("turnId", trimmed)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FlowyEnvelope;
    use crate::config::Config;
    use std::io::Write;
    use std::net::TcpListener;

    fn envelope(data: serde_json::Value) -> FlowyEnvelope {
        FlowyEnvelope {
            code: 200,
            msg: "Success".into(),
            data,
        }
    }

    #[test]
    fn missing_totals_and_receipt_columns_do_not_prove_zero() {
        let stats: CreditConsumptionStats =
            envelope(json!({"list":[{}]})).into_data().unwrap();
        let known: CreditConsumptionStats =
            envelope(json!({"total":0,"list":[{"consumed":0}]}))
                .into_data()
                .unwrap();
        assert_ne!(stats.total, known.total);
        assert_ne!(stats.list[0].consumed, known.list[0].consumed);
        let empty: ModelCallsPage = envelope(json!({})).into_data().unwrap();
        let page: ModelCallsPage =
            envelope(json!({"total":0, "list":[]})).into_data().unwrap();
        assert_ne!(empty.total, page.total);
        let turn: TurnCreditUsage =
            envelope(json!({"calls":[{}]})).into_data().unwrap();
        let reported: TurnCreditUsage = envelope(json!({"callCount":0,"creditsConsumed":0,"calls":[{
            "promptTokens":0,"completionTokens":0,"cacheTokens":0,"creditConsumed":0
        }]})).into_data().unwrap();
        assert_ne!(turn.call_count, reported.call_count);
        assert_ne!(turn.credits_consumed, reported.credits_consumed);
        assert_ne!(
            turn.calls[0].prompt_tokens,
            reported.calls[0].prompt_tokens
        );
        assert_ne!(
            turn.calls[0].completion_tokens,
            reported.calls[0].completion_tokens
        );
        assert_ne!(turn.calls[0].cache_tokens, reported.calls[0].cache_tokens);
        assert_ne!(
            turn.calls[0].credit_consumed,
            reported.calls[0].credit_consumed
        );
    }

    #[test]
    fn deserializes_consumption_stats_full_and_sparse() {
        let full: CreditConsumptionStats = envelope(json!({
            "dim": "day",
            "startTime": "2026-03-04T00:00:00+08:00",
            "endTime": "2026-03-10T23:59:59.999+08:00",
            "total": 120,
            "list": [
                { "bucket": "2026-03-04", "consumed": 0 },
                { "bucket": "2026-03-10", "consumed": 120 }
            ]
        }))
        .into_data()
        .expect("decode full consumptionStats");
        assert_eq!(full.dim, "day");
        assert_eq!(full.total, Some(120));
        assert_eq!(full.list.len(), 2);
        assert_eq!(full.list[1].bucket, "2026-03-10");
        assert_eq!(full.list[1].consumed, Some(120));

        let sparse: CreditConsumptionStats = envelope(json!({
            "list": null
        }))
        .into_data()
        .expect("decode sparse consumptionStats");
        assert_eq!(sparse.list.len(), 0);
        assert_eq!(sparse.total, None);
        assert!(sparse.start_time.is_none());
    }

    #[test]
    fn deserializes_daily_checkin_first_repeat_and_sparse() {
        let first: DailyCheckinResult = envelope(json!({
            "alreadyCheckedIn": false,
            "grantedPoints": 200,
            "balance": 10_200,
            "checkInAt": "2026-03-11T08:09:51.123+08:00",
            "dayKey": 20_260_311
        }))
        .into_data()
        .expect("decode first checkin");
        assert!(!first.already_checked_in);
        assert_eq!(first.granted_points, 200);
        assert_eq!(first.balance, Some(10_200));
        assert_eq!(first.day_key, Some(20_260_311));

        let repeat: DailyCheckinResult = envelope(json!({
            "alreadyCheckedIn": true,
            "grantedPoints": 0,
            "balance": 10_200,
            "checkInAt": "2026-03-11T08:09:51.123+08:00",
            "dayKey": 20_260_311
        }))
        .into_data()
        .expect("decode repeat checkin");
        assert!(repeat.already_checked_in);
        assert_eq!(repeat.granted_points, 0);
        assert_eq!(repeat.balance, Some(10_200));

        let sparse: DailyCheckinResult =
            envelope(json!({})).into_data().expect("decode sparse");
        assert!(!sparse.already_checked_in);
        assert_eq!(sparse.balance, None);
    }

    #[test]
    fn deserializes_checkin_records_full_and_sparse() {
        let full: DailyCheckinRecords = envelope(json!({
            "month": "2026-03",
            "totalCheckInDays": 18,
            "list": [{
                "date": "2026-03-10",
                "day": 10,
                "dayKey": 20_260_310,
                "checkInAt": "2026-03-10T08:05:10.000+08:00",
                "grantedPoints": 200,
                "timeZone": "Asia/Shanghai"
            }]
        }))
        .into_data()
        .expect("decode full checkinRecords");
        assert_eq!(full.month, "2026-03");
        assert_eq!(full.total_check_in_days, 18);
        assert_eq!(full.list.len(), 1);
        assert_eq!(full.list[0].day, 10);
        assert_eq!(full.list[0].granted_points, 200);

        let sparse: DailyCheckinRecords = envelope(json!({ "list": null }))
            .into_data()
            .expect("decode sparse checkinRecords");
        assert_eq!(sparse.list.len(), 0);
        assert_eq!(sparse.total_check_in_days, 0);
    }

    #[test]
    fn deserializes_usage_by_type_and_filters_pr712_spent_expired_buckets() {
        let full: CreditUsageByType = envelope(json!({
            "serverTime": "2026-03-19T10:00:00Z",
            "includeTeamSeat": true,
            "balance": 280,
            "list": [
                {
                    "type": "DAILY_CHECKIN",
                    "title": "每日签到积分",
                    "titleEn": "Daily check-in credits",
                    "titleJa": "デイリーチェックインポイント",
                    "total": 400,
                    "used": 200,
                    "remaining": 120,
                    "buckets": [
                        {
                            "expireAt": "2026-03-18T23:59:59+08:00",
                            "total": 200,
                            "used": 120,
                            "remaining": 0,
                            "sourceCode": "daily_checkin",
                            "expired": true,
                            "forfeited": 80
                        },
                        {
                            "expireAt": "2026-03-19T23:59:59+08:00",
                            "total": 200,
                            "used": 80,
                            "remaining": 120,
                            "sourceCode": "daily_checkin",
                            "expired": false,
                            "forfeited": 0
                        }
                    ]
                },
                {
                    "type": "SIGNUP",
                    "title": "新人注册积分",
                    "titleEn": "Signup credits",
                    "titleJa": "新規登録ポイント",
                    "total": 500,
                    "used": 300,
                    "remaining": 0,
                    "buckets": [
                        {
                            "expireAt": "2026-02-01T00:00:00Z",
                            "total": 500,
                            "used": 300,
                            "remaining": 0,
                            "expired": true,
                            "forfeited": 200
                        }
                    ]
                },
                {
                    "type": "TEAM_SEAT",
                    "title": "团队席位积分",
                    "titleEn": "Team seat credits",
                    "titleJa": "チームシートポイント",
                    "total": 50000,
                    "used": 2000,
                    "remaining": 48000,
                    "buckets": [
                        {
                            "expireAt": "2026-04-01T00:00:00+08:00",
                            "total": 50000,
                            "used": 2000,
                            "remaining": 48000,
                            "teamId": 100,
                            "periodId": 200
                        }
                    ]
                }
            ]
        }))
        .into_data()
        .expect("decode usageByType");

        assert!(full.list[1].is_spent_expired_only());
        assert!(!full.list[0].is_spent_expired_only());
        assert!(!full.list[2].is_spent_expired_only());

        let partitioned = spendable_usage_items(&full.list);
        assert_eq!(partitioned.spendable.len(), 2);
        assert_eq!(partitioned.spendable[0].kind, "DAILY_CHECKIN");
        assert_eq!(partitioned.spendable[0].total, 200);
        assert_eq!(partitioned.spendable[0].used, 80);
        assert_eq!(partitioned.spendable[0].remaining, 120);
        assert_eq!(partitioned.spendable[0].buckets.len(), 1);
        assert_eq!(partitioned.spendable[1].kind, "TEAM_SEAT");
        assert_eq!(partitioned.spendable[1].remaining, 48_000);

        // Both the pure spent-expired SIGNUP item and the expired bucket from DAILY_CHECKIN
        // remain preserved in expired_audit for honest accounting.
        assert_eq!(partitioned.expired_audit.len(), 2);
        assert_eq!(partitioned.expired_bucket_count, 2);
        assert_eq!(partitioned.expired_used_total, 420);
        assert_eq!(partitioned.expired_forfeited_total, 280);

        // Sparse payload without balance or buckets must not panic or be dropped falsely.
        let sparse: CreditUsageByType = envelope(json!({
            "list": [{ "type": "PLAN", "total": 100, "used": 100, "remaining": 0 }]
        }))
        .into_data()
        .expect("decode sparse usageByType");
        assert_eq!(sparse.balance, None);
        assert!(!sparse.list[0].is_spent_expired_only());
        assert_eq!(spendable_usage_items(&sparse.list).spendable.len(), 1);
    }

    #[test]
    fn omitted_model_call_counts_are_distinct_from_explicit_zero() {
        let decode = |columns: serde_json::Value| -> ModelCallItem {
            envelope(columns).into_data().unwrap()
        };
        let omitted = decode(
            json!({"chatId":1, "promptTokens":100, "completionTokens":7}),
        );
        let zero = decode(
            json!({"chatId":1, "promptTokens":100, "completionTokens":7, "cacheTokens":0}),
        );
        assert_ne!(
            omitted.cache_tokens, zero.cache_tokens,
            "cacheTokens is unknown if omitted"
        );
        assert_eq!(
            decode(json!({"cache_tokens":0})).cache_tokens,
            zero.cache_tokens
        );
        assert_eq!(
            decode(json!({"cache_tokens":null})).cache_tokens,
            omitted.cache_tokens
        );
        let empty = decode(json!({}));
        let explicit = decode(
            json!({"prompt_tokens":0, "completion_tokens":0, "credit_consumed":0}),
        );
        assert_ne!(empty.prompt_tokens, explicit.prompt_tokens);
        assert_ne!(empty.completion_tokens, explicit.completion_tokens);
        assert_ne!(empty.credit_consumed, explicit.credit_consumed);
    }

    #[test]
    fn deserializes_ledger_model_calls_and_usage_by_turn() {
        let ledger: CreditLedgerPage = envelope(json!({
            "balance": 10200,
            "total": 2,
            "list": [{
                "id": 1001,
                "delta": -60,
                "reason": "consume_model",
                "explanation": "模型调用消耗（gpt-4.1）",
                "explanationEn": "Model usage consumption (gpt-4.1)",
                "explanationJa": "モデル利用消費（gpt-4.1）",
                "occurredAt": "2026-03-11T10:01:02+08:00"
            }]
        }))
        .into_data()
        .expect("decode ledger");
        assert_eq!(ledger.balance, Some(10_200));
        assert_eq!(ledger.total, 2);
        assert_eq!(ledger.list[0].delta, -60);
        assert!(ledger.list[0].expire_at.is_none());

        let calls: ModelCallsPage = envelope(json!({
            "total": 1,
            "list": [{
                "chat_id": 123,
                "model_name": "qwen-long",
                "channel_model_id": 10,
                "prompt_tokens": 100,
                "completion_tokens": 200,
                "cache_tokens": 50,
                "credit_consumed": 300,
                "created_at": "2026-03-09T10:00:00Z"
            }]
        }))
        .into_data()
        .expect("decode model calls");
        assert_eq!(calls.total, Some(1));
        assert_eq!(calls.list[0].chat_id, 123);
        assert_eq!(calls.list[0].model_name, "qwen-long");
        assert_eq!(calls.list[0].credit_consumed, Some(300));

        let turn: TurnCreditUsage = envelope(json!({
            "turnId": "550e8400-e29b-41d4-a716-446655440000",
            "sessionId": "sess_xxx",
            "callCount": 2,
            "creditsConsumed": 450,
            "calls": [{
                "chatId": 1001,
                "modelName": "qwen-long",
                "channelModelId": 10,
                "promptTokens": 1200,
                "completionTokens": 300,
                "cacheTokens": 50,
                "creditConsumed": 200,
                "callStatus": "SUCCESS",
                "createdAt": "2026-08-05T07:01:00Z"
            }]
        }))
        .into_data()
        .expect("decode usageByTurn");
        assert_eq!(turn.turn_id, "550e8400-e29b-41d4-a716-446655440000");
        assert_eq!(turn.session_id.as_deref(), Some("sess_xxx"));
        assert_eq!(turn.call_count, Some(2));
        assert_eq!(turn.credits_consumed, Some(450));
        assert_eq!(turn.calls.len(), 1);
        assert_eq!(turn.calls[0].call_status, "SUCCESS");

        let sparse_turn: TurnCreditUsage = envelope(json!({
            "calls": null
        }))
        .into_data()
        .expect("decode sparse usageByTurn");
        assert_eq!(sparse_turn.call_count, None);
        assert_eq!(sparse_turn.calls.len(), 0);
    }

    #[test]
    fn encodes_query_parameters_and_validates_inputs() {
        assert_eq!(
            build_consumption_stats_path(
                ConsumptionDim::Week,
                "2026-03-01T00:00:00+08:00",
                "2026-03-07 23:59:59",
            )
            .expect("stats path"),
            "/credits/consumptionStats?dim=week&startTime=2026-03-01T00%3A00%3A00%2B08%3A00&endTime=2026-03-07+23%3A59%3A59"
        );
        assert_eq!(
            build_consumption_stats_path(ConsumptionDim::Month, " ", "")
                .expect("default stats path"),
            "/credits/consumptionStats?dim=month"
        );
        assert_eq!(
            build_checkin_records_path("2026-03").expect("month path"),
            "/credits/checkinRecords?month=2026-03"
        );
        assert!(build_checkin_records_path("   ").is_err());
        assert_eq!(
            build_usage_by_type_path(true).expect("seat on"),
            "/credits/usageByType?includeTeamSeat=1"
        );
        assert_eq!(
            build_usage_by_type_path(false).expect("seat off"),
            "/credits/usageByType?includeTeamSeat=0"
        );
        assert_eq!(
            build_paged_path("/credits/ledger", 0, 999).expect("paged"),
            "/credits/ledger?page=1&pageSize=200"
        );
        assert_eq!(
            build_usage_by_turn_path(" turn&id=1 ").expect("encoded turn path"),
            "/credits/usageByTurn?turnId=turn%26id%3D1"
        );
        assert!(build_usage_by_turn_path("   ").is_err());
        assert!(
            build_usage_by_turn_path(&"x".repeat(MAX_TURN_ID_LEN + 1)).is_err()
        );
    }

    #[test]
    fn checkin_handles_already_checked_in_idempotently_over_http() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            for (status, body) in [
                (
                    "200 OK",
                    r#"{"code":200,"msg":"Success","data":{"alreadyCheckedIn":true,"grantedPoints":0,"balance":10200,"checkInAt":"2026-03-11T08:09:51+08:00","dayKey":20260311}}"#,
                ),
                (
                    "409 Conflict",
                    r#"{"code":409,"msg":"今日已签到","data":null}"#,
                ),
            ] {
                let (mut stream, _) = listener.accept().expect("accept");
                flowy_http::test_support::drain_request(&stream)
                    .expect("read complete test request");
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).expect("write");
            }
        });

        let client = AuthClient::new(Config {
            base_url: format!("http://{addr}/claw"),
            ..Config::default()
        });
        let first = client
            .credits_checkin("jwt-token")
            .expect("200 alreadyCheckedIn");
        assert!(first.already_checked_in);
        assert_eq!(first.granted_points, 0);
        assert_eq!(first.balance, Some(10_200));

        let second = client
            .credits_checkin("jwt-token")
            .expect("409 idempotent already checked in");
        assert!(second.already_checked_in);
        assert_eq!(second.granted_points, 0);
        assert_eq!(second.balance, None);

        server.join().expect("server thread");
    }
}
