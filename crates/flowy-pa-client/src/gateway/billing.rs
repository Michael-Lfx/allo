use super::*;
use crate::usage::{Breakdown, FixedClock, Period, Usage};
use flowy_account::ModelCallItem;

impl Gateway {
    /// One account read. Keys come from the workspace, never from upstream
    /// call numbers. A receipt proves a link, not a personal amount.
    pub fn personal_usage(
        &self,
        period: Period,
        clock: FixedClock,
        sources: &[String],
    ) -> Result<(Usage, Breakdown), String> {
        if sources.len() > REQUEST_LIMIT
            || sources
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != sources.len()
        {
            return Err("invalid usage selection".into());
        }
        read_attribution(
            &self.0.auth,
            || self.session().map_err(str::to_owned),
            period,
            Some(clock),
            self.0.priority,
            sources.iter().map(|source| self.recorded_attempts(source)),
            SESSION_CHANGED.to_string(),
        )
    }
}

/// Both cold and running workspaces bind the lookup to an existing attempt
/// list. Authorization is renewed before every request and at return.
pub(crate) fn read_attribution<E>(
    auth: &AuthClient,
    mut authorized: impl FnMut() -> Result<Session, E>,
    period: Period,
    clock: Option<FixedClock>,
    routes: &[&str],
    sources: impl ExactSizeIterator<Item = Result<Vec<AttemptRef>, E>>,
    expired: E,
) -> Result<(Usage, Breakdown), E> {
    let (view, rows, mut covered) =
        match Usage::read_details(auth, &mut authorized, period, clock) {
            Ok(details) => details,
            Err(error) => return Err(error.or_auth(expired)),
        };
    let mut groups = BTreeMap::<i64, Option<usize>>::new();
    let mut seen = std::collections::BTreeSet::new();
    let started = std::time::Instant::now();
    // A turn cannot be assigned to the first claimant before the other tasks
    // have been checked. Discard both claims before any receipt lookup.
    let sources = sources.collect::<Result<Vec<_>, _>>()?;
    let mut claims = BTreeMap::new();
    for (index, records) in sources.iter().enumerate() {
        for attempt in records {
            let claim = Some((index, attempt));
            claims
                .entry(attempt.turn_id.as_str())
                .and_modify(|entry| {
                    if *entry != claim {
                        *entry = None;
                    }
                })
                .or_insert(claim);
        }
    }
    let group_count = sources.len();
    'groups: for (index, attempts) in sources.iter().enumerate() {
        for attempt in attempts {
            if claims[attempt.turn_id.as_str()].is_none() {
                covered = false;
                continue;
            }
            if seen.contains(&attempt.turn_id) {
                continue;
            }
            if seen.len() >= ATTRIBUTION_LIMIT
                || started.elapsed() >= Duration::from_secs(15)
            {
                covered = false;
                break 'groups;
            }
            if !routes.contains(&attempt.route.as_str())
                || !valid_receipt_list(std::slice::from_ref(&attempt.turn_id))
            {
                covered = false;
                continue;
            }
            seen.insert(attempt.turn_id.clone());
            let session = authorized()?;
            let bill = match auth
                .credits_usage_by_turn(&session.access_token, &attempt.turn_id)
            {
                Ok(bill)
                    if bill.turn_id == attempt.turn_id
                        && bill.call_count == Some(bill.calls.len()) =>
                {
                    bill
                }
                Err(AuthError::SessionExpired | AuthError::AuthRequired) => {
                    return Err(expired);
                }
                _ => {
                    covered = false;
                    continue;
                }
            };
            let mut in_this_turn = std::collections::BTreeSet::new();
            for call in bill.calls {
                let Some(row) =
                    rows.iter().find(|row| row.chat_id == call.chat_id)
                else {
                    // A mixed receipt cannot prove why a personal row is
                    // missing. Keep matched calls but withhold completeness.
                    covered = false;
                    continue;
                };
                let group =
                    confirmed(row, &attempt.route, &call).then_some(index);
                let first = in_this_turn.insert(call.chat_id);
                groups
                    .entry(call.chat_id)
                    .and_modify(|prior| {
                        // A new receipt claiming an already linked call
                        // makes the attribution ambiguous even in one group.
                        if first || *prior != group {
                            *prior = None;
                        }
                    })
                    .or_insert(group);
            }
        }
    }
    authorized()?;
    let breakdown = Breakdown::from_calls(&rows, &groups, group_count, covered);
    Ok((view, breakdown))
}

fn confirmed(
    row: &ModelCallItem,
    route: &str,
    call: &flowy_account::TurnCreditUsageCall,
) -> bool {
    row.channel_model_id > 0
        && row.channel_model_id == call.channel_model_id
        && matches_receipt(route, &row.model_name)
        && matches_receipt(route, &call.model_name)
        && row.created_at.is_some()
        && row.created_at == call.created_at
}
