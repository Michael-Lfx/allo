//! One reminder session per Main input. Selection expires with this turn.
use super::*;
use crate::due::{BriefWork, schedule::reminders};
use flowy_pa_harness::{ReminderRequest, Reminders, ScheduleGrant};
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
            let config =
                crate::due::schedule::briefs::snapshot(&host.harness).ok();
            let source = input.clone();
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
                    let result = if let ReminderRequest::BriefConfigure {
                        enabled,
                        times,
                    } = request
                    {
                        let old = config
                            .as_ref()
                            .ok_or("brief schedule unavailable")?;
                        crate::due::schedule::briefs::configure(
                            &host.harness,
                            old,
                            &source,
                            &local,
                            enabled,
                            times,
                            || host.gateway.is_revoked(),
                        )?
                    } else {
                        mut_turn
                            .lock()
                            .map_err(|_| "reminder session closed")?
                            .run(&host.harness, request, || {
                                host.gateway.is_revoked()
                            })?
                    };
                    if !current() {
                        return Err("reminder result unconfirmed".into());
                    }
                    Ok(result)
                }),
            })
        }))
        .map_err(|_| Failure::Unavailable)?;
    if gate.workspace.confirm_watch.get().is_some() {
        let weak = Arc::downgrade(gate);
        let binding = Arc::downgrade(running);
        // SessionGate::attach holds the session lock until it publishes this
        // exact Running. Only consult background() from the installed closure.
        let view = weak.clone();
        let prompt =
            move |label: &str, description: &str| {
                let Some(gate) = view.upgrade() else {
                    return false;
                };
                let Some(epoch) = gate.visible_epoch() else {
                    return false;
                };
                gate.authorized(&epoch).is_ok()
                    && gate.workspace.confirm_watch.get().is_some_and(
                        |dialog| dialog(&epoch, label, description),
                    )
                    && gate.authorized(&epoch).is_ok()
            };
        let ask = prompt.clone();
        let session = weak.clone();
        let active = binding.clone();
        running
            .harness
            .register_schedule_confirmation(move |scope, description| {
                let (Some(gate), Some(host)) =
                    (session.upgrade(), active.upgrade())
                else {
                    return false;
                };
                let Some(before) = live_login_grant(&gate, &host) else {
                    return false;
                };
                let label = format!(
                    "周期任务 {} 计划第 {} 版",
                    scope.task_id, scope.schedule_version
                );
                ask(&label, description)
                    && live_login_grant(&gate, &host).as_ref() == Some(&before)
                    && authorize_task_schedule(
                        &gate,
                        &host,
                        &scope.task_id,
                        scope.schedule_version,
                    )
                    .is_ok()
            })
            .map_err(|_| Failure::Unavailable)?;
        running
            .harness
            .register_wake_host(prompt, move || {
                let (Some(gate), Some(host)) =
                    (weak.upgrade(), binding.upgrade())
                else {
                    return false;
                };
                !host.gateway.is_revoked()
                    && live_login_grant(&gate, &host).is_some()
            })
            .map_err(|_| Failure::Unavailable)?;
    }
    wire_task_schedules(gate, running)
}

const TASK_SCHEDULE_GRANT_NS: &str = "task-schedule-grant";

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredTaskScheduleGrant {
    owner: String,
    generation: String,
    task_id: String,
    schedule_version: u64,
}

fn task_grant_key(task_id: &str) -> String {
    format!("grant/{task_id}")
}

fn live_login_grant(
    gate: &SessionGate,
    running: &Running,
) -> Option<crate::due::Grant> {
    let active = gate.background(running).ok()?;
    let expected_owner = active
        .user_id
        .filter(|id| *id > 0)
        .map(crate::gateway::owner_key)?;
    let login = running.work.reminder_grant()?;
    if login.owner != expected_owner || login.generation.trim().is_empty() {
        return None;
    }
    Some(login)
}

/// Install a fail-closed recurring-task authorizer bound to the current
/// account, login generation, task, and schedule policy version. Never
/// inherits morning-brief settings or treats default login as paid consent.
fn wire_task_schedules(
    gate: &Arc<SessionGate>,
    running: &Arc<Running>,
) -> Result<(), Failure> {
    let weak = Arc::downgrade(gate);
    let binding = Arc::downgrade(running);
    let grants = running
        .harness
        .app_store(TASK_SCHEDULE_GRANT_NS)
        .map_err(|_| Failure::Unavailable)?;
    running
        .harness
        .register_schedule_authorizer(Arc::new(move |scope| {
            if scope.task_id.trim().is_empty() || scope.schedule_version == 0 {
                return None;
            }
            let host = binding.upgrade()?;
            let session = weak.upgrade()?;
            let login = live_login_grant(&session, &host)?;
            let key = task_grant_key(&scope.task_id);
            let raw = grants.transaction(|tx| tx.get(&key)).ok().flatten()?;
            let saved =
                serde_json::from_str::<Option<StoredTaskScheduleGrant>>(&raw)
                    .ok()
                    .flatten()?;
            if saved.owner != login.owner
                || saved.generation != login.generation
                || saved.task_id != scope.task_id
                || saved.schedule_version != scope.schedule_version
            {
                return None;
            }
            if live_login_grant(&session, &host).as_ref() != Some(&login) {
                return None;
            }
            Some(ScheduleGrant {
                owner: login.owner,
                generation: login.generation,
                task_id: scope.task_id.clone(),
                schedule_version: scope.schedule_version,
            })
        }))
        .map_err(|_| Failure::Unavailable)
}

pub(in crate::workspace) fn authorize_task_schedule(
    gate: &SessionGate,
    running: &Running,
    task_id: &str,
    schedule_version: u64,
) -> Result<ScheduleGrant, Failure> {
    if task_id.trim().is_empty() || schedule_version == 0 {
        return Err(Failure::InvalidInput);
    }
    let login = live_login_grant(gate, running).ok_or(Failure::AuthRequired)?;
    let record = StoredTaskScheduleGrant {
        owner: login.owner.clone(),
        generation: login.generation.clone(),
        task_id: task_id.to_owned(),
        schedule_version,
    };
    let encoded = serde_json::to_string(&Some(&record))
        .map_err(|_| Failure::Unavailable)?;
    let key = task_grant_key(task_id);
    running
        .harness
        .app_store(TASK_SCHEDULE_GRANT_NS)
        .map_err(|_| Failure::Unavailable)?
        .transaction(|tx| tx.put(&key, &encoded))
        .map_err(|_| Failure::Unavailable)?;
    if live_login_grant(gate, running).as_ref() != Some(&login) {
        return Err(Failure::AuthRequired);
    }
    Ok(ScheduleGrant {
        owner: record.owner,
        generation: record.generation,
        task_id: record.task_id,
        schedule_version: record.schedule_version,
    })
}

#[cfg(test)]
pub(in crate::workspace) fn revoke_task_schedule(
    running: &Running,
    task_id: &str,
) -> Result<(), Failure> {
    if task_id.trim().is_empty() {
        return Err(Failure::InvalidInput);
    }
    let key = task_grant_key(task_id);
    running
        .harness
        .app_store(TASK_SCHEDULE_GRANT_NS)
        .map_err(|_| Failure::Unavailable)?
        .transaction(|tx| tx.put(&key, "null"))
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
            ReminderRequest::BriefConfigure { .. } => {
                return Err("missing schedule snapshot".into());
            }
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
