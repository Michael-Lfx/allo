//! Main searches by subject, not time. Resolve the same search against
//! publication receipts and current plan data while holding the write lock.
use super::*;
use flowy_pa_harness::{AppTx, NoticeBatch};

fn matching(
    tx: &AppTx<'_>,
    notices: &NoticeBatch<'_>,
    query: &str,
    now: Timestamp,
    limit: usize,
) -> Result<Vec<Schedule>, String> {
    let query = query.trim().to_lowercase();
    let mut before = None;
    let mut matches = vec![];
    loop {
        let rows = tx.list("plan/", before.as_deref(), PAGE_SIZE)?;
        let end = rows.len() < PAGE_SIZE;
        before = rows.last().map(|(key, _)| key.clone());
        for row in rows {
            let saved = read_row(row)?;
            if let Purpose::Once { text } = &saved.plan.purpose
                && saved.last.is_none()
                && saved.outcome.is_none()
                && text.to_lowercase().contains(&query)
                && matches!(saved.when(now)?, When::Next(_))
                && notices.get(&saved.plan.id)?.is_none()
            {
                matches.push(saved);
                if matches.len() == limit {
                    return Ok(matches);
                }
            }
        }
        if end {
            return Ok(matches);
        }
    }
}

pub(crate) fn search(
    h: &Harness,
    query: &str,
    now: Timestamp,
) -> Result<(Vec<Schedule>, bool), String> {
    h.publish_notices(SPACE, "once", |tx, notices| {
        let mut matches = matching(tx, notices, query, now, PAGE_SIZE + 1)?;
        let more = matches.len() > PAGE_SIZE;
        matches.truncate(PAGE_SIZE);
        Ok((matches, more))
    })
}

/// None means no change. A due, already published or ambiguous target is
/// never editable, even if its stored revision did not advance.
pub(crate) fn apply(
    h: &Harness,
    plan: Plan,
    previous: Option<(&str, &Schedule)>,
    revoked: impl Fn() -> bool,
) -> Result<Option<Schedule>, String> {
    h.publish_notices(SPACE, "once", |tx, notices| {
        let now = Timestamp::now();
        if revoked() || !matches!(plan.purpose, Purpose::Once { .. }) {
            return Err("reminder unavailable".into());
        }
        let expected = if let Some((query, selected)) = previous {
            let rows = matching(tx, notices, query, now, 2)?;
            if rows.as_slice() != std::slice::from_ref(selected)
                || plan.id != selected.plan.id
                || plan.purpose != selected.plan.purpose
            {
                return Ok(None);
            }
            selected.revision
        } else {
            if tx.get(&key(&plan.id))?.is_some()
                || notices.get(&plan.id)?.is_some()
            {
                return Ok(None);
            }
            0
        };
        if plan.mode != Mode::Cancelled {
            let Ok((date, time, zone)) = plan.parse() else {
                return Ok(None);
            };
            let at = zone
                .to_ambiguous_timestamp(date.to_datetime(time))
                .unambiguous();
            if !at.is_ok_and(|at| at > Timestamp::now()) {
                return Ok(None);
            }
        }
        let saved = save_in(tx, notices, plan, expected)?;
        if revoked() {
            return Err("reminder login ended".into());
        }
        Ok(Some(saved))
    })
}
