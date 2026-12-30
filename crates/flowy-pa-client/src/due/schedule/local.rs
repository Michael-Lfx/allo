//! Fixed reminders commit their message and period together. System alerts
//! run after commit, one at a time so a session change stops the next item.
use super::*;
use crate::due::{BriefWork, Grant};
use flowy_pa_harness::{AppTx, NoticeBatch};

pub(super) fn applies(saved: &Schedule) -> bool {
    !saved.plan.notify && matches!(saved.plan.purpose, Purpose::Once { .. })
}

fn record(
    tx: &AppTx<'_>,
    notices: &mut NoticeBatch<'_>,
    saved: &Schedule,
    day: Date,
    missed: bool,
) -> Result<(Check, bool), String> {
    let id = &saved.plan.id;
    let Purpose::Once { text } = &saved.plan.purpose else {
        return Err("invalid local reminder".into());
    };
    let Some(raw) = tx.get(&key(id))? else {
        return Ok((Check::Idle, false));
    };
    let mut current = decode(&raw)?;
    if current != *saved {
        return Ok((Check::Idle, false));
    }
    let message = match notices.get(id)? {
        Some(old) if old.text != *text => return Ok((Check::Pending, false)),
        Some(old) => Some(old.id),
        None if missed => None,
        None => Some(notices.publish(id, text)?),
    };
    let mut send = false;
    let effect = match message {
        None => Effect::Missed,
        Some(message_id) => {
            let notification = if !current.plan.notify {
                Notification::Off
            } else if let Some(receipt) =
                reserve_notification(tx, &message_id, !missed)?
            {
                receipt
            } else {
                send = true;
                Notification::Unknown
            };
            Effect::Delivered {
                message_id,
                notification,
            }
        }
    };
    current.last = Some(day.to_string());
    current.outcome = Some(effect.clone());
    write(tx, &current)?;
    Ok((Check::Recorded(effect), send))
}

pub(super) fn alert(
    h: &Harness,
    work: &impl BriefWork,
    grant: &Grant,
    port: &impl Notifications,
    saved: &Schedule,
    day: Date,
    missed: bool,
) -> Result<Check, String> {
    let (mut check, send) =
        h.publish_notices(SPACE, "once", |tx, notices| {
            let result = record(tx, notices, saved, day, missed)?;
            if work.reminder_revoked() {
                return Err("reminder login ended".into());
            }
            Ok(result)
        })?;
    if send
        && let Check::Recorded(Effect::Delivered {
            message_id,
            notification,
        }) = &mut check
        && work.reminder_grant().as_ref() == Some(grant)
    {
        *notification =
            send_reserved(h, port, message_id, Some(&saved.plan.id))?;
    }
    Ok(check)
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
            let (outcome, _) = record(tx, notices, saved, day, missed)?;
            checked.push(outcome);
        }
        if work.reminder_revoked() {
            return Err("reminder login ended".into());
        }
        Ok(checked)
    })?;
    failure.map_or(Ok(checked), Err)
}
