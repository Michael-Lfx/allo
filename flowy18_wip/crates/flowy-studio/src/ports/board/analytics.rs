//! Local calendar 7-day buckets, board KPI aggregation, and dirty-cached
//! 294-day / 12-week / 12-month / 24h-rhythm local analytics.

use std::collections::BTreeMap;

use chrono::{Datelike, Duration};
use flowy_agent::{ReceiptState, WorkAccessMode};

use super::calendar::{
    DAY_MS, LocalDateKey, bucket_date_for_session,
    civil_month_day_utc_fallback, local_hour, local_naive_date,
    local_tz_offset_secs, matches_day_filter, naive_date_key, now_epoch_ms,
    shift_year_month,
};
use super::{
    BranchPhase, DeliverableFormat, SessionBoardGroup, SkillLabel,
    WorkBranchSummary,
};

/// One local calendar day bucket for the Board responsive heatmap and sparklines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalActivityDay {
    pub date_key: LocalDateKey,
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub tasks: usize,
    pub dispatched_works: usize,
    pub deliverables: usize,
}

/// One aggregated week or month bucket for Board period bar charts and sparklines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalActivityPeriod {
    pub label: String,
    pub range: String,
    pub tasks: usize,
    pub dispatched_works: usize,
    pub deliverables: usize,
}

/// One day bucket inside the 7-day Progress Board activity bar chart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DailyActivityBucket {
    /// Days ago (`6` = oldest visible day, `0` = Today in local calendar).
    pub day_offset: u8,
    pub date_key: LocalDateKey,
    pub month: u8,
    pub day: u8,
    pub active_or_blocked: usize,
    pub completed_or_delivered: usize,
}

impl DailyActivityBucket {
    #[must_use]
    pub const fn total(&self) -> usize {
        self.active_or_blocked + self.completed_or_delivered
    }
}

/// Buckets non-archived sessions into 7 local calendar-day columns
/// (`day_offset` 6 down to 0) aligned with the 7-day visual fold boundary.
#[must_use]
pub fn compute_daily_7d_in_tz(
    groups: &[&SessionBoardGroup],
    now_ms: u64,
    tz_offset_secs: i32,
) -> Vec<DailyActivityBucket> {
    let today = local_naive_date(now_ms, tz_offset_secs);
    let mut buckets: Vec<DailyActivityBucket> = (0..7_u8)
        .rev()
        .map(|offset| {
            let (date_key, month, day) = if let Some(today_date) = today {
                let d = today_date - Duration::days(i64::from(offset));
                let key = naive_date_key(d);
                (key, key.1, key.2)
            } else {
                let bucket_ts =
                    now_ms.saturating_sub(u64::from(offset) * DAY_MS);
                let (m, d) = civil_month_day_utc_fallback(bucket_ts);
                ((0, m, d), m, d)
            };
            DailyActivityBucket {
                day_offset: offset,
                date_key,
                month,
                day,
                active_or_blocked: 0,
                completed_or_delivered: 0,
            }
        })
        .collect();

    for group in groups {
        if group.archived {
            continue;
        }
        let Some(key) =
            bucket_date_for_session(group.updated_at, now_ms, tz_offset_secs)
        else {
            continue;
        };
        if let Some(bucket) = buckets.iter_mut().find(|b| b.date_key == key) {
            if group.is_active {
                bucket.active_or_blocked += 1;
            } else {
                bucket.completed_or_delivered += 1;
            }
        }
    }
    buckets
}

/// Pre-aggregated KPI metrics for Board summary cards and breakdown bars.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoardKpiSummary {
    pub total_branches: usize,
    pub approval_count: usize,
    pub running_count: usize,
    pub delivered_count: usize,
    pub sheet_count: usize,
    pub slides_count: usize,
    pub doc_count: usize,
    pub pdf_count: usize,
    pub markdown_count: usize,
    pub code_count: usize,
    pub other_count: usize,
    pub formal_deliverable_count: usize,
    pub workspace_change_count: usize,
    pub active_sessions: usize,
    pub total_sessions: usize,
    pub archived_sessions: usize,
    pub blocker_sessions: usize,
    pub running_sessions: usize,
    pub delivered_sessions: usize,
    pub today_completed_sessions: usize,
}

impl BoardKpiSummary {
    /// Aggregates KPI totals across a filtered slice of session groups using
    /// each group's pre-computed counts. Archived sessions are excluded from
    /// active/delivered KPI totals and tallied separately in `archived_sessions`.
    #[must_use]
    pub fn from_groups(groups: &[&SessionBoardGroup]) -> Self {
        Self::from_groups_in_tz(groups, now_epoch_ms(), local_tz_offset_secs())
    }

    /// Aggregates KPI totals across `groups` using explicit `now_ms` and
    /// `tz_offset_secs` so `today_completed_sessions` matches the local
    /// calendar Today bucket.
    #[must_use]
    pub fn from_groups_in_tz(
        groups: &[&SessionBoardGroup],
        now_ms: u64,
        tz_offset_secs: i32,
    ) -> Self {
        let today_key = bucket_date_for_session(now_ms, now_ms, tz_offset_secs);
        let mut out = Self::default();
        for group in groups {
            if group.archived {
                out.archived_sessions += 1;
                continue;
            }
            out.total_sessions += 1;
            if group.is_active {
                out.active_sessions += 1;
            }
            if group.has_blocker {
                out.blocker_sessions += 1;
            }
            if group.is_running {
                out.running_sessions += 1;
            }
            if group.is_delivered_settled() {
                out.delivered_sessions += 1;
            }
            if !group.is_active
                && today_key.is_some_and(|key| {
                    matches_day_filter(
                        group.updated_at,
                        now_ms,
                        tz_offset_secs,
                        key,
                    )
                })
            {
                out.today_completed_sessions += 1;
            }
            out.total_branches += group.group_kpi.total_branches;
            out.approval_count += group.group_kpi.approval_count;
            out.running_count += group.group_kpi.running_count;
            out.delivered_count += group.group_kpi.delivered_count;
            out.sheet_count += group.group_kpi.sheet_count;
            out.slides_count += group.group_kpi.slides_count;
            out.doc_count += group.group_kpi.doc_count;
            out.pdf_count += group.group_kpi.pdf_count;
            out.markdown_count += group.group_kpi.markdown_count;
            out.code_count += group.group_kpi.code_count;
            out.other_count += group.group_kpi.other_count;
            out.formal_deliverable_count +=
                group.group_kpi.formal_deliverable_count;
            out.workspace_change_count +=
                group.group_kpi.workspace_change_count;
        }
        out
    }
}

pub(super) struct LocalBoardAnalytics {
    pub(super) daily_history: Vec<LocalActivityDay>,
    pub(super) weekly_12w: Vec<LocalActivityPeriod>,
    pub(super) monthly_12m: Vec<LocalActivityPeriod>,
    pub(super) skill_usage: Vec<(String, usize)>,
    pub(super) rhythm_24h: [usize; 24],
    pub(super) readonly_works: usize,
    pub(super) readwrite_works: usize,
}

/// Computes dirty-cached local activity series (294 days, 12 weeks, 12 months),
/// 24-hour rhythm, top skills/MCP counts, and child Work permission breakdown.
pub(super) fn compute_local_analytics_in_tz(
    groups: &[SessionBoardGroup],
    now_ms: u64,
    tz_offset_secs: i32,
) -> LocalBoardAnalytics {
    const HISTORY_DAYS: usize = 294;
    let today = local_naive_date(now_ms, tz_offset_secs);

    let mut day_map: BTreeMap<LocalDateKey, (usize, usize, usize)> =
        BTreeMap::new();
    let mut month_map: BTreeMap<(i32, u32), (usize, usize, usize)> =
        BTreeMap::new();
    let mut skill_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut rhythm_24h = [0_usize; 24];
    let mut readonly_works = 0_usize;
    let mut readwrite_works = 0_usize;

    for group in groups {
        if group.archived {
            continue;
        }
        if let Some(date_key) =
            bucket_date_for_session(group.updated_at, now_ms, tz_offset_secs)
        {
            let entry = day_map.entry(date_key).or_default();
            entry.0 += 1;
            entry.2 += group.group_kpi.formal_deliverable_count;
            let m_entry = month_map
                .entry((date_key.0, u32::from(date_key.1)))
                .or_default();
            m_entry.0 += 1;
            m_entry.2 += group.group_kpi.formal_deliverable_count;
        }
        if let Some(hour) = local_hour(group.updated_at, tz_offset_secs)
            && hour < 24
        {
            rhythm_24h[hour] += 1;
        }
        for skill in &group.router_context_stats.skill_mentions {
            *skill_counts.entry(skill.clone()).or_default() += 1;
        }
        for mcp in &group.router_context_stats.mcp_tools {
            *skill_counts.entry(mcp.clone()).or_default() += 1;
        }
        for branch in &group.branches {
            if let SkillLabel::Literal(name) = &branch.skill_label {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    *skill_counts.entry(trimmed.to_owned()).or_default() += 1;
                }
            }
        }
        for worker in &group.child_workers {
            match worker.access_mode {
                WorkAccessMode::ReadOnly => readonly_works += 1,
                WorkAccessMode::ReadWrite => readwrite_works += 1,
            }
            let ts = if worker.updated_at > 0 {
                worker.updated_at
            } else {
                group.updated_at
            };
            if let Some(date_key) =
                bucket_date_for_session(ts, now_ms, tz_offset_secs)
            {
                day_map.entry(date_key).or_default().1 += 1;
                month_map
                    .entry((date_key.0, u32::from(date_key.1)))
                    .or_default()
                    .1 += 1;
            }
            if let Some(hour) = local_hour(ts, tz_offset_secs)
                && hour < 24
            {
                rhythm_24h[hour] += 1;
            }
            for skill in &worker.context_stats.skill_mentions {
                *skill_counts.entry(skill.clone()).or_default() += 1;
            }
            for mcp in &worker.context_stats.mcp_tools {
                *skill_counts.entry(mcp.clone()).or_default() += 1;
            }
        }
    }

    let mut daily_history = Vec::with_capacity(HISTORY_DAYS);
    if let Some(today_date) = today {
        for back in (0..HISTORY_DAYS).rev() {
            let date =
                today_date - Duration::days(i64::try_from(back).unwrap_or(0));
            let date_key = naive_date_key(date);
            let (tasks, dispatched_works, deliverables) =
                day_map.get(&date_key).copied().unwrap_or_default();
            daily_history.push(LocalActivityDay {
                date_key,
                year: date_key.0,
                month: date_key.1,
                day: date_key.2,
                tasks,
                dispatched_works,
                deliverables,
            });
        }
    }

    let mut weekly_12w = Vec::with_capacity(12);
    if let Some(today_date) = today {
        let monday_offset =
            i64::from(today_date.weekday().num_days_from_monday());
        let this_monday = today_date - Duration::days(monday_offset);
        for back_w in (0..12_i64).rev() {
            let week_start = this_monday - Duration::weeks(back_w);
            let week_end = week_start + Duration::days(6);
            let mut tasks = 0_usize;
            let mut dispatched_works = 0_usize;
            let mut deliverables = 0_usize;
            for offset in 0..7_i64 {
                let d = week_start + Duration::days(offset);
                let key = naive_date_key(d);
                if let Some((t, w, del)) = day_map.get(&key) {
                    tasks += t;
                    dispatched_works += w;
                    deliverables += del;
                }
            }
            weekly_12w.push(LocalActivityPeriod {
                label: format!("W{:02}", week_start.iso_week().week()),
                range: format!(
                    "{}/{}-{}/{}",
                    week_start.month(),
                    week_start.day(),
                    week_end.month(),
                    week_end.day()
                ),
                tasks,
                dispatched_works,
                deliverables,
            });
        }
    }

    let mut monthly_12m = Vec::with_capacity(12);
    if let Some(today_date) = today {
        let cur_y = today_date.year();
        let cur_m = today_date.month();
        for back_m in (0..12_i32).rev() {
            let (y, m) = shift_year_month(cur_y, cur_m, -back_m);
            let (tasks, dispatched_works, deliverables) =
                month_map.get(&(y, m)).copied().unwrap_or_default();
            monthly_12m.push(LocalActivityPeriod {
                label: format!("{y:04}-{m:02}"),
                range: String::new(),
                tasks,
                dispatched_works,
                deliverables,
            });
        }
    }

    let mut skill_usage: Vec<(String, usize)> =
        skill_counts.into_iter().collect();
    skill_usage.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    skill_usage.truncate(8);

    LocalBoardAnalytics {
        daily_history,
        weekly_12w,
        monthly_12m,
        skill_usage,
        rhythm_24h,
        readonly_works,
        readwrite_works,
    }
}

pub(super) const fn accumulate_kpi(
    kpi: &mut BoardKpiSummary,
    branch: &WorkBranchSummary,
) {
    if branch.is_workspace_change {
        kpi.workspace_change_count += 1;
        return;
    }
    match &branch.phase {
        BranchPhase::NeedsApproval { .. }
        | BranchPhase::DeliveryFailed
        | BranchPhase::Queued {
            state: ReceiptState::Dead | ReceiptState::Quarantined,
            ..
        } => {
            kpi.total_branches += 1;
            kpi.approval_count += 1;
        }
        BranchPhase::Running { .. }
        | BranchPhase::Queued {
            state:
                ReceiptState::Queued
                | ReceiptState::Running
                | ReceiptState::Retrying,
            ..
        } => {
            kpi.total_branches += 1;
            kpi.running_count += 1;
        }
        BranchPhase::Delivered { .. } => {
            kpi.total_branches += 1;
            kpi.delivered_count += 1;
            kpi.formal_deliverable_count += 1;
            match branch.format {
                DeliverableFormat::Sheet => kpi.sheet_count += 1,
                DeliverableFormat::Slides => kpi.slides_count += 1,
                DeliverableFormat::Doc => kpi.doc_count += 1,
                DeliverableFormat::Pdf => kpi.pdf_count += 1,
                DeliverableFormat::Markdown => kpi.markdown_count += 1,
                DeliverableFormat::CodeWeb => kpi.code_count += 1,
                DeliverableFormat::Other => kpi.other_count += 1,
            }
        }
        BranchPhase::Queued {
            state: ReceiptState::Completed | ReceiptState::Cancelled,
            ..
        }
        | BranchPhase::Idle => {}
    }
}
