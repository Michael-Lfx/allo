//! Local timezone normalization, civil calendar keys, and 7-day fold
//! predicates shared by board snapshot and analytics projections.

use chrono::{Datelike, FixedOffset, Local, NaiveDate, TimeZone, Timelike};

/// Milliseconds in one 24-hour day.
pub(super) const DAY_MS: u64 = 86_400_000;

/// Normalizes Unix timestamps to epoch milliseconds.
///
/// Legacy fixtures or older records may store Unix seconds (`< 10^10`); modern
/// `SessionSummary::updated_at` and `AcceptedMessage::created_at_ms` store
/// milliseconds (`~1.7 × 10^12`).
#[must_use]
pub const fn normalize_epoch_ms(ts: u64) -> u64 {
    if ts > 0 && ts < 10_000_000_000 {
        ts.saturating_mul(1_000)
    } else {
        ts
    }
}

/// Current wall-clock epoch time in milliseconds.
#[must_use]
pub fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Calendar date key in local timezone: `(year, month, day)`.
pub type LocalDateKey = (i32, u8, u8);

/// Current local timezone offset in seconds east of UTC.
#[must_use]
pub fn local_tz_offset_secs() -> i32 {
    Local::now().offset().local_minus_utc()
}

pub(super) fn local_naive_date(
    ts_ms: u64,
    tz_offset_secs: i32,
) -> Option<NaiveDate> {
    let ts = normalize_epoch_ms(ts_ms);
    if ts == 0 {
        return None;
    }
    let millis = i64::try_from(ts).ok()?;
    let offset = FixedOffset::east_opt(tz_offset_secs)
        .or_else(|| FixedOffset::east_opt(0))?;
    offset
        .timestamp_millis_opt(millis)
        .single()
        .map(|dt| dt.date_naive())
}

pub(super) fn naive_date_key(date: NaiveDate) -> LocalDateKey {
    (date.year(), date.month() as u8, date.day() as u8)
}

/// Returns `(month, day)` in the given timezone offset, falling back to UTC
/// civil conversion if the timestamp is outside `chrono`'s valid range.
#[must_use]
pub fn civil_month_day_in_tz(ts_ms: u64, tz_offset_secs: i32) -> (u8, u8) {
    if let Some(date) = local_naive_date(ts_ms, tz_offset_secs) {
        let (_, month, day) = naive_date_key(date);
        (month, day)
    } else {
        civil_month_day_utc_fallback(normalize_epoch_ms(ts_ms))
    }
}

/// Number of whole local calendar days between `ts_ms` and `now_ms`.
/// Returns `None` when either timestamp is zero/unrepresentable.
#[must_use]
pub fn local_days_ago(
    ts_ms: u64,
    now_ms: u64,
    tz_offset_secs: i32,
) -> Option<i64> {
    let today = local_naive_date(now_ms, tz_offset_secs)?;
    let date = local_naive_date(ts_ms, tz_offset_secs)?;
    Some(today.signed_duration_since(date).num_days())
}

/// Returns true when a timestamp falls strictly earlier than the 7-day local
/// calendar window (`today - 6 days` through `today`). Zero or future clock-skew
/// timestamps are never hidden behind the 7-day fold.
#[must_use]
pub fn is_older_than_7d_in_tz(
    updated_at_ms: u64,
    now_ms: u64,
    tz_offset_secs: i32,
) -> bool {
    local_days_ago(updated_at_ms, now_ms, tz_offset_secs)
        .is_some_and(|days| days >= 7)
}

/// Single source of truth mapping a session's `updated_at` timestamp to its
/// local calendar-day bucket key (clamping minor future clock skew to Today).
pub(super) fn bucket_date_for_session(
    updated_at_ms: u64,
    now_ms: u64,
    tz_offset_secs: i32,
) -> Option<LocalDateKey> {
    let today = local_naive_date(now_ms, tz_offset_secs)?;
    let date = local_naive_date(updated_at_ms, tz_offset_secs)?;
    if today.signed_duration_since(date).num_days() < 0 {
        Some(naive_date_key(today))
    } else {
        Some(naive_date_key(date))
    }
}

/// Whether a session timestamp belongs to the user-selected local calendar day
/// on the 7-day Progress Board chart.
#[must_use]
pub fn matches_day_filter(
    updated_at_ms: u64,
    now_ms: u64,
    tz_offset_secs: i32,
    selected_day: LocalDateKey,
) -> bool {
    bucket_date_for_session(updated_at_ms, now_ms, tz_offset_secs)
        == Some(selected_day)
}

pub(super) const fn civil_month_day_utc_fallback(ts_ms: u64) -> (u8, u8) {
    let z = (ts_ms / DAY_MS).cast_signed() + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097).cast_unsigned();
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    (month, day)
}

pub(super) fn local_hour(ts_ms: u64, tz_offset_secs: i32) -> Option<usize> {
    let ts = normalize_epoch_ms(ts_ms);
    if ts == 0 {
        return None;
    }
    let millis = i64::try_from(ts).ok()?;
    let offset = FixedOffset::east_opt(tz_offset_secs)
        .or_else(|| FixedOffset::east_opt(0))?;
    offset
        .timestamp_millis_opt(millis)
        .single()
        .map(|dt| dt.hour() as usize)
}

pub(super) const fn shift_year_month(
    year: i32,
    month: u32,
    delta: i32,
) -> (i32, u32) {
    let total = year * 12 + (month.cast_signed() - 1) + delta;
    let next_year = total.div_euclid(12);
    let next_month = (total.rem_euclid(12) + 1) as u32;
    (next_year, next_month)
}
