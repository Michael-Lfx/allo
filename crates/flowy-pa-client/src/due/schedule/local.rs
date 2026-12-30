//! Deliver messages without system alerts in the same transaction as the
//! saved periods. Alert callbacks and paid work must stay outside this lock.
use super::*;
use crate::due::{BriefWork, Grant};

pub(super) fn applies(saved: &Schedule) -> bool {
    !saved.plan.notify && matches!(saved.plan.purpose, Purpose::Once { .. })
}

pub(super) fn publish(
    h: &Harness,
    work: &impl BriefWork,
    grant: &Grant,
    plans: &[Schedule],
    now: Timestamp,
) -> Result<Vec<Check>, String> {
    let mut ready = Vec::new();
    let mut failure = None;
    for saved in plans.iter().filter(|s| applies(s)) {
        match saved.when(now) {
            Ok(When::Inactive | When::Next(_)) => {}
            Ok(When::Due(p)) => ready.push((saved, p.day, false)),
            Ok(When::Missed(p)) => ready.push((saved, p.day, true)),
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    if ready.is_empty() || work.reminder_grant().as_ref() != Some(grant) {
        return failure.map_or_else(|| Ok(Vec::new()), Err);
    }
    let checked = h.publish_notices(SPACE, "once", |tx, notices| {
        let mut checked = Vec::with_capacity(ready.len());
        for (saved, day, missed) in ready {
            let id = &saved.plan.id;
            let Purpose::Once { text } = &saved.plan.purpose else {
                return Err("invalid local reminder".into());
            };
            let Some(raw) = tx.get(&key(id))? else {
                continue;
            };
            let mut current = decode(&raw)?;
            if current != *saved {
                continue;
            }
            let message = match notices.get(id)? {
                Some(old) if old.text != *text => {
                    checked.push(Check::Pending);
                    continue;
                }
                Some(old) => Some(old.id),
                None if missed => None,
                None => Some(notices.publish(id, text)?),
            };
            let effect = match message {
                None => Effect::Missed,
                Some(message_id) => Effect::Delivered {
                    message_id,
                    notification: Notification::Off,
                },
            };
            current.last = Some(day.to_string());
            current.outcome = Some(effect.clone());
            write(tx, &current)?;
            checked.push(Check::Recorded(effect));
        }
        if work.reminder_revoked() {
            return Err("reminder login ended".into());
        }
        Ok(checked)
    })?;
    failure.map_or(Ok(checked), Err)
}
