//! Read-only personal account projection. Receipt totals may include team charges.
mod trend;
mod window;

use flowy_account::{
    AuthClient, AuthError, ConsumptionDim, ModelCallItem, Session,
};
use time::{
    OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Period {
    Month,
    Days14,
    All,
}

/// Use only where the service confirms a fixed accounting offset.
/// A timestamp alone does not establish a calendar across DST changes.
#[derive(Clone, Copy)]
pub struct FixedClock {
    pub now: OffsetDateTime,
    pub offset: UtcOffset,
}

fn parse(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s, &Rfc3339).ok()
}

use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    scope: &'static str,
    period: &'static str,
    time_zone: Option<String>,
    as_of: Option<String>,
    balance: Metric,
    spent: Metric,
    input_tokens: Metric,
    output_tokens: Metric,
    cached_tokens: Metric,
    #[serde(skip_serializing_if = "Option::is_none")]
    trend: Option<trend::Trend>,
}

#[derive(Serialize)]
struct Metric {
    state: &'static str,
    #[serde(serialize_with = "as_decimal")]
    value: Option<i64>,
}

fn as_decimal<S: serde::Serializer>(
    number: &Option<i64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    number.map(|n| n.to_string()).serialize(serializer)
}

impl Metric {
    fn new(count: Option<i64>, complete: bool) -> Self {
        let value = count.filter(|n| *n >= 0);
        let state = if value.is_none() {
            "unknown"
        } else if complete {
            "complete"
        } else {
            "partial"
        };
        Self { state, value }
    }
}

impl Usage {
    pub(crate) fn empty(period: Period) -> Self {
        let period = match period {
            Period::Month => "month",
            Period::Days14 => "days14",
            Period::All => "all",
        };
        Self {
            period,
            ..Self::from_balance(None)
        }
    }

    pub fn from_balance(balance: Option<i64>) -> Self {
        Self {
            scope: "personal",
            period: "month",
            time_zone: None,
            as_of: None,
            balance: Metric::new(balance, true),
            spent: Metric::new(None, false),
            input_tokens: Metric::new(None, false),
            output_tokens: Metric::new(None, false),
            cached_tokens: Metric::new(None, false),
            trend: None,
        }
    }

    /// The account service supplies personal consumption independently of
    /// balance changes and mixed personal/team receipts.
    pub fn with_personal_trend(
        mut self,
        trend: &flowy_account::CreditConsumptionStats,
    ) -> Self {
        let from = trend.start_time.as_deref().and_then(parse);
        let to = trend.end_time.as_deref().and_then(parse);
        let valid = from.zip(to).is_some_and(|(a, b)| a < b);
        self.spent = Metric::new(trend.total.filter(|_| valid), true);
        self
    }

    /// Rows are for one account and a single time window. Partial rows
    /// cannot establish a zero or a complete cache hit rate.
    pub fn with_calls(self, rows: &[ModelCallItem], complete: bool) -> Self {
        let (rows, complete) = distinct(rows, complete);
        self.with_unique_calls(&rows, complete)
    }

    fn with_unique_calls(
        mut self,
        rows: &[&ModelCallItem],
        complete: bool,
    ) -> Self {
        let sum = |field: fn(&ModelCallItem) -> Option<i64>| {
            if rows.is_empty() && !complete {
                return Metric::new(None, false);
            }
            Metric::new(
                rows.iter().try_fold(0_i64, |total, row| {
                    total.checked_add(field(row).filter(|n| *n >= 0)?)
                }),
                complete,
            )
        };
        self.input_tokens = sum(|row| row.prompt_tokens);
        self.output_tokens = sum(|row| row.completion_tokens);
        self.cached_tokens = sum(|row| {
            let input = row.prompt_tokens?;
            row.cache_tokens.filter(|n| *n <= input)
        });
        self
    }

    pub fn total_tokens(&self) -> Option<String> {
        Some(
            self.input_tokens
                .value?
                .checked_add(self.output_tokens.value?)?
                .to_string(),
        )
    }

    pub fn uncached_tokens(&self) -> Option<String> {
        Some(
            self.input_tokens
                .value?
                .checked_sub(self.cached_tokens.value?)?
                .to_string(),
        )
    }

    pub fn cache_hit_percent(&self) -> Option<u8> {
        if self.cached_tokens.state != "complete" {
            return None;
        }
        let prompt = i128::from(self.input_tokens.value?);
        let cached = i128::from(self.cached_tokens.value?);
        u8::try_from((cached * 100 + prompt / 2).checked_div(prompt)?).ok()
    }
}

pub(crate) enum ReadFailure<E> {
    Caller(E),
    AuthRequired,
}

impl<E> ReadFailure<E> {
    pub(crate) fn or_auth(self, expired: E) -> E {
        match self {
            Self::Caller(error) => error,
            Self::AuthRequired => expired,
        }
    }
}

fn account_data<T, E>(
    reply: Result<T, AuthError>,
) -> Result<Option<T>, ReadFailure<E>> {
    match reply {
        Err(AuthError::SessionExpired | AuthError::AuthRequired) => {
            Err(ReadFailure::AuthRequired)
        }
        other => Ok(other.ok()),
    }
}

impl Usage {
    /// Blocking read scoped by the caller's current generation. Every request
    /// rechecks that generation. The service's unproven history is bounded
    /// to the same observable fourteen days, explicitly marked partial.
    pub fn read<E>(
        auth: &AuthClient,
        authorized: impl FnMut() -> Result<Session, E>,
        period: Period,
        clock: Option<FixedClock>,
    ) -> Result<Self, E> {
        match Self::read_details(auth, authorized, period, clock) {
            Ok((usage, ..)) => Ok(usage),
            Err(ReadFailure::Caller(error)) => Err(error),
            // Callers of this projection supply only a local error type.
            // Discard even previously loaded fields on a remote refusal.
            Err(ReadFailure::AuthRequired) => Ok(Self::empty(period)),
        }
    }

    pub(crate) fn read_details<E>(
        auth: &AuthClient,
        authorized: impl FnMut() -> Result<Session, E>,
        period: Period,
        clock: Option<FixedClock>,
    ) -> Result<(Self, Vec<ModelCallItem>, bool), ReadFailure<E>> {
        Self::load(auth, authorized, period, clock, false)
    }

    pub(crate) fn load<E>(
        auth: &AuthClient,
        mut authorized: impl FnMut() -> Result<Session, E>,
        period: Period,
        clock: Option<FixedClock>,
        include_trend: bool,
    ) -> Result<(Self, Vec<ModelCallItem>, bool), ReadFailure<E>> {
        let mut authorized = || authorized().map_err(ReadFailure::Caller);
        let balance =
            account_data(auth.credits_balance(&authorized()?.access_token))?;
        let mut view = Self::empty(period);
        view.balance = Metric::new(balance, true);
        view.trend = include_trend.then(trend::Trend::default);
        let Some(range) =
            window::Window::read(auth, &mut authorized, period, clock)?
        else {
            authorized()?;
            return Ok((view, Vec::new(), false));
        };
        let (from, until) = (range.from, range.until);
        let bounded = period != Period::All;
        view.time_zone = Some(range.zone());
        view.as_of = range.now.format(&Rfc3339).ok();
        view.spent = Metric::new(range.spent, bounded);
        let mut rows = Vec::new();
        let mut complete = false;
        let mut total = None;
        let mut valid = true;
        let mut previous = None;
        let mut received = 0usize;
        let started = std::time::Instant::now();
        for page in 1..=2 {
            if started.elapsed() >= std::time::Duration::from_secs(15) {
                break;
            }
            let Some(batch) = account_data(auth.model_calls(
                &authorized()?.access_token,
                page,
                200,
            ))?
            else {
                break;
            };
            let count = batch.total.and_then(|n| usize::try_from(n).ok());
            if page == 1 {
                total = count;
            }
            valid &=
                count.is_some() && total == count && batch.list.len() <= 200;
            let size = batch.list.len();
            received += size;
            for row in batch.list.into_iter().take(200) {
                valid &= previous.is_none_or(|id| row.chat_id < id)
                    && row.chat_id > 0
                    && row.created_at.as_deref().and_then(parse).is_some();
                previous = Some(row.chat_id);
                // Keep both sides of an ID conflict, including a row whose
                // timestamp places it outside the requested period.
                rows.push(row);
            }
            if !valid || size < 200 || total == Some(received) {
                complete = valid && total == Some(received);
                break;
            }
        }
        authorized()?;
        let (mut window, covered) = distinct(&rows, complete && bounded);
        window.retain(|row| {
            row.created_at
                .as_deref()
                .and_then(parse)
                .is_some_and(|at| (from..until).contains(&at))
        });
        if include_trend {
            view.trend =
                Some(trend::Trend::project(&range, period, &window, covered));
        }
        Ok((
            view.with_unique_calls(&window, covered),
            window.into_iter().cloned().collect(),
            covered,
        ))
    }
}

fn distinct(
    rows: &[ModelCallItem],
    complete: bool,
) -> (Vec<&ModelCallItem>, bool) {
    let mut unique = std::collections::BTreeMap::new();
    let mut complete = complete;
    for row in rows {
        if row.chat_id <= 0 {
            complete = false;
            continue;
        }
        unique
            .entry(row.chat_id)
            .and_modify(|seen: &mut Option<&ModelCallItem>| {
                complete = false;
                if *seen != Some(row) {
                    *seen = None;
                }
            })
            .or_insert(Some(row));
    }
    let rows = unique.into_values().flatten().collect::<Vec<_>>();
    (rows, complete)
}

/// Independent of the posting-date trend. These amounts cover loaded
/// personal calls in their creation window, grouped by verified local keys.
pub struct Breakdown {
    pub groups: Vec<CallGroup>,
    pub unassigned: CallGroup,
    pub complete: bool,
}

pub struct CallGroup {
    pub calls: usize,
    pub personal: Option<String>,
    pub percent: Option<u8>,
}

impl Breakdown {
    pub(crate) fn tasks(
        &self,
        ids: &[String],
        scanned: bool,
    ) -> serde_json::Value {
        let complete = scanned && self.complete;
        let values = |group: &CallGroup| {
            let calls = i64::try_from(group.calls)
                .ok()
                .filter(|&n| complete || n > 0);
            let spent = if calls == Some(0) {
                Some(0)
            } else {
                group.personal.as_ref().and_then(|n| n.parse().ok())
            };
            serde_json::json!({"calls":Metric::new(calls,complete),"spent":Metric::new(spent,complete)})
        };
        let items: Vec<_> = ids
            .iter()
            .zip(&self.groups)
            .filter(|(_, g)| g.calls > 0)
            .map(|(id, g)| {
                let mut item = values(g);
                item["taskId"] = serde_json::json!(id);
                item["sharePercent"] = serde_json::json!(
                    g.percent.filter(|_| complete).map(|n| n.to_string())
                );
                item
            })
            .collect();
        serde_json::json!({"items":items,"unassigned":values(&self.unassigned)})
    }

    pub(crate) fn detail(&self, message_id: &str) -> serde_json::Value {
        let group = self.groups.first().filter(|entry| entry.calls > 0);
        let calls = group.and_then(|g| i64::try_from(g.calls).ok());
        let spent = group.and_then(|g| g.personal.as_ref()?.parse().ok());
        serde_json::json!({
            "messageId": message_id,
            "calls": Metric::new(calls, self.complete),
            "spent": Metric::new(spent, self.complete)
        })
    }

    pub(crate) fn from_calls(
        rows: &[ModelCallItem],
        links: &std::collections::BTreeMap<i64, Option<usize>>,
        count: usize,
        complete: bool,
    ) -> Self {
        let mut totals = vec![(0usize, Some(0_i64)); count + 1];
        let mut complete = complete;
        for row in rows {
            let index =
                links.get(&row.chat_id).copied().flatten().unwrap_or(count);
            let (calls, sum) = &mut totals[index];
            *calls += 1;
            if let Some(known) = row.credit_consumed.filter(|v| *v > 0) {
                *sum = sum.and_then(|n| n.checked_add(known));
            } else {
                complete = false;
            }
        }
        let complete = complete
            && totals[count].0 == 0
            && totals.iter().all(|(_, sum)| sum.is_some());
        let denominator = (complete
            && totals.iter().filter(|(n, _)| *n > 0).count() > 1)
            .then(|| {
                totals.iter().try_fold(0_i128, |d, (_, n)| {
                    d.checked_add(i128::from((*n)?))
                })
            })
            .flatten();
        let mut groups: Vec<_> = totals
            .into_iter()
            .map(|(calls, sum)| {
                let amount = sum.filter(|n| *n > 0);
                let percent = amount.zip(denominator).and_then(|(n, d)| {
                    u8::try_from((i128::from(n) * 100 + d / 2).checked_div(d)?)
                        .ok()
                });
                CallGroup {
                    calls,
                    personal: amount.map(|n| n.to_string()),
                    percent,
                }
            })
            .collect();
        let unassigned =
            groups.pop().expect("unassigned bucket always included");
        Self {
            groups,
            unassigned,
            complete,
        }
    }
}
