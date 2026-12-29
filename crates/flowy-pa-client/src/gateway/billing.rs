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
        let (view, rows, mut covered) = Usage::read_details(
            &self.0.auth,
            || self.session(),
            period,
            Some(clock),
        )?;
        let mut groups = BTreeMap::<i64, Option<usize>>::new();
        let mut seen = std::collections::BTreeSet::new();
        let started = std::time::Instant::now();
        'groups: for (index, source) in sources.iter().enumerate() {
            let attempts = self.recorded_attempts(source)?;
            for attempt in attempts {
                if seen.len() >= 16
                    || started.elapsed() >= Duration::from_secs(15)
                {
                    covered = false;
                    break 'groups;
                }
                if !self.0.priority.contains(&attempt.route.as_str())
                    || !valid_receipt_list(std::slice::from_ref(
                        &attempt.turn_id,
                    ))
                    || !seen.insert(attempt.turn_id.clone())
                {
                    covered = false;
                    continue;
                }
                let session = self.session()?;
                let bill = match self.0.auth.credits_usage_by_turn(
                    &session.access_token,
                    &attempt.turn_id,
                ) {
                    Ok(bill)
                        if bill.turn_id == attempt.turn_id
                            && bill.call_count == Some(bill.calls.len()) =>
                    {
                        bill
                    }
                    Err(
                        AuthError::SessionExpired | AuthError::AuthRequired,
                    ) => return Err(SESSION_CHANGED.into()),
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
        self.check_owner()?;
        let breakdown =
            Breakdown::from_calls(&rows, &groups, sources.len(), covered);
        Ok((view, breakdown))
    }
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
