use super::{
    AuthClient, ConsumptionDim, FixedClock, Period, ReadFailure, Rfc3339,
    Session, account_data, parse,
};
use flowy_account::CreditConsumptionStats;
use time::{Date, Duration, OffsetDateTime, Time};

const TICK: Duration = Duration::milliseconds(1);

pub(super) struct Window {
    pub from: OffsetDateTime,
    pub until: OffsetDateTime,
    pub now: OffsetDateTime,
    pub spent: Option<i64>,
    pub points: Vec<flowy_account::CreditConsumptionPoint>,
}

fn bounds(
    stats: &CreditConsumptionStats,
) -> Option<(OffsetDateTime, OffsetDateTime)> {
    let timestamp = |text: &str| {
        if text.ends_with("-00:00") {
            None
        } else {
            parse(text)
        }
    };
    let from = timestamp(stats.start_time.as_deref()?)?;
    let end = timestamp(stats.end_time.as_deref()?)?;
    (stats.dim == "day" && from.time() == Time::MIDNIGHT && from <= end)
        .then_some((from, end))
}

impl Period {
    fn first_day(self, today: Date) -> Option<Date> {
        match self {
            Self::Month => today.replace_day(1).ok(),
            Self::Days14 | Self::All => today.checked_sub(Duration::days(13)),
        }
    }
}

impl Window {
    pub(super) fn zone(&self) -> String {
        let offset = self.now.offset();
        let sign = if offset.is_negative() { '-' } else { '+' };
        format!(
            "{sign}{:02}:{:02}",
            offset.whole_hours().unsigned_abs(),
            offset.minutes_past_hour().unsigned_abs()
        )
    }

    pub(super) fn read<E>(
        auth: &AuthClient,
        mut authorized: impl FnMut() -> Result<Session, ReadFailure<E>>,
        period: Period,
        clock: Option<FixedClock>,
    ) -> Result<Option<Self>, ReadFailure<E>> {
        let mut stats = |start: &str, end: &str| {
            account_data(auth.credits_consumption_stats(
                &authorized()?.access_token,
                ConsumptionDim::Day,
                start,
                end,
            ))
        };
        if let Some(clock) = clock {
            let Some(mut window) = Self::fixed(period, clock) else {
                return Ok(None);
            };
            let end = window.until - TICK;
            let (Ok(left), Ok(right)) =
                (window.from.format(&Rfc3339), end.format(&Rfc3339))
            else {
                return Ok(None);
            };
            if let Some(data) = stats(&left, &right)?
                && bounds(&data) == Some((window.from, end))
            {
                window.spent = data.total;
                window.points = data.list;
            }
            return Ok(Some(window));
        }
        // The default seven calendar days locate today's billing date only.
        // Send a date without an offset so the service resolves its own midnight.
        let Some((start, last)) = stats("", "")?.as_ref().and_then(bounds)
        else {
            return Ok(None);
        };
        let today = last.date();
        if today - start.date() != Duration::days(6)
            || last.time().as_hms_nano() != (23, 59, 59, 999_000_000)
        {
            return Ok(None);
        }
        let Some(first) = period.first_day(today) else {
            return Ok(None);
        };
        let Some(data) = stats(&first.to_string(), "")? else {
            return Ok(None);
        };
        let Some((from, now)) = bounds(&data) else {
            return Ok(None);
        };
        // The default response also witnesses a specific midnight. A range
        // spanning that date must not contradict the observed calendar.
        let different_start = first == start.date() && from != start;
        let changed_inside = first < start.date()
            && from.offset() == now.offset()
            && start.offset() != now.offset();
        if different_start
            || changed_inside
            || from.date() != first
            || now.date() != today
            || now.offset() != last.offset()
        {
            return Ok(None);
        }
        // End timestamps returned by the service are inclusive, to one millisecond.
        Ok(now.checked_add(TICK).map(|until| Self {
            from,
            until,
            now,
            spent: data.total,
            points: data.list,
        }))
    }

    fn fixed(period: Period, clock: FixedClock) -> Option<Self> {
        let now = clock.now.checked_to_offset(clock.offset)?;
        let from = period
            .first_day(now.date())?
            .midnight()
            .assume_offset(clock.offset);
        let until = now.checked_add(TICK)?;
        Some(Self {
            from,
            until,
            now,
            spent: None,
            points: Vec::new(),
        })
    }
}
