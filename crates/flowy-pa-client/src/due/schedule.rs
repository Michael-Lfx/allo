use flowy_pa_harness::Harness;
use jiff::{
    Timestamp,
    civil::{Date, Time},
    tz::TimeZone,
};
use serde::{Deserialize, Serialize};

pub(crate) mod briefs;
mod local;
pub(crate) mod reminders;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Purpose {
    Once { text: String },
    DailyBrief,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Active,
    Paused,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub purpose: Purpose,
    pub mode: Mode,
    pub start_date: String,
    pub time: String,
    pub time_zone: String,
    pub grace_seconds: u32,
    pub notify: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub plan: Plan,
    pub revision: u64,
    pub last: Option<String>,
    pub outcome: Option<Effect>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Notification {
    Off,
    Skipped,
    Unknown,
    Accepted,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Missed,
    Silent(flowy_morning_brief::run::Silence),
    Failed,
    Delivered {
        message_id: String,
        notification: Notification,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    pub day: Date,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum When {
    Inactive,
    Next(Period),
    Due(Period),
    Missed(Period),
}

impl Plan {
    fn parse(&self) -> Result<(Date, Time, TimeZone), String> {
        if self.id.is_empty()
            || self.id.len() > 128
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || self.grace_seconds > 86_400
        {
            return Err("invalid schedule".into());
        }
        if let Purpose::Once { text } = &self.purpose
            && (text.trim().is_empty() || text.contains('\0'))
        {
            return Err("invalid reminder".into());
        }
        let date = self
            .start_date
            .parse::<Date>()
            .map_err(|_| "invalid start date")?;
        let time = self
            .time
            .parse::<Time>()
            .map_err(|_| "invalid local time")?;
        let tz =
            TimeZone::get(&self.time_zone).map_err(|_| "unknown time zone")?;
        Ok((date, time, tz))
    }
}

impl Schedule {
    /// Consider only the latest local period. Never replay a queue of missed days.
    pub fn when(&self, now: Timestamp) -> Result<When, String> {
        let daily = matches!(self.plan.purpose, Purpose::DailyBrief);
        if self.plan.mode != Mode::Active || (!daily && self.last.is_some()) {
            return Ok(When::Inactive);
        }
        let (first, time, tz) = self.plan.parse()?;
        let at = |day: Date| {
            tz.to_timestamp(day.to_datetime(time))
                .map_err(|_| "time out of range".to_owned())
        };
        let mut day = first;
        if daily {
            let today = tz.to_datetime(now).date();
            let latest = if at(today)? > now {
                today.yesterday().map_err(|_| "date out of range")?
            } else {
                today
            };
            day = first.max(latest);
            if let Some(last) = &self.last {
                let next = last
                    .parse::<Date>()
                    .map_err(|_| "invalid watermark")?
                    .tomorrow()
                    .map_err(|_| "date out of range")?;
                day = day.max(next);
            }
        }
        // Jiff's compatible mapping moves a spring gap forward and selects
        // the first instant in a repeated hour.
        let at = at(day)?;
        let period = Period { day, at };
        Ok(if at > now {
            When::Next(period)
        } else if now.as_second() - at.as_second()
            > i64::from(self.plan.grace_seconds)
        {
            When::Missed(period)
        } else {
            When::Due(period)
        })
    }
}

const SPACE: &str = "due";
fn key(id: &str) -> String {
    format!("plan/{id}")
}
fn decode(value: &str) -> Result<Schedule, String> {
    serde_json::from_str(value)
        .map_err(|_| "invalid schedule record".to_owned())
}
fn write(
    tx: &flowy_pa_harness::AppTx<'_>,
    saved: &Schedule,
) -> Result<(), String> {
    tx.put(
        &key(&saved.plan.id),
        &serde_json::to_string(saved).map_err(|_| "invalid schedule record")?,
    )
}

pub fn save(
    h: &Harness,
    plan: Plan,
    expected: u64,
) -> Result<Schedule, String> {
    h.publish_notices(SPACE, "once", |tx, notices| {
        let saved = save_in(tx, notices, plan, expected)?;
        if saved.plan.purpose == Purpose::DailyBrief {
            briefs::check_slot_edit(tx, &saved)?;
        }
        Ok(saved)
    })
}

#[cfg(test)]
pub(crate) fn create_plans(
    h: &Harness,
    plans: Vec<Plan>,
) -> Result<(), String> {
    h.publish_notices(SPACE, "once", |tx, notices| {
        for plan in plans {
            save_in(tx, notices, plan, 0)?;
        }
        Ok(())
    })
}

fn save_in(
    tx: &flowy_pa_harness::AppTx<'_>,
    notices: &flowy_pa_harness::NoticeBatch<'_>,
    plan: Plan,
    expected: u64,
) -> Result<Schedule, String> {
    plan.parse()?;
    let old = tx.get(&key(&plan.id))?.map(|s| decode(&s)).transpose()?;
    if expected != old.as_ref().map_or(0, |p| p.revision) {
        return Err("schedule changed".into());
    }
    // Older writers could commit the message before its schedule receipt.
    if matches!(plan.purpose, Purpose::Once { .. })
        && (old
            .as_ref()
            .is_some_and(|p| p.last.is_some() || p.outcome.is_some())
            || notices.get(&plan.id)?.is_some())
    {
        return Err("retired schedule".into());
    }
    if let Some(previous) = old.as_ref()
        && (previous.plan.mode == Mode::Cancelled
            || std::mem::discriminant(&previous.plan.purpose)
                != std::mem::discriminant(&plan.purpose))
    {
        return Err("retired schedule".into());
    }
    let saved = Schedule {
        plan,
        revision: expected
            .checked_add(1)
            .ok_or("schedule version exhausted")?,
        last: old.as_ref().and_then(|p| p.last.clone()),
        outcome: old.and_then(|p| p.outcome),
    };
    write(tx, &saved)?;
    Ok(saved)
}

pub fn load(h: &Harness, id: &str) -> Result<Schedule, String> {
    h.app_store(SPACE)?
        .transaction(|tx| decode(&tx.get(&key(id))?.ok_or("unknown schedule")?))
}

const PAGE_SIZE: usize = 32;

fn page_rows(
    h: &Harness,
    before: Option<&str>,
) -> Result<Vec<(String, String)>, String> {
    h.app_store(SPACE)?.transaction(|tx| {
        tx.list("plan/", before.map(key).as_deref(), PAGE_SIZE)
    })
}

fn read_row((row_key, value): (String, String)) -> Result<Schedule, String> {
    let saved = decode(&value)?;
    if row_key != key(&saved.plan.id) {
        return Err("invalid schedule key".into());
    }
    Ok(saved)
}

pub fn page(
    h: &Harness,
    before: Option<&str>,
) -> Result<Vec<Schedule>, String> {
    page_rows(h, before)?.into_iter().map(read_row).collect()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Check {
    Idle,
    Pending,
    Recorded(Effect),
}

pub trait Notifications {
    /// A positive receipt confirms only that the system accepted the alert.
    fn send(&self, message_id: &str) -> Result<bool, String>;
}

fn write_notification(
    tx: &flowy_pa_harness::AppTx<'_>,
    id: &str,
    state: &Notification,
) -> Result<(), String> {
    tx.put(
        &format!("notification/{id}"),
        &serde_json::to_string(state).map_err(|_| "invalid notification")?,
    )
}

/// Only the transaction returning None owns the first attempt.
fn reserve_notification(
    tx: &flowy_pa_harness::AppTx<'_>,
    id: &str,
    allow: bool,
) -> Result<Option<Notification>, String> {
    if let Some(value) = tx.get(&format!("notification/{id}"))? {
        return serde_json::from_str(&value)
            .map(Some)
            .map_err(|_| "invalid notification receipt".to_owned());
    }
    if !allow {
        return Ok(Some(Notification::Skipped));
    }
    write_notification(tx, id, &Notification::Unknown)?;
    Ok(None)
}

fn send_reserved(
    h: &Harness,
    port: &impl Notifications,
    id: &str,
    reminder: Option<&str>,
) -> Result<Notification, String> {
    let result = match port.send(id) {
        Ok(true) => Notification::Accepted,
        Ok(false) => Notification::Failed,
        Err(_) => return Ok(Notification::Unknown),
    };
    h.app_store(SPACE)?.transaction(|tx| {
        if let Some(plan_id) = reminder {
            let mut saved =
                decode(&tx.get(&key(plan_id))?.ok_or("unknown schedule")?)?;
            match &mut saved.outcome {
                Some(Effect::Delivered {
                    message_id,
                    notification,
                }) if message_id == id
                    && *notification == Notification::Unknown =>
                {
                    *notification = result.clone();
                }
                _ => return Err("reminder receipt changed".into()),
            }
            write(tx, &saved)?;
        }
        write_notification(tx, id, &result)
    })?;
    Ok(result)
}

pub(super) fn notify_once(
    h: &Harness,
    port: &impl Notifications,
    id: &str,
) -> Result<Notification, String> {
    let existing = h
        .app_store(SPACE)?
        .transaction(|tx| reserve_notification(tx, id, true))?;
    match existing {
        Some(state) => Ok(state),
        None => send_reserved(h, port, id, None),
    }
}

/// One bounded pass for callers driving the cursor themselves.
pub async fn wake(
    h: &Harness,
    work: &impl super::BriefWork,
    notifications: &impl Notifications,
    before: &mut Option<String>,
    now: Timestamp,
    authorized_since: Timestamp,
) -> Result<(), String> {
    let Some(fixed) = work.reminder_grant() else {
        *before = None;
        return Ok(());
    };
    // A mixed page cannot adopt a new login between the two snapshots.
    let brief = work.current();
    if work.reminder_grant().as_ref() != Some(&fixed) {
        *before = None;
        return Ok(());
    }
    let mut page = Batch::read(h, before, |_| true)?;
    page.plans
        .sort_by_key(|p| matches!(p.plan.purpose, Purpose::DailyBrief));
    page.process(h, work, notifications, now, authorized_since, |kind| {
        match kind {
            Kind::Fixed => Some(&fixed),
            Kind::Brief => brief.as_ref(),
        }
    })
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Fixed,
    Brief,
}

impl Kind {
    fn of(purpose: &Purpose) -> Self {
        match purpose {
            Purpose::Once { .. } => Self::Fixed,
            Purpose::DailyBrief => Self::Brief,
        }
    }

    fn grant(self, work: &impl super::BriefWork) -> Option<super::Grant> {
        match self {
            Self::Fixed => work.reminder_grant(),
            Self::Brief => work.current(),
        }
    }
}

struct Batch {
    plans: Vec<Schedule>,
    failure: Option<String>,
}

impl Batch {
    fn read(
        h: &Harness,
        before: &mut Option<String>,
        include: impl Fn(&Purpose) -> bool,
    ) -> Result<Self, String> {
        let rows = page_rows(h, before.as_deref())?;
        // Even a damaged record at a page boundary must advance the cursor.
        *before = rows
            .last()
            .filter(|_| rows.len() == PAGE_SIZE)
            .and_then(|(k, _)| k.strip_prefix("plan/"))
            .map(str::to_owned);
        let mut failure = None;
        let mut plans = Vec::with_capacity(rows.len());
        for row in rows {
            match read_row(row) {
                Ok(saved) if include(&saved.plan.purpose) => plans.push(saved),
                Ok(_) => {}
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        Ok(Self { plans, failure })
    }

    async fn process<'a>(
        mut self,
        h: &Harness,
        work: &impl super::BriefWork,
        notifications: &impl Notifications,
        now: Timestamp,
        authorized_since: Timestamp,
        binding: impl Fn(Kind) -> Option<&'a super::Grant>,
    ) -> Result<(), String> {
        if let Some(grant) = binding(Kind::Fixed)
            && let Err(error) = local::publish(h, work, grant, &self.plans, now)
        {
            self.failure.get_or_insert(error);
        }
        for saved in self.plans {
            if local::applies(&saved) {
                continue;
            }
            let Some(grant) = binding(Kind::of(&saved.plan.purpose)) else {
                continue;
            };
            if let Err(error) = check_bound(
                h,
                work,
                notifications,
                &saved,
                now,
                authorized_since,
                grant,
            )
            .await
            {
                self.failure.get_or_insert(error);
            }
        }
        self.failure.map_or(Ok(()), Err)
    }
}

/// Sample each page when it is read. Fixed reminders read one page ahead
/// before issuing synchronous writes. Paid work never queues ahead of a
/// catalog wait. Dispatch rechecks both the saved version and the grant.
pub(crate) async fn scan(
    h: &Harness,
    work: &impl super::BriefWork,
    notifications: &impl Notifications,
    authorized_since: Timestamp,
    kind: Kind,
    mut now: impl FnMut() -> Timestamp,
) -> Result<(), String> {
    let Some(grant) = kind.grant(work) else {
        return Ok(());
    };
    let mut before = None;
    let mut result = Ok(());
    let mut pending: Option<(Batch, Timestamp)> = None;
    loop {
        let next = Batch::read(h, &mut before, |p| Kind::of(p) == kind);
        let at = now();
        if let Some((page, stamp)) = pending.take() {
            result = result.and(
                page.process(
                    h,
                    work,
                    notifications,
                    stamp,
                    authorized_since,
                    |_| Some(&grant),
                )
                .await,
            );
        }
        let page = next?;
        if kind == Kind::Fixed && before.is_some() {
            pending = Some((page, at));
        } else {
            result = result.and(
                page.process(
                    h,
                    work,
                    notifications,
                    at,
                    authorized_since,
                    |_| Some(&grant),
                )
                .await,
            );
        }
        if before.is_none() || kind.grant(work).as_ref() != Some(&grant) {
            return result;
        }
    }
}

pub async fn check(
    h: &Harness,
    work: &impl super::BriefWork,
    notifications: &impl Notifications,
    saved: &Schedule,
    now: Timestamp,
    authorized_since: Timestamp,
) -> Result<Check, String> {
    let Some(grant) = Kind::of(&saved.plan.purpose).grant(work) else {
        return Ok(Check::Idle);
    };
    if local::applies(saved) {
        return Ok(local::publish(
            h,
            work,
            &grant,
            std::slice::from_ref(saved),
            now,
        )?
        .pop()
        .unwrap_or(Check::Idle));
    }
    check_bound(h, work, notifications, saved, now, authorized_since, &grant)
        .await
}

async fn check_bound(
    h: &Harness,
    work: &impl super::BriefWork,
    notifications: &impl Notifications,
    saved: &Schedule,
    now: Timestamp,
    authorized_since: Timestamp,
    grant: &super::Grant,
) -> Result<Check, String> {
    use flowy_morning_brief::run::{Operation, State};
    let plan = &saved.plan;
    let latest = || Ok::<_, String>(load(h, &plan.id)? == *saved);
    let (period, missed) = match saved.when(now)? {
        When::Inactive | When::Next(_) => return Ok(Check::Idle),
        When::Due(period) => (period, false),
        When::Missed(period) => (period, true),
    };
    let day = period.day.to_string();
    let kind = Kind::of(&plan.purpose);
    let current = || {
        Ok::<_, String>(kind.grant(work).as_ref() == Some(grant) && latest()?)
    };
    if !current()? {
        return Ok(Check::Idle);
    }
    let delivered = |id: String, allow_alert: bool| -> Result<Effect, String> {
        let notification = if !plan.notify {
            Notification::Off
        } else if allow_alert && current()? {
            notify_once(h, notifications, &id)?
        } else {
            h.app_store(SPACE)?.transaction(|tx| {
                reserve_notification(tx, &id, false)?
                    .ok_or_else(|| "missing notification receipt".into())
            })?
        };
        Ok(Effect::Delivered {
            message_id: id,
            notification,
        })
    };
    let effect = match &plan.purpose {
        Purpose::Once { .. } => {
            return local::alert(
                h,
                work,
                grant,
                notifications,
                saved,
                period.day,
                missed,
            );
        }
        Purpose::DailyBrief => {
            if !super::enabled(h)? {
                return Ok(Check::Idle);
            }
            let op = Operation::Daily {
                schedule_id: plan.id.clone(),
                day: day.clone(),
            };
            if missed || period.at < authorized_since {
                // Look up committed notices after a restart without a second
                // execution or a late alert. Never classify uncertainty as a miss.
                match super::reconcile_notice(h, &op, grant)? {
                    Some(State::Published(brief)) => {
                        delivered(brief.message_id, false)?
                    }
                    Some(_) => return Ok(Check::Pending),
                    None => {
                        let existing = h
                            .app_store("morning-brief")?
                            .transaction(|tx| {
                                flowy_morning_brief::run::inspect(
                                    &super::Rows(tx),
                                    &op,
                                    &grant.owner,
                                )
                            })?;
                        match existing {
                            None => Effect::Missed,
                            Some(super::Step::Known(State::Silent(reason))) => {
                                Effect::Silent(reason)
                            }
                            Some(super::Step::Known(State::Failed)) => {
                                Effect::Failed
                            }
                            _ => return Ok(Check::Pending),
                        }
                    }
                }
            } else {
                match super::execute(h, work, grant, &op, latest).await? {
                    State::Published(brief) => {
                        delivered(brief.message_id, true)?
                    }
                    State::Silent(reason) => Effect::Silent(reason),
                    State::Failed => Effect::Failed,
                    State::Pending | State::Ready(_) => {
                        return Ok(Check::Pending);
                    }
                }
            }
        }
    };
    if kind.grant(work).as_ref() != Some(grant) {
        return Ok(Check::Pending);
    }
    h.app_store(SPACE)?.transaction(|tx| {
        let mut active =
            decode(&tx.get(&key(&plan.id))?.ok_or("unknown schedule")?)?;
        if active != *saved {
            return Ok(Check::Idle);
        }
        active.last = Some(day);
        active.outcome = Some(effect.clone());
        write(tx, &active)?;
        Ok(Check::Recorded(effect))
    })
}
