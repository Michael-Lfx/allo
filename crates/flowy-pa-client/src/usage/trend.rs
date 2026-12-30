//! The service calendar groups debits. Call timestamps determine token days.
use super::{Metric, ModelCallItem, Period, parse, window::Window};
use serde::Serialize;
use std::collections::BTreeMap;
use time::{Date, Duration};

#[derive(Default, Serialize)]
pub(super) struct Trend {
    from: Option<String>,
    days: Vec<Day>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Day {
    day: String,
    spent: Metric,
    total_tokens: Metric,
}

impl Trend {
    pub(super) fn project(
        range: &Window,
        period: Period,
        calls: &[&ModelCallItem],
        covered: bool,
    ) -> Self {
        let first = range.from.date();
        let last = range.now.date();
        let span = (last - first).whole_days();
        // Two different offsets don't tell us when each local day starts.
        if range.from.offset() != range.now.offset() || !(0..31).contains(&span)
        {
            return Self::default();
        }
        let mut by_day = BTreeMap::<Date, Vec<_>>::new();
        for call in calls {
            let Some(day) = call
                .created_at
                .as_deref()
                .and_then(parse)
                .and_then(|at| at.checked_to_offset(range.now.offset()))
                .map(|at| at.date())
            else {
                return Self::default();
            };
            by_day.entry(day).or_default().push(*call);
        }
        let limited = period == Period::All;
        let mut days = Vec::with_capacity(span as usize + 1);
        for n in 0..=span {
            let date = first + Duration::days(n);
            let day = date.to_string();
            let mut entries = range.points.iter().filter(|p| p.bucket == day);
            let spent = entries
                .next()
                .and_then(|p| p.consumed)
                .filter(|_| entries.next().is_none());
            let rows = by_day.get(&date).map_or(&[][..], Vec::as_slice);
            let tokens = if rows.is_empty() && !covered {
                None
            } else {
                rows.iter().try_fold(0_i64, |sum, row| {
                    sum.checked_add(row.prompt_tokens.filter(|n| *n >= 0)?)?
                        .checked_add(row.completion_tokens.filter(|n| *n >= 0)?)
                })
            };
            days.push(Day {
                day,
                spent: Metric::new(spent, !limited),
                total_tokens: Metric::new(tokens, covered),
            });
        }
        // Do not use an inconsistent breakdown to overwrite a separate total.
        let sum = days
            .iter()
            .filter_map(|d| d.spent.value)
            .try_fold(0_i64, i64::checked_add);
        if sum.is_none_or(|subtotal| {
            range.spent.is_some_and(|total| {
                subtotal > total
                    || (subtotal != total
                        && days.iter().all(|d| d.spent.value.is_some()))
            })
        }) {
            for item in &mut days {
                item.spent = Metric::new(None, false);
            }
        }
        Self {
            from: Some(first.to_string()),
            days,
        }
    }
}
