//! Private recurring task schedule policy, DST-aware evaluation via `jiff`,
//! atomic metadata updates, and same-local-day idempotent wake transitions.

use super::{
    Outcome, Store, Task, err, is_main_owned_in, one, persist, task_meta,
};
use jiff::{
    Timestamp,
    civil::{Date, Time, Weekday as CivilWeekday},
    tz::TimeZone,
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];

    pub(crate) fn parse(raw: &str) -> Outcome<Self> {
        match raw {
            "mon" => Ok(Self::Mon),
            "tue" => Ok(Self::Tue),
            "wed" => Ok(Self::Wed),
            "thu" => Ok(Self::Thu),
            "fri" => Ok(Self::Fri),
            "sat" => Ok(Self::Sat),
            "sun" => Ok(Self::Sun),
            _ => Err("invalid schedule day: expected mon..sun".into()),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Mon => "mon",
            Self::Tue => "tue",
            Self::Wed => "wed",
            Self::Thu => "thu",
            Self::Fri => "fri",
            Self::Sat => "sat",
            Self::Sun => "sun",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Mon => 0,
            Self::Tue => 1,
            Self::Wed => 2,
            Self::Thu => 3,
            Self::Fri => 4,
            Self::Sat => 5,
            Self::Sun => 6,
        }
    }

    fn from_civil(day: CivilWeekday) -> Self {
        match day {
            CivilWeekday::Monday => Self::Mon,
            CivilWeekday::Tuesday => Self::Tue,
            CivilWeekday::Wednesday => Self::Wed,
            CivilWeekday::Thursday => Self::Thu,
            CivilWeekday::Friday => Self::Fri,
            CivilWeekday::Saturday => Self::Sat,
            CivilWeekday::Sunday => Self::Sun,
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReportPolicy {
    #[default]
    EveryRun,
    WhenItMatters,
}

impl ReportPolicy {
    pub(crate) fn parse(raw: &str) -> Outcome<Self> {
        match raw {
            "every_run" => Ok(Self::EveryRun),
            "when_it_matters" => Ok(Self::WhenItMatters),
            _ => Err(
                "invalid schedule report: expected every_run or when_it_matters"
                    .into(),
            ),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::EveryRun => "every_run",
            Self::WhenItMatters => "when_it_matters",
        }
    }
}

/// Private recurring prompt. Redacted in `Debug` so it never leaks into logs
/// or public `Snapshot` debug output.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ScheduleBrief(String);

impl ScheduleBrief {
    pub(crate) fn parse(raw: &str) -> Outcome<Self> {
        if raw.contains('\0') {
            return Err(
                "schedule brief contains invalid control character".into()
            );
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("schedule brief must be non-empty".into());
        }
        Ok(Self(trimmed.to_owned()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ScheduleBrief {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TzChange {
    /// Omitted on update: keep existing fixed IANA timezone or floating mode.
    Keep,
    /// Explicit `null`: reset to floating user-local timezone.
    Floating,
    /// Explicit validated canonical IANA timezone name (never a fixed offset).
    Fixed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScheduleInput {
    pub(crate) at: String,
    pub(crate) tzid: TzChange,
    pub(crate) days: Option<Vec<Weekday>>,
    pub(crate) brief: Option<ScheduleBrief>,
    pub(crate) report: ReportPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScheduleChange {
    Set(ScheduleInput),
    Clear,
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// Private recurring schedule persisted on the original `Task` row.
/// Excluded from public `Snapshot` JSON and redacted in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TaskSchedule {
    pub(crate) at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tzid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) days: Option<Vec<Weekday>>,
    pub(crate) brief: ScheduleBrief,
    #[serde(default)]
    pub(crate) report: ReportPolicy,
    pub(crate) not_before: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_local_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_run_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) awaiting_schedule: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) policy_version: u64,
}

impl std::fmt::Debug for TaskSchedule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

pub(crate) fn is_valid_auth_digest(raw: &str) -> bool {
    raw.len() == 64
        && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Immutable private instruction bound to one claimed task revision so
/// subsequent schedule edits cannot contaminate an already-claimed run.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScheduledRun {
    pub(crate) revision: u64,
    pub(crate) schedule_version: u64,
    pub(crate) local_date: String,
    #[serde(default)]
    pub(crate) report: ReportPolicy,
    pub(crate) brief: ScheduleBrief,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) auth_digest: Option<String>,
}

impl ScheduledRun {
    pub(crate) fn matches_revision(&self, revision: u64) -> bool {
        self.revision == revision
            && self.schedule_version > 0
            && !self.local_date.is_empty()
            && !self.brief.as_str().is_empty()
            && matches!(
                self.report,
                ReportPolicy::EveryRun | ReportPolicy::WhenItMatters
            )
    }
}

impl std::fmt::Debug for ScheduledRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScheduleOccurrence {
    pub(crate) local_date: Date,
    pub(crate) scheduled_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScheduleTicket {
    pub(crate) task_id: String,
    pub(crate) schedule_version: u64,
    pub(crate) local_date: Date,
    pub(crate) scheduled_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScheduleStatus {
    Inactive,
    Next(ScheduleOccurrence),
    Due(ScheduleTicket),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScheduledWake {
    pub(crate) task_id: String,
    pub(crate) revision: u64,
    pub(crate) schedule_version: u64,
    pub(crate) local_date: Date,
    pub(crate) report: ReportPolicy,
    pub(crate) brief: ScheduleBrief,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaimRejection {
    Unauthorized,
    MissingTask,
    InactiveTask,
    StaleTicket,
    AlreadyRanLocalDate,
    NotDue,
    TaskBusy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClaimOutcome {
    Claimed(ScheduledWake),
    Rejected(ClaimRejection),
}

#[derive(Default)]
pub(crate) struct TaskPatch {
    pub(crate) name: Option<String>,
    pub(crate) note: Option<Option<task_meta::PrivateNote>>,
    pub(crate) archived: Option<bool>,
    pub(crate) put_off: Option<Option<String>>,
    pub(crate) schedule: Option<ScheduleChange>,
    pub(crate) wait_for_schedule: bool,
}

enum ResolvedZone<'a> {
    Fixed(TimeZone),
    Floating(&'a TimeZone),
}

impl ResolvedZone<'_> {
    fn tz(&self) -> &TimeZone {
        match self {
            Self::Fixed(tz) => tz,
            Self::Floating(tz) => tz,
        }
    }
}

pub(crate) fn parse_at(raw: &str) -> Outcome<(String, Time)> {
    if !raw.is_ascii() || raw != raw.trim() {
        return Err("invalid schedule time: expected H:MM or HH:MM".into());
    }
    let Some((h_str, m_str)) = raw.split_once(':') else {
        return Err("invalid schedule time: expected H:MM or HH:MM".into());
    };
    if !(1..=2).contains(&h_str.len())
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("invalid schedule time: expected H:MM or HH:MM".into());
    }
    let hour: u8 = h_str.parse().map_err(|_| "invalid schedule hour")?;
    let minute: u8 = m_str.parse().map_err(|_| "invalid schedule minute")?;
    if hour > 23 || minute > 59 {
        return Err("schedule time out of range".into());
    }
    let canonical = format!("{hour:02}:{minute:02}");
    let time = canonical
        .parse::<Time>()
        .map_err(|_| "invalid schedule time")?;
    Ok((canonical, time))
}

fn is_offset_like_tz(raw: &str) -> bool {
    let upper = raw.to_ascii_uppercase();
    let has_offset_suffix = |prefix: &str| {
        upper
            .strip_prefix(prefix)
            .and_then(|rest| rest.as_bytes().first())
            .is_some_and(|b| matches!(b, b'+' | b'-' | b'0'))
    };
    raw.starts_with('+')
        || raw.starts_with('-')
        || raw.contains('+')
        || upper == "Z"
        || upper.starts_with("UTC-")
        || has_offset_suffix("GMT")
        || has_offset_suffix("ETC/GMT")
}

pub(crate) fn validate_iana_tzid(raw: &str) -> Outcome<(String, TimeZone)> {
    if raw.is_empty()
        || !raw.is_ascii()
        || raw != raw.trim()
        || raw.contains('\0')
        || is_offset_like_tz(raw)
    {
        return Err(
            "invalid schedule tzid: expected an IANA timezone name, not an offset"
                .into(),
        );
    }
    let tz = TimeZone::get(raw).map_err(|_| "unknown schedule timezone")?;
    let canonical = tz
        .iana_name()
        .ok_or("unknown schedule timezone")?
        .to_owned();
    Ok((canonical, tz))
}

fn parse_days(value: &Value) -> Outcome<Option<Vec<Weekday>>> {
    match value {
        Value::Null => Ok(None),
        Value::Array(items) => {
            if items.is_empty() {
                return Err(
                    "schedule days must be non-empty when specified".into()
                );
            }
            let mut seen = [false; 7];
            for item in items {
                let raw = item
                    .as_str()
                    .ok_or("schedule days must contain mon..sun strings")?;
                let day = Weekday::parse(raw)?;
                seen[day.index()] = true;
            }
            if seen.iter().all(|present| *present) {
                return Ok(None);
            }
            let ordered = Weekday::ALL
                .into_iter()
                .filter(|day| seen[day.index()])
                .collect();
            Ok(Some(ordered))
        }
        _ => Err("schedule days must be an array of mon..sun or null".into()),
    }
}

impl ScheduleInput {
    pub(crate) fn parse(value: &Value) -> Outcome<Self> {
        let obj = value.as_object().ok_or("schedule must be an object")?;
        Self::parse_object(obj)
    }

    fn parse_object(obj: &Map<String, Value>) -> Outcome<Self> {
        for key in obj.keys() {
            if !matches!(
                key.as_str(),
                "at" | "tzid" | "days" | "brief" | "report"
            ) {
                return Err(format!("unsupported schedule field: {key}"));
            }
        }
        let raw_at = obj
            .get("at")
            .and_then(Value::as_str)
            .ok_or("schedule.at must be an H:MM or HH:MM string")?;
        let (at, _) = parse_at(raw_at)?;

        let tzid = match obj.get("tzid") {
            None => TzChange::Keep,
            Some(Value::Null) => TzChange::Floating,
            Some(Value::String(raw)) => {
                TzChange::Fixed(validate_iana_tzid(raw)?.0)
            }
            Some(_) => {
                return Err(
                    "schedule.tzid must be an IANA timezone string or null"
                        .into(),
                );
            }
        };

        let days = match obj.get("days") {
            None => None,
            Some(val) => parse_days(val)?,
        };

        let brief = match obj.get("brief") {
            None => None,
            Some(Value::String(raw)) => Some(ScheduleBrief::parse(raw)?),
            Some(_) => {
                return Err("schedule.brief must be a non-empty string".into());
            }
        };

        let report = match obj.get("report") {
            None => ReportPolicy::EveryRun,
            Some(Value::String(raw)) => ReportPolicy::parse(raw)?,
            Some(_) => {
                return Err(
                    "schedule.report must be every_run or when_it_matters"
                        .into(),
                );
            }
        };

        Ok(Self {
            at,
            tzid,
            days,
            brief,
            report,
        })
    }

    pub(crate) fn resolve(
        &self,
        existing: Option<&TaskSchedule>,
        fallback_brief: Option<&str>,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<TaskSchedule> {
        let (at, _) = parse_at(&self.at)?;
        let tzid = match &self.tzid {
            TzChange::Keep => existing.and_then(|s| s.tzid.clone()),
            TzChange::Floating => None,
            TzChange::Fixed(iana) => Some(validate_iana_tzid(iana)?.0),
        };
        let brief = if let Some(explicit) = &self.brief {
            explicit.clone()
        } else if let Some(prev) = existing {
            prev.brief.clone()
        } else if let Some(fallback) = fallback_brief {
            ScheduleBrief::parse(fallback)?
        } else {
            return Err("schedule brief is required".into());
        };
        let resolved = TaskSchedule {
            at,
            tzid,
            days: self.days.clone(),
            brief,
            report: self.report,
            not_before: now.to_string(),
            last_local_date: existing.and_then(|s| s.last_local_date.clone()),
            last_run_revision: existing.and_then(|s| s.last_run_revision),
            awaiting_schedule: existing.is_some_and(|s| s.awaiting_schedule),
            policy_version: 0,
        };
        resolved.evaluate_for_task("", 0, now, local_tz)?;
        Ok(resolved)
    }

    pub(crate) fn matches_existing(
        &self,
        existing: &TaskSchedule,
        fallback_brief: &str,
    ) -> bool {
        let expected_tzid = match &self.tzid {
            TzChange::Fixed(iana) => Some(iana.as_str()),
            TzChange::Keep | TzChange::Floating => None,
        };
        let expected_brief = match &self.brief {
            Some(brief) => brief.as_str(),
            None => fallback_brief.trim(),
        };
        existing.at == self.at
            && existing.tzid.as_deref() == expected_tzid
            && existing.days == self.days
            && existing.report == self.report
            && existing.brief.as_str() == expected_brief
    }
}

impl ScheduleChange {
    pub(crate) fn parse(value: &Value) -> Outcome<Self> {
        match value {
            Value::Null => Ok(Self::Clear),
            Value::Object(obj) => {
                ScheduleInput::parse_object(obj).map(Self::Set)
            }
            _ => Err("schedule must be an object or null".into()),
        }
    }
}

impl TaskSchedule {
    fn resolve_zone<'a>(
        &self,
        local_tz: &'a TimeZone,
    ) -> Outcome<ResolvedZone<'a>> {
        match &self.tzid {
            Some(iana) => {
                validate_iana_tzid(iana).map(|(_, tz)| ResolvedZone::Fixed(tz))
            }
            None => Ok(ResolvedZone::Floating(local_tz)),
        }
    }

    fn matches_date(&self, date: Date) -> Outcome<bool> {
        match &self.days {
            None => Ok(true),
            Some(days) if days.is_empty() => {
                Err("invalid schedule days".into())
            }
            Some(days) => {
                Ok(days.contains(&Weekday::from_civil(date.weekday())))
            }
        }
    }

    pub(crate) fn evaluate_for_task(
        &self,
        task_id: &str,
        schedule_version: u64,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<ScheduleStatus> {
        let (_, time) = parse_at(&self.at)?;
        let zone = self.resolve_zone(local_tz)?;
        let tz = zone.tz();
        let not_before = self
            .not_before
            .parse::<Timestamp>()
            .map_err(|_| "invalid schedule anchor")?;
        let last_date = self
            .last_local_date
            .as_deref()
            .map(|raw| {
                raw.parse::<Date>()
                    .map_err(|_| "invalid schedule watermark".to_owned())
            })
            .transpose()?;
        let at_for = |day: Date| -> Outcome<Timestamp> {
            // Jiff's compatible mapping moves a spring gap forward and selects
            // the first instant in a repeated hour.
            tz.to_timestamp(day.to_datetime(time))
                .map_err(|_| "scheduled time out of range".to_owned())
        };

        let today = tz.to_datetime(now).date();
        if self.matches_date(today)?
            && last_date.is_none_or(|last| today > last)
        {
            let today_at = at_for(today)?;
            if today_at > not_before && today_at <= now {
                return Ok(ScheduleStatus::Due(ScheduleTicket {
                    task_id: task_id.to_owned(),
                    schedule_version,
                    local_date: today,
                    scheduled_at: today_at,
                }));
            }
        }

        let floor_ts = now.max(not_before);
        let mut candidate = tz.to_datetime(floor_ts).date();
        if let Some(last) = last_date
            && candidate <= last
        {
            candidate =
                last.tomorrow().map_err(|_| "scheduled date out of range")?;
        }
        for _ in 0..14 {
            if self.matches_date(candidate)? {
                let scheduled_at = at_for(candidate)?;
                if scheduled_at > floor_ts {
                    return Ok(ScheduleStatus::Next(ScheduleOccurrence {
                        local_date: candidate,
                        scheduled_at,
                    }));
                }
            }
            candidate = candidate
                .tomorrow()
                .map_err(|_| "scheduled date out of range")?;
        }
        Err("unable to compute next scheduled run".into())
    }
}

impl Task {
    pub(crate) fn schedule(&self) -> Option<&TaskSchedule> {
        self.schedule.as_ref()
    }

    /// Main-only schedule projection. `brief` is only emitted for Main reads
    /// that explicitly request it. Floating plans need a system timezone.
    pub(crate) fn schedule_view(
        &self,
        now: Timestamp,
        with_brief: bool,
    ) -> Outcome<Option<Value>> {
        let Some(sched) = self.schedule.as_ref() else {
            return Ok(None);
        };
        let local_tz = match &sched.tzid {
            Some(_) => TimeZone::UTC,
            None => TimeZone::try_system()
                .map_err(|_| "system timezone unavailable for schedule")?,
        };
        let next_run_at = match self.evaluate_schedule(now, &local_tz)? {
            ScheduleStatus::Next(o) => Some(o.scheduled_at.as_millisecond()),
            ScheduleStatus::Due(t) => Some(t.scheduled_at.as_millisecond()),
            ScheduleStatus::Inactive => None,
        };
        let mut view = serde_json::json!({
            "at": sched.at.as_str(),
            "report": sched.report.as_str(),
        });
        if let Some(next_run_at) = next_run_at {
            view["nextRunAt"] =
                serde_json::json!(task_meta::format_utc_ms(next_run_at));
        }
        if let Some(tzid) = &sched.tzid {
            view["tzid"] = serde_json::json!(tzid.as_str());
        }
        if let Some(days) = &sched.days {
            view["days"] = Value::Array(
                days.iter().map(|day| Value::from(day.as_str())).collect(),
            );
        }
        if with_brief {
            view["brief"] = serde_json::json!(sched.brief.as_str());
        }
        Ok(Some(view))
    }

    pub(crate) fn schedule_version(&self) -> u64 {
        self.schedule_version
    }

    pub(crate) fn schedule_policy_version(&self) -> Option<u64> {
        self.schedule
            .as_ref()
            .map(|s| s.policy_version)
            .filter(|&v| v > 0)
    }

    pub(crate) fn scheduled_run(&self) -> Option<&ScheduledRun> {
        self.scheduled_run
            .as_ref()
            .filter(|run| run.matches_revision(self.revision))
    }

    pub(crate) fn is_scheduled_revision(&self) -> bool {
        self.scheduled_run().is_some()
            || self
                .schedule
                .as_ref()
                .is_some_and(|s| s.last_run_revision == Some(self.revision))
    }

    /// Returns `(policy_version, auth_digest)` only when this task's active
    /// revision is a scheduled run whose `schedule_version`, active schedule
    /// policy, and claim-time auth digest still match the current schedule.
    pub(crate) fn active_scheduled_run_binding(&self) -> Option<(u64, &str)> {
        let run = self.scheduled_run()?;
        let sched = self.schedule.as_ref()?;
        if self.archived
            || self.status == "stopped"
            || sched.policy_version == 0
            || self.schedule_version != run.schedule_version
            || sched.report != run.report
        {
            return None;
        }
        let digest = run.auth_digest.as_deref()?;
        if !is_valid_auth_digest(digest) {
            return None;
        }
        Some((sched.policy_version, digest))
    }

    pub(crate) fn same_scheduled_binding(&self, other: &Self) -> bool {
        self.scheduled_run == other.scheduled_run
            && self.schedule_version == other.schedule_version
            && self.schedule_policy_version() == other.schedule_policy_version()
            && self.active_scheduled_run_binding()
                == other.active_scheduled_run_binding()
    }

    pub(crate) fn attach_initial_schedule(
        &mut self,
        input: &ScheduleInput,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<()> {
        if self.archived || self.status == "stopped" {
            return Err("cannot schedule a stopped or archived task".into());
        }
        let fallback = self.requests.last().map(|r| r.brief.as_str());
        let mut resolved = input.resolve(None, fallback, now, local_tz)?;
        let next_version = self
            .schedule_version
            .checked_add(1)
            .ok_or("schedule version exhausted")?;
        resolved.policy_version = next_version;
        self.schedule = Some(resolved);
        self.schedule_version = next_version;
        Ok(())
    }

    /// Place an idle or unstarted scheduled task into the private waiting-for-
    /// schedule state while keeping its IPC status `"paused"`. Never overrides
    /// a manual user pause or an unverified/in-flight task state.
    pub(crate) fn wait_for_schedule(&mut self) -> Outcome<()> {
        if self.archived
            || self.waiting.is_some()
            || self.private_action.is_some()
            || self.pending_input.is_some()
            || self.put_off.is_some()
            || !self.staged.is_empty()
        {
            return Err("task cannot enter schedule wait state".into());
        }
        let can_wait = (self.status == "done"
            && self.received == self.revision)
            || (self.status == "queued" && self.received == 0)
            || (self.status == "paused"
                && (self.received == 0
                    || self
                        .schedule
                        .as_ref()
                        .is_some_and(|s| s.awaiting_schedule)));
        if !can_wait {
            return Err("task cannot enter schedule wait state".into());
        }
        let sched = self
            .schedule
            .as_mut()
            .ok_or("cannot wait for schedule without an active schedule")?;
        self.status = "paused".into();
        sched.awaiting_schedule = true;
        Ok(())
    }

    pub(crate) fn evaluate_schedule(
        &self,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<ScheduleStatus> {
        if self.archived || self.status == "stopped" {
            return Ok(ScheduleStatus::Inactive);
        }
        let Some(sched) = self.schedule.as_ref() else {
            return Ok(ScheduleStatus::Inactive);
        };
        sched.evaluate_for_task(&self.id, self.schedule_version, now, local_tz)
    }

    pub(crate) fn is_idle_for_schedule_wake(&self) -> bool {
        if self.archived
            || self.waiting.is_some()
            || self.private_action.is_some()
            || self.pending_input.is_some()
            || self.put_off.is_some()
        {
            return false;
        }
        let Some(sched) = self.schedule.as_ref() else {
            return false;
        };
        match self.status.as_str() {
            "done" | "incomplete" | "failed" => self.received == self.revision,
            "paused" => sched.awaiting_schedule && self.staged.is_empty(),
            _ => false,
        }
    }
}

fn load_task_optional(db: &Connection, id: &str) -> Outcome<Option<Task>> {
    let raw = db
        .query_row("SELECT body FROM task_chat WHERE id=?", [id], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(err)?;
    raw.map(|s| serde_json::from_str(&s).map_err(err))
        .transpose()
}

fn claim_due_loaded(
    db: &Connection,
    mut task: Task,
    ticket: &ScheduleTicket,
    auth_digest: Option<String>,
    now: Timestamp,
    local_tz: &TimeZone,
) -> Outcome<ClaimOutcome> {
    if !is_main_owned_in(db, &task)?
        || task.archived
        || task.status == "stopped"
    {
        return Ok(ClaimOutcome::Rejected(ClaimRejection::InactiveTask));
    }
    let Some(sched) = task.schedule.as_ref() else {
        return Ok(ClaimOutcome::Rejected(ClaimRejection::StaleTicket));
    };
    if task.schedule_version != ticket.schedule_version {
        return Ok(ClaimOutcome::Rejected(ClaimRejection::StaleTicket));
    }
    if let Some(last) = sched.last_local_date.as_deref() {
        let last_date = last
            .parse::<Date>()
            .map_err(|_| "invalid schedule watermark")?;
        if last_date >= ticket.local_date {
            return Ok(ClaimOutcome::Rejected(
                ClaimRejection::AlreadyRanLocalDate,
            ));
        }
    }
    match task.evaluate_schedule(now, local_tz)? {
        ScheduleStatus::Due(current)
            if current.local_date == ticket.local_date
                && current.scheduled_at == ticket.scheduled_at => {}
        ScheduleStatus::Due(_) => {
            return Ok(ClaimOutcome::Rejected(ClaimRejection::StaleTicket));
        }
        ScheduleStatus::Next(_) => {
            return Ok(ClaimOutcome::Rejected(ClaimRejection::NotDue));
        }
        ScheduleStatus::Inactive => {
            return Ok(ClaimOutcome::Rejected(ClaimRejection::InactiveTask));
        }
    }
    if !task.is_idle_for_schedule_wake() {
        return Ok(ClaimOutcome::Rejected(ClaimRejection::TaskBusy));
    }

    task.advance_revision();
    task.status = "queued".into();
    task.feedback.clear();
    task.skill_reads.clear();
    task.progress = None;
    task.pending_input = None;
    task.report = None;
    task.waiting = None;
    task.private_action = None;
    task.put_off = None;
    task.ended_at = None;

    let next_version = task
        .schedule_version
        .checked_add(1)
        .ok_or("schedule version exhausted")?;
    let sched = task.schedule.as_mut().ok_or("missing task schedule")?;
    sched.awaiting_schedule = false;
    sched.last_local_date = Some(ticket.local_date.to_string());
    sched.last_run_revision = Some(task.revision);
    let report = sched.report;
    let brief = sched.brief.clone();
    task.schedule_version = next_version;
    task.scheduled_run = Some(ScheduledRun {
        revision: task.revision,
        schedule_version: next_version,
        local_date: ticket.local_date.to_string(),
        report,
        brief: brief.clone(),
        auth_digest,
    });

    persist(db, &task)?;
    Ok(ClaimOutcome::Claimed(ScheduledWake {
        task_id: task.id,
        revision: task.revision,
        schedule_version: next_version,
        local_date: ticket.local_date,
        report,
        brief,
    }))
}

impl Store {
    pub(crate) fn wakeable_due_tasks(
        &self,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<Vec<(ScheduleTicket, u64)>> {
        let mut due = Vec::new();
        for task in self.tasks()? {
            if self.active.contains_key(&task.id)
                || !task.is_idle_for_schedule_wake()
                || !self.is_main_owned(&task)?
            {
                continue;
            }
            let Some(policy_version) = task.schedule_policy_version() else {
                continue;
            };
            if let ScheduleStatus::Due(ticket) =
                task.evaluate_schedule(now, local_tz)?
            {
                due.push((ticket, policy_version));
            }
        }
        Ok(due)
    }

    pub(crate) fn claim_authorized_run(
        &mut self,
        ticket: &ScheduleTicket,
        expected_policy_version: u64,
        auth_digest: String,
        now: Timestamp,
        local_tz: &TimeZone,
        revoked: impl Fn() -> bool,
    ) -> Outcome<ClaimOutcome> {
        let tx = self.db.transaction().map_err(err)?;
        let Some(task) = load_task_optional(&tx, &ticket.task_id)? else {
            return Ok(ClaimOutcome::Rejected(ClaimRejection::MissingTask));
        };
        if revoked()
            || expected_policy_version == 0
            || !is_valid_auth_digest(&auth_digest)
            || task.schedule_policy_version() != Some(expected_policy_version)
        {
            return Ok(ClaimOutcome::Rejected(ClaimRejection::Unauthorized));
        }
        if self.active.contains_key(&ticket.task_id) {
            return Ok(ClaimOutcome::Rejected(ClaimRejection::TaskBusy));
        }
        let outcome = claim_due_loaded(
            &tx,
            task,
            ticket,
            Some(auth_digest),
            now,
            local_tz,
        )?;
        if matches!(outcome, ClaimOutcome::Claimed(_)) {
            if revoked() {
                return Ok(ClaimOutcome::Rejected(
                    ClaimRejection::Unauthorized,
                ));
            }
            tx.commit().map_err(err)?;
        }
        Ok(outcome)
    }

    pub(crate) fn apply_task_patch(
        &mut self,
        task_id: &str,
        patch: TaskPatch,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<Task> {
        let new_name = patch
            .name
            .as_deref()
            .map(task_meta::validate_name)
            .transpose()?;
        if patch.put_off.is_some() && patch.archived == Some(true) {
            return Err("cannot set putOff and archived=true together".into());
        }
        if matches!(patch.schedule, Some(ScheduleChange::Set(_)))
            && patch.archived == Some(true)
        {
            return Err("cannot set schedule and archived=true together".into());
        }
        if patch.wait_for_schedule
            && (!matches!(patch.schedule, Some(ScheduleChange::Set(_)))
                || patch.archived == Some(true)
                || patch.put_off.is_some())
        {
            return Err("conflicting schedule wait patch".into());
        }
        if let Some(Some(until)) = &patch.put_off {
            task_meta::parse_iso8601_tz_ms(until)?;
        }

        let tx = self.db.transaction().map_err(err)?;
        let mut task =
            one(&tx, "SELECT body FROM task_chat WHERE id=?", [task_id])?;
        if !is_main_owned_in(&tx, &task)? {
            return Err("unknown task".into());
        }

        let effective_archived = patch.archived.unwrap_or(task.archived);
        let resolved_schedule = match &patch.schedule {
            Some(ScheduleChange::Set(input)) => {
                if effective_archived {
                    return Err("cannot set schedule on archived task".into());
                }
                if task.status == "stopped" {
                    return Err("cannot set schedule on stopped task".into());
                }
                let fallback = task.requests.last().map(|r| r.brief.as_str());
                Some(Some(input.resolve(
                    task.schedule.as_ref(),
                    fallback,
                    now,
                    local_tz,
                )?))
            }
            Some(ScheduleChange::Clear) => Some(None),
            None => None,
        };

        let wait_id = if patch.put_off.is_some() {
            if effective_archived || task.status != "waiting" {
                return Err(
                    "putOff requires the task to be waiting for the user's answer"
                        .into(),
                );
            }
            Some(
                task.waiting
                    .as_ref()
                    .map(|w| w.wait_id.clone())
                    .ok_or("putOff requires an active wait on this task")?,
            )
        } else {
            None
        };

        let mut dirty = false;
        let mut cancel_active = false;
        if let Some(name) = new_name {
            if task.initial_title.is_none() && name != task.title {
                task.initial_title = Some(task.title.clone());
            }
            task.title = name;
            task.title_version = task.title_version.saturating_add(1);
            dirty = true;
        }
        if let Some(note) = patch.note {
            task.private_note = note;
            task.note_version = task.note_version.saturating_add(1);
            dirty = true;
        }
        if let Some(flag) = patch.archived {
            if flag {
                if !task_meta::is_ended_status(&task.status)
                    && task.status != "unknown"
                {
                    task.stop(false);
                } else if task.status == "unknown" {
                    task.waiting = None;
                    task.put_off = None;
                }
                if task.schedule.take().is_some() {
                    task.schedule_version = task
                        .schedule_version
                        .checked_add(1)
                        .ok_or("schedule version exhausted")?;
                }
                task.archived = true;
                task.archived_version = task.archived_version.saturating_add(1);
                cancel_active = true;
                dirty = true;
            } else if task.archived {
                task.archived = false;
                task.archived_version = task.archived_version.saturating_add(1);
                dirty = true;
            }
        }
        if let Some(wait_id) = wait_id {
            let until = patch.put_off.flatten();
            task.put_off = Some(task_meta::PutOff { wait_id, until });
            task.put_off_version = task.put_off_version.saturating_add(1);
            dirty = true;
        }
        if let Some(next_schedule) = resolved_schedule {
            let next_version = task
                .schedule_version
                .checked_add(1)
                .ok_or("schedule version exhausted")?;
            let keep_awaiting = task.status == "paused"
                && task.schedule.as_ref().is_some_and(|s| s.awaiting_schedule);
            task.schedule = next_schedule.map(|mut sched| {
                sched.policy_version = next_version;
                sched.awaiting_schedule = keep_awaiting;
                sched
            });
            task.schedule_version = next_version;
            if patch.wait_for_schedule {
                if self.active.contains_key(task_id) {
                    return Err(
                        "cannot pause an active task for schedule wait".into(),
                    );
                }
                task.wait_for_schedule()?;
            }
            dirty = true;
        }

        if dirty {
            persist(&tx, &task)?;
            task =
                one(&tx, "SELECT body FROM task_chat WHERE id=?", [task_id])?;
            tx.commit().map_err(err)?;
        }
        if cancel_active && let Some(cancel) = self.active.get(task_id) {
            cancel.cancel();
        }
        Ok(task)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use serde_json::json;

    fn claim_due_in_tx(
        db: &Connection,
        ticket: &ScheduleTicket,
        now: Timestamp,
        local_tz: &TimeZone,
    ) -> Outcome<ClaimOutcome> {
        let Some(task) = load_task_optional(db, &ticket.task_id)? else {
            return Ok(ClaimOutcome::Rejected(ClaimRejection::MissingTask));
        };
        claim_due_loaded(db, task, ticket, None, now, local_tz)
    }

    impl Store {
        fn due_tasks(
            &self,
            now: Timestamp,
            local_tz: &TimeZone,
        ) -> Outcome<Vec<ScheduleTicket>> {
            let mut due = Vec::new();
            for task in self.tasks()? {
                if task.archived
                    || task.status == "stopped"
                    || task.schedule.is_none()
                    || !self.is_main_owned(&task)?
                {
                    continue;
                }
                if let ScheduleStatus::Due(ticket) =
                    task.evaluate_schedule(now, local_tz)?
                {
                    due.push(ticket);
                }
            }
            Ok(due)
        }

        fn claim_scheduled_run(
            &mut self,
            ticket: &ScheduleTicket,
            now: Timestamp,
            local_tz: &TimeZone,
            authorize: impl FnOnce(&Task) -> Outcome<bool>,
        ) -> Outcome<ClaimOutcome> {
            let tx = self.db.transaction().map_err(err)?;
            let Some(task) = load_task_optional(&tx, &ticket.task_id)? else {
                return Ok(ClaimOutcome::Rejected(ClaimRejection::MissingTask));
            };
            if !authorize(&task)? {
                return Ok(ClaimOutcome::Rejected(
                    ClaimRejection::Unauthorized,
                ));
            }
            if self.active.contains_key(&ticket.task_id) {
                return Ok(ClaimOutcome::Rejected(ClaimRejection::TaskBusy));
            }
            let outcome =
                claim_due_loaded(&tx, task, ticket, None, now, local_tz)?;
            if matches!(outcome, ClaimOutcome::Claimed(_)) {
                tx.commit().map_err(err)?;
            }
            Ok(outcome)
        }
    }

    fn ts(raw: &str) -> Timestamp {
        raw.parse().expect("valid test timestamp")
    }

    fn tz(iana: &str) -> TimeZone {
        TimeZone::get(iana).expect("valid test timezone")
    }

    fn done_task(store: &Store, title: &str, brief: &str) -> Task {
        let mut task = Task::first(&crate::id(), title, brief);
        task.status = "done".into();
        task.received = 1;
        store.save(&task).unwrap();
        store.task(&task.id).unwrap()
    }

    #[test]
    fn schedule_input_validation_and_normalization() {
        let utc = tz("UTC");
        let now = ts("2026-04-06T08:00:00Z");

        // Strict H:MM / HH:MM canonicalized to HH:MM.
        let input = ScheduleInput::parse(&json!({
            "at": "9:05",
            "days": ["fri", "mon", "fri", "wed"],
            "brief": "  汇总重点进展  ",
            "report": "when_it_matters",
            "tzid": "Asia/Shanghai",
        }))
        .unwrap();
        assert_eq!(input.at, "09:05");
        assert_eq!(input.tzid, TzChange::Fixed("Asia/Shanghai".into()));
        assert_eq!(
            input.days,
            Some(vec![Weekday::Mon, Weekday::Wed, Weekday::Fri])
        );
        assert_eq!(Weekday::Mon.as_str(), "mon");
        assert_eq!(Weekday::Sun.as_str(), "sun");
        assert_eq!(input.brief.as_ref().unwrap().as_str(), "汇总重点进展");
        assert_eq!(input.report, ReportPolicy::WhenItMatters);
        assert_eq!(input.report.as_str(), "when_it_matters");
        assert_eq!(ReportPolicy::EveryRun.as_str(), "every_run");

        // Zero-padded midnight and 23:59; all seven days collapse to daily (None).
        let all_seven = ScheduleInput::parse(&json!({
            "at": "0:00",
            "days": ["sun", "sat", "fri", "thu", "wed", "tue", "mon", "mon"],
        }))
        .unwrap();
        assert_eq!(all_seven.at, "00:00");
        assert_eq!(all_seven.tzid, TzChange::Keep);
        assert_eq!(all_seven.days, None);
        assert_eq!(all_seven.report, ReportPolicy::EveryRun);

        let null_days_and_tz = ScheduleInput::parse(&json!({
            "at": "23:59",
            "tzid": null,
            "days": null,
        }))
        .unwrap();
        assert_eq!(null_days_and_tz.at, "23:59");
        assert_eq!(null_days_and_tz.tzid, TzChange::Floating);
        assert_eq!(null_days_and_tz.days, None);

        // Clear via null.
        assert_eq!(
            ScheduleChange::parse(&json!(null)).unwrap(),
            ScheduleChange::Clear
        );

        // Brief omitted inherits commission brief on creation, and prior schedule brief on update.
        let created = all_seven
            .resolve(None, Some("原任务委托"), now, &utc)
            .unwrap();
        assert_eq!(created.brief.as_str(), "原任务委托");
        assert_eq!(created.tzid, None);

        let fixed = ScheduleInput::parse(&json!({
            "at": "10:00",
            "tzid": "America/New_York",
            "brief": "周期专用说明",
        }))
        .unwrap()
        .resolve(Some(&created), Some("原任务委托"), now, &utc)
        .unwrap();
        assert_eq!(fixed.tzid.as_deref(), Some("America/New_York"));
        assert_eq!(fixed.brief.as_str(), "周期专用说明");

        // Omitting tzid and brief on update preserves both; null tzid resets to floating.
        let kept = ScheduleInput::parse(&json!({"at": "11:30"}))
            .unwrap()
            .resolve(Some(&fixed), Some("原任务委托"), now, &utc)
            .unwrap();
        assert_eq!(kept.tzid.as_deref(), Some("America/New_York"));
        assert_eq!(kept.brief.as_str(), "周期专用说明");

        let reset_floating = ScheduleInput::parse(&json!({
            "at": "11:30",
            "tzid": null,
        }))
        .unwrap()
        .resolve(Some(&kept), Some("原任务委托"), now, &utc)
        .unwrap();
        assert_eq!(reset_floating.tzid, None);
        assert_eq!(reset_floating.brief.as_str(), "周期专用说明");

        // Geographic IANA zone containing '-' is accepted.
        let hyp = ScheduleInput::parse(&json!({
            "at": "08:00",
            "tzid": "America/Port-au-Prince",
        }))
        .unwrap();
        assert_eq!(hyp.tzid, TzChange::Fixed("America/Port-au-Prince".into()));

        // Invalid time formats.
        for bad_at in [
            json!(""),
            json!("9"),
            json!("9:5"),
            json!("09:5"),
            json!("09:00:00"),
            json!("24:00"),
            json!("25:10"),
            json!("12:60"),
            json!("-1:00"),
            json!("+9:00"),
            json!(" 09:00"),
            json!("09:00 "),
            json!("09:00AM"),
            json!(900),
            json!(null),
        ] {
            assert!(
                ScheduleInput::parse(&json!({"at": bad_at})).is_err(),
                "accepted invalid at: {bad_at}"
            );
        }

        // Invalid / offset tzids.
        for bad_tz in [
            json!(""),
            json!("   "),
            json!("+08:00"),
            json!("-05:00"),
            json!("+0800"),
            json!("Z"),
            json!("z"),
            json!("UTC+8"),
            json!("UTC-5"),
            json!("GMT+8"),
            json!("GMT-5"),
            json!("GMT0"),
            json!("Etc/GMT+8"),
            json!("Etc/GMT-8"),
            json!("Etc/GMT0"),
            json!("Asia/Mars"),
            json!(" Asia/Shanghai "),
            json!("Asia/Shanghai\0"),
            json!(8),
        ] {
            assert!(
                ScheduleInput::parse(&json!({"at": "09:00", "tzid": bad_tz}))
                    .is_err(),
                "accepted invalid tzid: {bad_tz}"
            );
        }

        // Invalid days, brief, report, unknown fields, and missing at.
        for bad in [
            json!({}),
            json!({"at": "09:00", "days": []}),
            json!({"at": "09:00", "days": ["Mon"]}),
            json!({"at": "09:00", "days": ["monday"]}),
            json!({"at": "09:00", "days": ["mon", 2]}),
            json!({"at": "09:00", "days": "mon"}),
            json!({"at": "09:00", "brief": ""}),
            json!({"at": "09:00", "brief": "   \t\n "}),
            json!({"at": "09:00", "brief": "ok\0bad"}),
            json!({"at": "09:00", "brief": null}),
            json!({"at": "09:00", "report": null}),
            json!({"at": "09:00", "report": "never"}),
            json!({"at": "09:00", "extra": true}),
        ] {
            assert!(
                ScheduleInput::parse(&bad).is_err(),
                "accepted invalid schedule object: {bad}"
            );
        }

        // Missing both explicit brief and fallback brief must fail.
        assert!(all_seven.resolve(None, None, now, &utc).is_err());
        assert!(all_seven.resolve(None, Some("   "), now, &utc).is_err());
    }

    #[test]
    fn weekday_timezone_and_strictly_later_first_run() {
        let utc = tz("UTC");
        let shanghai = tz("Asia/Shanghai");
        let new_york = tz("America/New_York");

        // 2026-04-06 is Monday. Created strictly before 09:00 -> first run is today 09:00.
        let mut early = Task::first("m1", "日报", "整理日报");
        early.status = "done".into();
        let daily = ScheduleInput::parse(&json!({
            "at": "09:00",
            "tzid": "UTC",
        }))
        .unwrap();
        early
            .attach_initial_schedule(&daily, ts("2026-04-06T08:59:59Z"), &utc)
            .unwrap();
        assert_eq!(
            early
                .evaluate_schedule(ts("2026-04-06T08:59:59Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-06".parse().unwrap(),
                scheduled_at: ts("2026-04-06T09:00:00Z"),
            })
        );
        assert_eq!(
            early
                .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Due(ScheduleTicket {
                task_id: early.id.clone(),
                schedule_version: 1,
                local_date: "2026-04-06".parse().unwrap(),
                scheduled_at: ts("2026-04-06T09:00:00Z"),
            })
        );

        // Created at exact 09:00:00Z -> must schedule strictly later (tomorrow 09:00).
        let mut exact = Task::first("m2", "日报", "整理日报");
        exact.status = "done".into();
        exact
            .attach_initial_schedule(&daily, ts("2026-04-06T09:00:00Z"), &utc)
            .unwrap();
        assert_eq!(
            exact
                .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-07".parse().unwrap(),
                scheduled_at: ts("2026-04-07T09:00:00Z"),
            })
        );
        assert_eq!(
            exact
                .evaluate_schedule(ts("2026-04-06T12:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-07".parse().unwrap(),
                scheduled_at: ts("2026-04-07T09:00:00Z"),
            })
        );

        // Weekday filter mon/wed/fri: created Mon 09:00Z -> skips Mon & Tue, lands Wed 09:00Z.
        let mut mwf = Task::first("m3", "周报", "整理周报");
        mwf.status = "done".into();
        let mwf_in = ScheduleInput::parse(&json!({
            "at": "9:00",
            "tzid": "UTC",
            "days": ["fri", "mon", "wed"],
        }))
        .unwrap();
        mwf.attach_initial_schedule(&mwf_in, ts("2026-04-06T09:00:00Z"), &utc)
            .unwrap();
        assert_eq!(
            mwf.evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-08".parse().unwrap(),
                scheduled_at: ts("2026-04-08T09:00:00Z"),
            })
        );
        assert!(matches!(
            mwf.evaluate_schedule(ts("2026-04-08T09:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Due(t)
                if t.local_date == "2026-04-08".parse::<Date>().unwrap()
        ));

        // Floating timezone re-resolves against caller's local_tz on each call.
        let mut floating = Task::first("m4", "早报", "整理早报");
        floating.status = "done".into();
        let float_in = ScheduleInput::parse(&json!({"at": "09:00"})).unwrap();
        floating
            .attach_initial_schedule(
                &float_in,
                ts("2026-04-06T00:00:00Z"),
                &shanghai,
            )
            .unwrap();
        // 01:00Z is 09:00 in Asia/Shanghai (due), but 21:00 previous day in America/New_York (next is 13:00Z).
        assert!(matches!(
            floating
                .evaluate_schedule(ts("2026-04-06T01:00:00Z"), &shanghai)
                .unwrap(),
            ScheduleStatus::Due(t) if t.scheduled_at == ts("2026-04-06T01:00:00Z")
        ));
        assert_eq!(
            floating
                .evaluate_schedule(ts("2026-04-06T01:00:00Z"), &new_york)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-06".parse().unwrap(),
                scheduled_at: ts("2026-04-06T13:00:00Z"),
            })
        );

        // Fixed Asia/Shanghai stays on 01:00Z even when local_tz is America/New_York.
        let mut fixed = Task::first("m5", "固定区", "按北京时区执行");
        fixed.status = "done".into();
        let fixed_in = ScheduleInput::parse(&json!({
            "at": "09:00",
            "tzid": "Asia/Shanghai",
        }))
        .unwrap();
        fixed
            .attach_initial_schedule(
                &fixed_in,
                ts("2026-04-06T00:00:00Z"),
                &new_york,
            )
            .unwrap();
        assert!(matches!(
            fixed
                .evaluate_schedule(ts("2026-04-06T01:00:00Z"), &new_york)
                .unwrap(),
            ScheduleStatus::Due(t) if t.scheduled_at == ts("2026-04-06T01:00:00Z")
        ));
    }

    #[test]
    fn dst_gap_and_overlap_handling() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let ny = tz("America/New_York");

        // Spring-forward gap: America/New_York 2024-03-10 jumps 02:00 EST -> 03:00 EDT.
        // Jiff compatible mapping shifts 02:30 -> 03:30 EDT (07:30Z).
        let gap_task = done_task(&store, "夏令时缺口", "检查缺口调度");
        let gap_patch = TaskPatch {
            schedule: Some(ScheduleChange::Set(
                ScheduleInput::parse(&json!({
                    "at": "02:30",
                    "tzid": "America/New_York",
                }))
                .unwrap(),
            )),
            ..TaskPatch::default()
        };
        let gap_task = store
            .apply_task_patch(
                &gap_task.id,
                gap_patch,
                ts("2024-03-09T12:00:00Z"),
                &ny,
            )
            .unwrap();
        assert_eq!(
            gap_task
                .evaluate_schedule(ts("2024-03-10T07:29:59Z"), &ny)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2024-03-10".parse().unwrap(),
                scheduled_at: ts("2024-03-10T07:30:00Z"),
            })
        );
        let ScheduleStatus::Due(gap_ticket) = gap_task
            .evaluate_schedule(ts("2024-03-10T07:30:00Z"), &ny)
            .unwrap()
        else {
            panic!("expected spring-forward gap to become due at 07:30Z");
        };
        assert_eq!(gap_ticket.scheduled_at, ts("2024-03-10T07:30:00Z"));
        assert!(matches!(
            store
                .claim_scheduled_run(
                    &gap_ticket,
                    ts("2024-03-10T07:30:00Z"),
                    &ny,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Claimed(_)
        ));

        // Fall-back overlap (fold): America/New_York 2024-11-03 repeats 01:00..02:00.
        // First 01:30 EDT = 05:30Z; second 01:30 EST = 06:30Z.
        let fold_task = done_task(&store, "夏令时重叠", "检查重叠调度");
        let fold_patch = TaskPatch {
            schedule: Some(ScheduleChange::Set(
                ScheduleInput::parse(&json!({
                    "at": "01:30",
                    "tzid": "America/New_York",
                }))
                .unwrap(),
            )),
            ..TaskPatch::default()
        };
        let fold_task = store
            .apply_task_patch(
                &fold_task.id,
                fold_patch,
                ts("2024-11-02T12:00:00Z"),
                &ny,
            )
            .unwrap();
        assert_eq!(
            fold_task
                .evaluate_schedule(ts("2024-11-03T05:29:59Z"), &ny)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2024-11-03".parse().unwrap(),
                scheduled_at: ts("2024-11-03T05:30:00Z"),
            })
        );
        let ScheduleStatus::Due(fold_ticket) = fold_task
            .evaluate_schedule(ts("2024-11-03T05:30:00Z"), &ny)
            .unwrap()
        else {
            panic!(
                "expected fall-back fold to fire on first 01:30 EDT (05:30Z)"
            );
        };
        assert_eq!(fold_ticket.scheduled_at, ts("2024-11-03T05:30:00Z"));
        assert!(matches!(
            store
                .claim_scheduled_run(
                    &fold_ticket,
                    ts("2024-11-03T05:30:00Z"),
                    &ny,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let mut finished = store.task(&fold_task.id).unwrap();
        finished.status = "done".into();
        finished.received = finished.revision;
        store.save(&finished).unwrap();
        let reloaded = store.task(&fold_task.id).unwrap();

        // Second 01:30 EST on the same civil date must NOT fire again.
        assert_eq!(
            reloaded
                .evaluate_schedule(ts("2024-11-03T06:30:00Z"), &ny)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2024-11-04".parse().unwrap(),
                scheduled_at: ts("2024-11-04T06:30:00Z"),
            })
        );

        // Creating at 06:00Z (mid-fold, after first 01:30 EDT) must wait until 2024-11-04.
        let mid_fold = done_task(&store, "重叠期新建", "重叠期新建");
        let mid_fold = store
            .apply_task_patch(
                &mid_fold.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "01:30",
                            "tzid": "America/New_York",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2024-11-03T06:00:00Z"),
                &ny,
            )
            .unwrap();
        assert_eq!(
            mid_fold
                .evaluate_schedule(ts("2024-11-03T06:30:00Z"), &ny)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2024-11-04".parse().unwrap(),
                scheduled_at: ts("2024-11-04T06:30:00Z"),
            })
        );
    }

    #[test]
    fn same_local_day_idempotency_absence_and_original_task_wake() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let utc = tz("UTC");

        let task = done_task(&store, "每日巡检", "原委托内容");
        let task = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "UTC",
                            "brief": "每日巡检私密指令",
                            "report": "when_it_matters",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-01T08:00:00Z"),
                &utc,
            )
            .unwrap();

        let due = store.due_tasks(ts("2026-04-01T09:00:00Z"), &utc).unwrap();
        assert_eq!(due.len(), 1);
        let ticket = due[0].clone();

        // Authorization callback returning false rejects cleanly without mutation.
        assert_eq!(
            store
                .claim_scheduled_run(
                    &ticket,
                    ts("2026-04-01T09:00:00Z"),
                    &utc,
                    |_| Ok(false),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::Unauthorized)
        );
        // Premature claim (before scheduled instant) is rejected as NotDue.
        assert_eq!(
            store
                .claim_scheduled_run(
                    &ticket,
                    ts("2026-04-01T08:59:59Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::NotDue)
        );
        // Unknown task ID is rejected as MissingTask.
        let missing_ticket = ScheduleTicket {
            task_id: crate::id(),
            schedule_version: 1,
            local_date: ticket.local_date,
            scheduled_at: ticket.scheduled_at,
        };
        assert_eq!(
            store
                .claim_scheduled_run(
                    &missing_ticket,
                    ts("2026-04-01T09:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::MissingTask)
        );
        assert_eq!(store.task(&task.id).unwrap().revision, 1);

        // Authorized claim wakes the SAME original task (never adds a second task row).
        let ClaimOutcome::Claimed(wake) = store
            .claim_scheduled_run(
                &ticket,
                ts("2026-04-01T09:00:00Z"),
                &utc,
                |_| Ok(true),
            )
            .unwrap()
        else {
            panic!("expected due ticket to claim");
        };
        assert_eq!(wake.task_id, task.id);
        assert_eq!(wake.revision, 2);
        assert_eq!(wake.schedule_version, 2);
        assert_eq!(wake.local_date, "2026-04-01".parse::<Date>().unwrap());
        assert_eq!(wake.report, ReportPolicy::WhenItMatters);
        assert_eq!(wake.brief.as_str(), "每日巡检私密指令");
        assert_eq!(store.tasks().unwrap().len(), 1);

        let woken = store.task(&task.id).unwrap();
        assert_eq!(woken.status, "queued");
        assert_eq!(woken.revision, 2);
        assert_eq!(woken.requests.len(), 1);

        // Replaying the same ticket is rejected as stale.
        assert_eq!(
            store
                .claim_scheduled_run(
                    &ticket,
                    ts("2026-04-01T09:01:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::StaleTicket)
        );

        // Mark run done; same civil day cannot run again even with current schedule_version
        // or after updating the schedule later on the same day.
        let mut finished = store.task(&task.id).unwrap();
        finished.status = "done".into();
        finished.received = 2;
        store.save(&finished).unwrap();

        let forged_same_day = ScheduleTicket {
            task_id: task.id.clone(),
            schedule_version: 2,
            local_date: "2026-04-01".parse().unwrap(),
            scheduled_at: ts("2026-04-01T09:00:00Z"),
        };
        assert_eq!(
            store
                .claim_scheduled_run(
                    &forged_same_day,
                    ts("2026-04-01T10:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::AlreadyRanLocalDate)
        );
        let updated_same_day = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "15:00",
                            "tzid": "UTC",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-01T10:00:00Z"),
                &utc,
            )
            .unwrap();
        assert_eq!(
            updated_same_day
                .evaluate_schedule(ts("2026-04-01T15:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-02".parse().unwrap(),
                scheduled_at: ts("2026-04-02T15:00:00Z"),
            })
        );

        // Reset time to 09:00 UTC for gap checks.
        store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "UTC",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-01T16:00:00Z"),
                &utc,
            )
            .unwrap();

        // Offline for 4 days (04-02..04-05). Waking at 04-06 08:30Z must NOT replay missed days.
        assert_eq!(
            store
                .task(&task.id)
                .unwrap()
                .evaluate_schedule(ts("2026-04-06T08:30:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-06".parse().unwrap(),
                scheduled_at: ts("2026-04-06T09:00:00Z"),
            })
        );

        // Waking at 04-06 10:30Z runs ONCE for 04-06 via caller-owned tx, never looping over missed days.
        let due_after_gap =
            store.due_tasks(ts("2026-04-06T10:30:00Z"), &utc).unwrap();
        assert_eq!(due_after_gap.len(), 1);
        assert_eq!(
            due_after_gap[0].local_date,
            "2026-04-06".parse::<Date>().unwrap()
        );
        {
            let tx = store.db.transaction().unwrap();
            let outcome = claim_due_in_tx(
                &tx,
                &due_after_gap[0],
                ts("2026-04-06T10:30:00Z"),
                &utc,
            )
            .unwrap();
            assert!(
                matches!(outcome, ClaimOutcome::Claimed(w) if w.revision == 3)
            );
            tx.commit().unwrap();
        }
        let mut after_gap = store.task(&task.id).unwrap();
        after_gap.status = "done".into();
        after_gap.received = 3;
        store.save(&after_gap).unwrap();
        assert_eq!(
            store
                .task(&task.id)
                .unwrap()
                .evaluate_schedule(ts("2026-04-06T10:31:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-07".parse().unwrap(),
                scheduled_at: ts("2026-04-07T09:00:00Z"),
            })
        );

        // Busy task (e.g. running) cannot be clobbered when next day arrives.
        let mut busy = store.task(&task.id).unwrap();
        busy.status = "running".into();
        store.save(&busy).unwrap();
        let next_due =
            store.due_tasks(ts("2026-04-07T09:00:00Z"), &utc).unwrap();
        assert_eq!(next_due.len(), 1);
        assert_eq!(
            store
                .claim_scheduled_run(
                    &next_due[0],
                    ts("2026-04-07T09:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::TaskBusy)
        );
        assert_eq!(store.task(&task.id).unwrap().revision, 3);

        // Monday-only schedule missed on Mon 04-06 does NOT catch up on Tue 04-07.
        let mon_only = done_task(&store, "周一巡检", "周一巡检");
        let mon_only = store
            .apply_task_patch(
                &mon_only.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "UTC",
                            "days": ["mon"],
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-01T08:00:00Z"),
                &utc,
            )
            .unwrap();
        assert_eq!(
            mon_only
                .evaluate_schedule(ts("2026-04-07T10:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-13".parse().unwrap(),
                scheduled_at: ts("2026-04-13T09:00:00Z"),
            })
        );

        // Traveling west across the date line with a floating schedule must not re-run an earlier date.
        let auckland = tz("Pacific/Auckland");
        let los_angeles = tz("America/Los_Angeles");
        let traveler = done_task(&store, "跨日界线", "浮动时区检查");
        let traveler = store
            .apply_task_patch(
                &traveler.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({"at": "09:00"})).unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T20:00:00Z"),
                &auckland,
            )
            .unwrap();
        // 2026-04-06T21:00:00Z is 2026-04-07 09:00+12:00 in Pacific/Auckland (standard time after Apr 5 DST end).
        let ScheduleStatus::Due(nz_ticket) = traveler
            .evaluate_schedule(ts("2026-04-06T21:00:00Z"), &auckland)
            .unwrap()
        else {
            panic!("expected due in Auckland on 2026-04-07");
        };
        assert_eq!(nz_ticket.local_date, "2026-04-07".parse::<Date>().unwrap());
        assert!(matches!(
            store
                .claim_scheduled_run(
                    &nz_ticket,
                    ts("2026-04-06T21:00:00Z"),
                    &auckland,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Claimed(_)
        ));
        let mut landed = store.task(&traveler.id).unwrap();
        landed.status = "done".into();
        landed.received = landed.revision;
        store.save(&landed).unwrap();
        let landed = store.task(&traveler.id).unwrap();
        // 2026-04-06T23:00:00Z is 2026-04-06 16:00-07:00 in Los Angeles; must not fire backwards.
        assert_eq!(
            landed
                .evaluate_schedule(ts("2026-04-06T23:00:00Z"), &los_angeles)
                .unwrap(),
            ScheduleStatus::Next(ScheduleOccurrence {
                local_date: "2026-04-08".parse().unwrap(),
                scheduled_at: ts("2026-04-08T16:00:00Z"),
            })
        );
    }

    #[test]
    fn revocation_version_invalidation_and_atomic_updates() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let utc = tz("UTC");

        let task = done_task(&store, "原任务名", "周期检查");
        let task = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "UTC",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T08:00:00Z"),
                &utc,
            )
            .unwrap();
        let ScheduleStatus::Due(ticket_v1) = task
            .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
            .unwrap()
        else {
            panic!("expected due ticket v1");
        };

        // Updating schedule bumps version and invalidates old ticket v1.
        let updated = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "UTC",
                            "brief": "更新后的私密指令",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T08:30:00Z"),
                &utc,
            )
            .unwrap();
        assert_eq!(updated.schedule_version(), 2);
        assert_eq!(
            store
                .claim_scheduled_run(
                    &ticket_v1,
                    ts("2026-04-06T09:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::StaleTicket)
        );

        let ScheduleStatus::Due(ticket_v2) = updated
            .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
            .unwrap()
        else {
            panic!("expected due ticket v2");
        };

        // Removing schedule via Clear (schedule: null) invalidates ticket v2.
        let cleared = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Clear),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T09:00:00Z"),
                &utc,
            )
            .unwrap();
        assert!(cleared.schedule().is_none());
        assert_eq!(cleared.schedule_version(), 3);
        assert_eq!(
            cleared
                .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Inactive
        );
        assert_eq!(
            store
                .claim_scheduled_run(
                    &ticket_v2,
                    ts("2026-04-06T09:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::StaleTicket)
        );

        // Mixed archive + schedule conflict must fail atomically with no partial rename.
        assert!(
            store
                .apply_task_patch(
                    &task.id,
                    TaskPatch {
                        name: Some("不应生效改名一".into()),
                        archived: Some(true),
                        schedule: Some(ScheduleChange::Set(
                            ScheduleInput::parse(&json!({
                                "at": "09:00",
                                "tzid": "UTC",
                            }))
                            .unwrap(),
                        )),
                        ..TaskPatch::default()
                    },
                    ts("2026-04-06T08:00:00Z"),
                    &utc,
                )
                .is_err()
        );
        let after_conflict = store.task(&task.id).unwrap();
        assert_eq!(after_conflict.title, "原任务名");
        assert!(!after_conflict.archived);
        assert!(after_conflict.schedule().is_none());

        // Re-attach schedule (v4 -> ABA check against v2), then archive -> stops becoming due.
        let re_attached = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "UTC",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T08:00:00Z"),
                &utc,
            )
            .unwrap();
        assert_eq!(re_attached.schedule_version(), 4);
        assert_eq!(
            store
                .claim_scheduled_run(
                    &ticket_v2,
                    ts("2026-04-06T09:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::StaleTicket)
        );
        let ScheduleStatus::Due(pre_archive_ticket) = re_attached
            .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
            .unwrap()
        else {
            panic!("expected due ticket before archive");
        };
        let archived = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    archived: Some(true),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T08:50:00Z"),
                &utc,
            )
            .unwrap();
        assert!(archived.archived);
        assert!(archived.schedule().is_none());
        assert_eq!(
            archived
                .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Inactive
        );
        assert_eq!(
            store
                .claim_scheduled_run(
                    &pre_archive_ticket,
                    ts("2026-04-06T09:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::InactiveTask)
        );

        // Setting schedule on already-archived task fails atomically without partial rename.
        assert!(
            store
                .apply_task_patch(
                    &task.id,
                    TaskPatch {
                        name: Some("不应生效改名二".into()),
                        schedule: Some(ScheduleChange::Set(
                            ScheduleInput::parse(&json!({"at": "09:00"}))
                                .unwrap(),
                        )),
                        ..TaskPatch::default()
                    },
                    ts("2026-04-06T08:55:00Z"),
                    &utc,
                )
                .is_err()
        );
        assert_eq!(store.task(&task.id).unwrap().title, "原任务名");

        // Unarchiving must not resurrect the cleared schedule.
        let unarchived = store
            .apply_task_patch(
                &task.id,
                TaskPatch {
                    archived: Some(false),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T08:56:00Z"),
                &utc,
            )
            .unwrap();
        assert!(!unarchived.archived);
        assert!(unarchived.schedule().is_none());

        // Stopped task cannot add a schedule (atomic, no partial rename), and stopping clears due.
        let running = done_task(&store, "待停任务", "执行说明");
        let scheduled_running = store
            .apply_task_patch(
                &running.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "UTC",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T08:00:00Z"),
                &utc,
            )
            .unwrap();
        let ScheduleStatus::Due(pre_stop_ticket) = scheduled_running
            .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
            .unwrap()
        else {
            panic!("expected due ticket before stop");
        };
        let mut to_stop = scheduled_running;
        to_stop.stop(false);
        store.save(&to_stop).unwrap();
        let stopped = store.task(&running.id).unwrap();
        assert_eq!(stopped.status, "stopped");
        assert!(stopped.schedule().is_none());
        assert_eq!(
            stopped
                .evaluate_schedule(ts("2026-04-06T09:00:00Z"), &utc)
                .unwrap(),
            ScheduleStatus::Inactive
        );
        assert_eq!(
            store
                .claim_scheduled_run(
                    &pre_stop_ticket,
                    ts("2026-04-06T09:00:00Z"),
                    &utc,
                    |_| Ok(true),
                )
                .unwrap(),
            ClaimOutcome::Rejected(ClaimRejection::InactiveTask)
        );
        assert!(
            store
                .apply_task_patch(
                    &running.id,
                    TaskPatch {
                        name: Some("已停不应改名".into()),
                        schedule: Some(ScheduleChange::Set(
                            ScheduleInput::parse(&json!({"at": "09:00"}))
                                .unwrap(),
                        )),
                        ..TaskPatch::default()
                    },
                    ts("2026-04-06T08:59:00Z"),
                    &utc,
                )
                .is_err()
        );
        assert_eq!(store.task(&running.id).unwrap().title, "待停任务");
    }

    #[test]
    fn stale_writeback_old_storage_and_private_snapshot_isolation() {
        const SECRET_BRIEF: &str = "绝密周期指令-NEVER-LEAK-895";
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let utc = tz("UTC");

        // Legacy stored task JSON without schedule / schedule_version fields must load cleanly.
        let legacy_id = crate::id();
        let legacy_source = crate::id();
        let legacy_body = json!({
            "id": legacy_id,
            "source": legacy_source,
            "title": "旧版任务",
            "revision": 1,
            "status": "done",
            "received": 1,
            "feedback": [],
            "requests": [{"parent": legacy_source, "brief": "旧委托"}],
            "report": "已完成",
            "staged": [],
        });
        store
            .db
            .execute(
                "INSERT INTO task_chat(id, source, body) VALUES(?, ?, ?)",
                params![legacy_id, legacy_source, legacy_body.to_string()],
            )
            .unwrap();
        let stale_v0 = store.task(&legacy_id).unwrap();
        assert!(stale_v0.schedule().is_none());
        assert_eq!(stale_v0.schedule_version(), 0);

        // Add schedule v1; saving stale v0 must not erase the newly attached schedule.
        let v1 = store
            .apply_task_patch(
                &legacy_id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "09:00",
                            "tzid": "Asia/Shanghai",
                            "brief": SECRET_BRIEF,
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T00:00:00Z"),
                &utc,
            )
            .unwrap();
        assert_eq!(v1.schedule_version(), 1);
        store.save(&stale_v0).unwrap();
        let after_stale_v0 = store.task(&legacy_id).unwrap();
        assert_eq!(after_stale_v0.schedule_version(), 1);
        assert_eq!(
            after_stale_v0.schedule().unwrap().brief.as_str(),
            SECRET_BRIEF
        );

        // Snapshot JSON & Debug must never leak private schedule fields or brief.
        let live_snap = store.snapshot().unwrap();
        let snap_json = serde_json::to_string(&live_snap).unwrap();
        let snap_debug = format!("{live_snap:?}");
        assert!(!snap_json.contains(SECRET_BRIEF));
        assert!(!snap_json.contains("schedule"));
        assert!(!snap_json.contains("Asia/Shanghai"));
        assert!(!snap_debug.contains(SECRET_BRIEF));
        assert!(!snap_debug.contains("Asia/Shanghai"));
        assert!(
            !format!("{:?}", after_stale_v0.schedule().unwrap())
                .contains(SECRET_BRIEF)
        );

        // Update schedule to v2; stale v1 save must not overwrite v2.
        let v2 = store
            .apply_task_patch(
                &legacy_id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "10:30",
                            "tzid": "UTC",
                            "brief": "新版私密指令",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T08:00:00Z"),
                &utc,
            )
            .unwrap();
        assert_eq!(v2.schedule_version(), 2);
        store.save(&v1).unwrap();
        let after_stale_v1 = store.task(&legacy_id).unwrap();
        assert_eq!(after_stale_v1.schedule_version(), 2);
        assert_eq!(after_stale_v1.schedule().unwrap().at, "10:30");
        assert_eq!(
            after_stale_v1.schedule().unwrap().brief.as_str(),
            "新版私密指令"
        );

        // Claim run (v2 -> v3 with last_local_date); stale v2 save must not erase last_local_date.
        let ScheduleStatus::Due(ticket) = after_stale_v1
            .evaluate_schedule(ts("2026-04-06T10:30:00Z"), &utc)
            .unwrap()
        else {
            panic!("expected due ticket for v2");
        };
        let ClaimOutcome::Claimed(wake) = store
            .claim_scheduled_run(
                &ticket,
                ts("2026-04-06T10:30:00Z"),
                &utc,
                |_| Ok(true),
            )
            .unwrap()
        else {
            panic!("expected claim to succeed");
        };
        assert!(!format!("{wake:?}").contains("新版私密指令"));
        let wake_snap = store.snapshot().unwrap();
        assert!(
            !serde_json::to_string(&wake_snap)
                .unwrap()
                .contains("新版私密指令")
        );
        assert!(!format!("{wake_snap:?}").contains("新版私密指令"));

        store.save(&v2).unwrap();
        let after_stale_v2 = store.task(&legacy_id).unwrap();
        assert_eq!(after_stale_v2.schedule_version(), 3);
        assert_eq!(
            after_stale_v2
                .schedule()
                .unwrap()
                .last_local_date
                .as_deref(),
            Some("2026-04-06")
        );

        // Remove schedule (v3 -> v4); stale v3 save must never resurrect it.
        let v3_snapshot = after_stale_v2;
        store
            .apply_task_patch(
                &legacy_id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Clear),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T11:00:00Z"),
                &utc,
            )
            .unwrap();
        store.save(&v3_snapshot).unwrap();
        let after_stale_v3 = store.task(&legacy_id).unwrap();
        assert!(after_stale_v3.schedule().is_none());
        assert_eq!(after_stale_v3.schedule_version(), 4);

        drop(store);
        let closed_snap = Store::read_snapshot(dir.path()).unwrap();
        assert!(
            !serde_json::to_string(&closed_snap)
                .unwrap()
                .contains(SECRET_BRIEF)
        );
        assert!(!format!("{closed_snap:?}").contains(SECRET_BRIEF));
    }

    #[test]
    fn wake_eligibility_rejects_unverified_and_manual_pause_and_binds_run_revision()
     {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let utc = tz("UTC");

        // Fresh task waiting only for its schedule keeps IPC status "paused"
        // while staying distinguishable from a manual user pause.
        let mut fresh = Task::first(&crate::id(), "等待计划任务", "原任务委托");
        let sched_in = ScheduleInput::parse(&json!({
            "at": "09:00",
            "tzid": "UTC",
            "brief": "首轮私密指令",
            "report": "when_it_matters",
        }))
        .unwrap();
        fresh
            .attach_initial_schedule(
                &sched_in,
                ts("2026-04-06T08:00:00Z"),
                &utc,
            )
            .unwrap();
        fresh.wait_for_schedule().unwrap();
        store.save(&fresh).unwrap();
        let loaded = store.task(&fresh.id).unwrap();
        assert_eq!(loaded.status, "paused");
        assert!(loaded.is_idle_for_schedule_wake());
        assert_eq!(loaded.schedule_policy_version(), Some(1));

        // Reject every unverified, in-flight, waiting, manual-pause, or
        // unreceived state so an unknown interruption never triggers paid work.
        let blocked_statuses = [
            "interrupted",
            "unreported",
            "unknown",
            "pending_report",
            "waiting",
            "queued",
            "running",
            "stopped",
        ];
        for bad_status in blocked_statuses {
            let mut bad = loaded.clone();
            bad.status = bad_status.into();
            bad.received = bad.revision;
            assert!(
                !bad.is_idle_for_schedule_wake(),
                "status {bad_status} must never be wakeable"
            );
        }

        // Manual pause clears waiting-for-schedule and must never wake.
        let mut manual_pause = loaded.clone();
        manual_pause.stop(true);
        assert_eq!(manual_pause.status, "paused");
        assert!(!manual_pause.is_idle_for_schedule_wake());

        // Done task with pending_input, waiting, private_action, put_off,
        // or received != revision must never wake.
        let mut done_base = loaded.clone();
        done_base.status = "done".into();
        done_base.received = done_base.revision;
        assert!(done_base.is_idle_for_schedule_wake());

        let mut with_pending = done_base.clone();
        with_pending.pending_input = Some(crate::id());
        assert!(!with_pending.is_idle_for_schedule_wake());

        let mut with_wait = done_base.clone();
        with_wait.waiting = Some(crate::Waiting {
            wait_id: crate::id(),
            kind: "information".into(),
            prompt: "请确认".into(),
        });
        assert!(!with_wait.is_idle_for_schedule_wake());

        let mut with_action = done_base.clone();
        with_action.private_action = Some(
            serde_json::from_value(json!({
                "name": "send_email",
                "scope": "mail",
                "request": {
                    "task_id": done_base.id,
                    "revision": done_base.revision,
                    "wait_id": crate::id(),
                    "target": "dest",
                    "content": "body",
                    "fee": "0",
                }
            }))
            .unwrap(),
        );
        assert!(!with_action.is_idle_for_schedule_wake());

        let mut with_put_off = done_base.clone();
        with_put_off.put_off = Some(task_meta::PutOff {
            wait_id: crate::id(),
            until: None,
        });
        assert!(!with_put_off.is_idle_for_schedule_wake());

        let mut unreceived = done_base.clone();
        unreceived.received = 0;
        assert!(!unreceived.is_idle_for_schedule_wake());

        // Claim binds an immutable private ScheduledRun to the claimed revision;
        // subsequent schedule edits or clears cannot contaminate this revision.
        let due = store
            .wakeable_due_tasks(ts("2026-04-06T09:00:00Z"), &utc)
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1, 1);
        let test_digest =
            crate::schedules::grant_digest(&crate::ScheduleGrant {
                owner: "test-owner-secret".into(),
                generation: "test-gen-secret-1".into(),
                task_id: fresh.id.clone(),
                schedule_version: due[0].1,
            });
        let ClaimOutcome::Claimed(wake) = store
            .claim_authorized_run(
                &due[0].0,
                due[0].1,
                test_digest.clone(),
                ts("2026-04-06T09:00:00Z"),
                &utc,
                || false,
            )
            .unwrap()
        else {
            panic!("expected waiting-for-schedule task to claim");
        };
        assert_eq!(wake.revision, 2);

        let claimed = store.task(&fresh.id).unwrap();
        assert_eq!(claimed.status, "queued");
        assert_eq!(claimed.revision, 2);
        assert_eq!(claimed.requests.len(), 1);
        assert_eq!(claimed.schedule_policy_version(), Some(1));
        assert_eq!(
            claimed.active_scheduled_run_binding(),
            Some((1, test_digest.as_str()))
        );
        let bound = claimed.scheduled_run().expect("revision-bound run");
        assert_eq!(bound.revision, 2);
        assert_eq!(bound.brief.as_str(), "首轮私密指令");
        assert_eq!(bound.report, ReportPolicy::WhenItMatters);
        let bound_json = serde_json::to_string(bound).unwrap();
        assert!(!bound_json.contains("test-owner-secret"));
        assert!(!bound_json.contains("test-gen-secret-1"));
        assert!(!format!("{bound:?}").contains(&test_digest));

        // Legacy ScheduledRun without auth_digest loads via serde default,
        // stays recognized as a scheduled revision, and never binds as authorized.
        let legacy_run: ScheduledRun = serde_json::from_value(json!({
            "revision": 2,
            "schedule_version": claimed.schedule_version(),
            "local_date": "2026-04-06",
            "report": "when_it_matters",
            "brief": "首轮私密指令",
        }))
        .unwrap();
        assert!(legacy_run.auth_digest.is_none());
        let mut legacy_task = claimed.clone();
        legacy_task.scheduled_run = Some(legacy_run);
        assert!(legacy_task.is_scheduled_revision());
        assert!(legacy_task.active_scheduled_run_binding().is_none());

        // Editing and even clearing the schedule does not pollute revision 2,
        // while invalidating the active schedule binding for the stale run.
        let edited = store
            .apply_task_patch(
                &fresh.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Set(
                        ScheduleInput::parse(&json!({
                            "at": "10:00",
                            "tzid": "UTC",
                            "brief": "篡改后的新指令",
                            "report": "every_run",
                        }))
                        .unwrap(),
                    )),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T09:01:00Z"),
                &utc,
            )
            .unwrap();
        assert_eq!(edited.schedule_policy_version(), Some(3));
        assert!(edited.active_scheduled_run_binding().is_none());
        assert_eq!(
            edited.scheduled_run().unwrap().brief.as_str(),
            "首轮私密指令"
        );
        assert_eq!(
            edited.scheduled_run().unwrap().report,
            ReportPolicy::WhenItMatters
        );

        let cleared = store
            .apply_task_patch(
                &fresh.id,
                TaskPatch {
                    schedule: Some(ScheduleChange::Clear),
                    ..TaskPatch::default()
                },
                ts("2026-04-06T09:02:00Z"),
                &utc,
            )
            .unwrap();
        assert!(cleared.schedule().is_none());
        assert!(cleared.active_scheduled_run_binding().is_none());
        assert_eq!(
            cleared.scheduled_run().unwrap().brief.as_str(),
            "首轮私密指令"
        );

        // Snapshot JSON & Debug must never leak ScheduledRun, its brief, or auth digest.
        let snap = store.snapshot().unwrap();
        let snap_json = serde_json::to_string(&snap).unwrap();
        let snap_debug = format!("{snap:?}");
        assert!(!snap_json.contains("首轮私密指令"));
        assert!(!snap_json.contains(&test_digest));
        assert!(!snap_json.contains("test-owner-secret"));
        assert!(!snap_json.contains("test-gen-secret-1"));
        assert!(!snap_debug.contains("首轮私密指令"));
        assert!(!snap_debug.contains(&test_digest));
        assert!(!snap_debug.contains("test-owner-secret"));
        assert!(!snap_debug.contains("test-gen-secret-1"));

        // Advancing revision (e.g. a later user amendment) drops the old run.
        let mut amended = cleared;
        amended.amend(&crate::id(), "人工补充", vec![]);
        store.save(&amended).unwrap();
        let reloaded = store.task(&fresh.id).unwrap();
        assert_eq!(reloaded.revision, 3);
        assert!(reloaded.scheduled_run().is_none());
    }
}
