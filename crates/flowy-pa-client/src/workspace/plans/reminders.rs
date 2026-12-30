//! One reminder session per Main input. Selection expires with this turn.
use super::*;
use crate::due::{BriefWork, schedule::reminders};
use flowy_pa_harness::{ReminderRequest, Reminders};
use jiff::tz::TimeZone;

#[cfg(test)]
mod tests;

pub(in crate::workspace) fn wire(
    gate: &Arc<SessionGate>,
    running: &Arc<Running>,
) -> Result<(), Failure> {
    let weak = Arc::downgrade(gate);
    let binding = Arc::downgrade(running);
    running
        .harness
        .register_reminders(Arc::new(move |input| {
            let host = binding.upgrade()?;
            weak.upgrade()?.background(&host).ok()?;
            let grant = host.work.reminder_grant()?;
            let input = operation_id(input).ok()?.to_owned();
            let zone = TimeZone::try_system().ok()?;
            let local = zone.iana_name()?.to_owned();
            let now = zone.to_datetime(Timestamp::now());
            let tomorrow = now.date().tomorrow().ok()?;
            let weak = weak.clone();
            let binding = binding.clone();
            let mut_turn = Mutex::new(Turn {
                input,
                local: local.clone(),
                selected: None,
            });
            Some(Reminders {
                clock: format!(
                    "Local time {now:.0} in {local}. Tomorrow is {tomorrow}."
                ),
                execute: Box::new(move |request| {
                    let host = binding.upgrade().ok_or("workspace closed")?;
                    let session = weak.upgrade().ok_or("login ended")?;
                    let current = || {
                        session.background(&host).is_ok()
                            && host.work.reminder_grant().as_ref()
                                == Some(&grant)
                    };
                    if !current() {
                        return Err("login changed".into());
                    }
                    let result = mut_turn
                        .lock()
                        .map_err(|_| "reminder session closed")?
                        .run(&host.harness, request, || {
                            host.gateway.is_revoked()
                        })?;
                    if !current() {
                        return Err("reminder result unconfirmed".into());
                    }
                    Ok(result)
                }),
            })
        }))
        .map_err(|_| Failure::Unavailable)
}

struct Turn {
    input: String,
    local: String,
    selected: Option<(String, Schedule)>,
}

fn rejected() -> Value {
    json!({"applied":false,"next":"No change. Ask for one matching reminder and an unambiguous future local time. Do not retry."})
}

fn view(saved: &Schedule, now: Timestamp) -> Result<Value, String> {
    project(saved, now).map_err(|_| "reminder result unconfirmed".into())
}

fn local_time(at: &str) -> Option<(String, String)> {
    let (date, time) = at.split_once('T')?;
    if date.len() != 10 || time.len() != 5 || time.as_bytes()[2] != b':' {
        return None;
    }
    Some((date.to_owned(), time.to_owned()))
}

impl Turn {
    fn run(
        &mut self,
        h: &Harness,
        request: ReminderRequest,
        revoked: impl Fn() -> bool,
    ) -> Result<Value, String> {
        let now = Timestamp::now();
        let (plan, previous) = match request {
            ReminderRequest::SearchRoutine { query } => {
                self.selected = None;
                let (rows, more) = reminders::search(h, &query, now)?;
                let items = rows
                    .iter()
                    .map(|s| view(s, now))
                    .collect::<Result<Vec<_>, _>>()?;
                if let [saved] = rows.as_slice() {
                    self.selected = Some((query, saved.clone()));
                }
                return Ok(
                    json!({"items":items,"more":more,"unique":self.selected.is_some()}),
                );
            }
            ReminderRequest::Defer {
                note,
                at,
                time_zone,
            } => {
                let Some((start_date, time)) = local_time(&at) else {
                    return Ok(rejected());
                };
                if note.trim().is_empty() || note.contains('\0') {
                    return Ok(rejected());
                }
                (
                    Plan {
                        id: self.input.clone(),
                        purpose: Purpose::Once { text: note },
                        mode: Mode::Active,
                        start_date,
                        time,
                        time_zone: time_zone
                            .unwrap_or_else(|| self.local.clone()),
                        grace_seconds: 300,
                        notify: false,
                    },
                    None,
                )
            }
            ref change => {
                let Some((query, saved)) = self.selected.as_ref() else {
                    return Ok(rejected());
                };
                let mut plan = saved.plan.clone();
                let (id, revision) = match change {
                    ReminderRequest::UpdateRoutine {
                        plan_id,
                        expected_revision,
                        at,
                        time_zone,
                    } => {
                        let Some((date, time)) = local_time(at) else {
                            return Ok(rejected());
                        };
                        plan.start_date = date;
                        plan.time = time;
                        if let Some(zone) = time_zone {
                            plan.time_zone = zone.clone();
                        }
                        (plan_id, expected_revision)
                    }
                    ReminderRequest::DeleteRoutine {
                        plan_id,
                        expected_revision,
                    } => {
                        plan.mode = Mode::Cancelled;
                        (plan_id, expected_revision)
                    }
                    _ => unreachable!(),
                };
                if id != &plan.id
                    || decimal(revision).ok() != Some(saved.revision)
                {
                    return Ok(rejected());
                }
                (plan, Some((query.as_str(), saved)))
            }
        };
        match reminders::apply(h, plan, previous, revoked)? {
            Some(saved) => Ok(
                json!({"applied":true,"schedule":view(&saved,Timestamp::now())?}),
            ),
            None => Ok(rejected()),
        }
    }
}
