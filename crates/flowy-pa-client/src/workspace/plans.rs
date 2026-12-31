//! Local plan management and read-only application pages. No model catalog
//! is needed to inspect a plan, withdraw one, or read a published brief.
use super::*;
use crate::due::{
    self,
    schedule::{
        self, Effect, Mode, Notification, Plan, Purpose, Schedule, When,
    },
};
use flowy_morning_brief::{Brief, run::Silence};
use jiff::Timestamp;
use serde::Deserialize;

pub(super) mod reminders;

fn cursor(epoch: &str, table: &str, key: &str) -> String {
    let boundary = Sha256::digest(json!([epoch, table, key]).to_string());
    format!("{boundary:x}.{key}")
}

pub(super) fn boundary<'a>(
    epoch: &str,
    table: &str,
    body: &'a Value,
) -> Result<Option<&'a str>, Failure> {
    let Some(encoded) = required_nullable(body, "cursor")? else {
        return Ok(None);
    };
    let (_, key) = encoded.split_once('.').ok_or(Failure::CursorExpired)?;
    if key.is_empty() || cursor(epoch, table, key) != encoded {
        return Err(Failure::CursorExpired);
    }
    Ok(Some(key))
}

pub(super) fn decimal(value: &str) -> Result<u64, Failure> {
    value
        .parse::<u64>()
        .ok()
        .filter(|n| n.to_string() == value)
        .ok_or(Failure::InvalidInput)
}

pub(super) fn operation_id(value: &str) -> Result<&str, Failure> {
    uuid::Uuid::try_parse(value)
        .ok()
        .filter(|u| {
            u.get_version_num() == 7
                && u.get_variant() == uuid::Variant::RFC4122
                && u.to_string() == value
        })
        .map(|_| value)
        .ok_or(Failure::InvalidInput)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Change {
    expected_revision: String,
    plan: Setting,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Setting {
    plan_id: String,
    kind: String,
    text: Value,
    mode: String,
    start_date: String,
    time: String,
    time_zone: String,
    grace_seconds: String,
    notify: bool,
}

impl Setting {
    fn validate(self) -> Result<Plan, Failure> {
        operation_id(&self.plan_id)?;
        let purpose = match (self.kind.as_str(), self.text) {
            ("once", Value::String(text))
                if !text.trim().is_empty() && !text.contains('\0') =>
            {
                Purpose::Once { text }
            }
            ("dailyBrief", Value::Null) => Purpose::DailyBrief,
            _ => return Err(Failure::InvalidInput),
        };
        let mode = match self.mode.as_str() {
            "active" => Mode::Active,
            "paused" => Mode::Paused,
            "cancelled" => Mode::Cancelled,
            _ => return Err(Failure::InvalidInput),
        };
        let grace = decimal(&self.grace_seconds)?;
        if grace > 86_400
            || self.start_date.len() != 10
            || self.time.len() != 5
            || self.time.as_bytes()[2] != b':'
            || self.time_zone.trim().is_empty()
        {
            return Err(Failure::InvalidInput);
        }
        Ok(Plan {
            id: self.plan_id,
            purpose,
            mode,
            start_date: self.start_date,
            time: self.time,
            time_zone: self.time_zone,
            grace_seconds: grace as u32,
            notify: self.notify,
        })
    }
}

fn setting(plan: &Plan) -> Value {
    let (kind, text) = match &plan.purpose {
        Purpose::Once { text } => ("once", Some(text)),
        Purpose::DailyBrief => ("dailyBrief", None),
    };
    let mode = match plan.mode {
        Mode::Active => "active",
        Mode::Paused => "paused",
        Mode::Cancelled => "cancelled",
    };
    json!({"planId":plan.id,"kind":kind,"text":text,"mode":mode,
        "startDate":plan.start_date,"time":plan.time,"timeZone":plan.time_zone,
        "graceSeconds":plan.grace_seconds.to_string(),"notify":plan.notify})
}

pub(super) fn silence(value: &Silence) -> &'static str {
    match value {
        Silence::NoNewSources => "noNewSources",
        Silence::SourcesChanged => "sourcesChanged",
    }
}

fn effect(value: &Effect) -> Value {
    let state = match value {
        Effect::Missed => "missed",
        Effect::Failed => "failed",
        Effect::Silent(reason) => silence(reason),
        Effect::Delivered {
            message_id,
            notification,
        } => {
            let status = match notification {
                Notification::Off => "off",
                Notification::Skipped => "skipped",
                Notification::Unknown => "unknown",
                Notification::Accepted => "accepted",
                Notification::Failed => "failed",
            };
            return json!({"state":"delivered","messageId":message_id,"notification":status});
        }
    };
    json!({"state":state,"messageId":null,"notification":null})
}

fn project(saved: &Schedule, now: Timestamp) -> Result<Value, Failure> {
    let (phase, at) = match saved.when(now).map_err(|_| Failure::Unavailable)? {
        When::Inactive => ("inactive", None),
        When::Missed(_) => ("missed", None),
        When::Next(p) => ("next", Some(p.at.to_string())),
        When::Due(p) => ("due", Some(p.at.to_string())),
    };
    Ok(
        json!({"plan":setting(&saved.plan),"revision":saved.revision.to_string(),"phase":phase,
        "nextAt":at,"lastPeriod":saved.last,"lastEffect":saved.outcome.as_ref().map(effect)}),
    )
}

pub(super) fn brief_view(brief: &Brief) -> Value {
    let sources:Vec<_> = brief.sources.iter().map(|s|json!({
        "taskId":s.task_id,"waitId":s.wait_id,"revision":s.revision.to_string(),"prompt":s.prompt
    })).collect();
    json!({"period":brief.period,"messageId":brief.message_id,"text":brief.text,"sources":sources})
}

impl Workspace {
    pub(super) fn closed_settings(root: &Path) -> Result<(bool, u64), Failure> {
        Harness::read_closed_app(root, OWNER, "due", due::read_settings)
            .map(|r| r.unwrap_or((true, 0)))
            .map_err(|_| Failure::Unavailable)
    }

    pub(super) fn local(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
    ) -> Result<Arc<Running>, Failure> {
        let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        if let Some(active) = gate.running(epoch)? {
            return Ok(active);
        }
        let session = gate.authorized(epoch)?;
        let root = gate.store.root();
        let gateway = Gateway::for_workspace(&gate.auth, root, &session, None)
            .map_err(|_| Failure::Unavailable)?;
        gate.install(epoch, || Running::open(gateway, root))
    }

    pub(crate) fn schedules(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        let id = required_nullable(body, "planId")?;
        let after = boundary(epoch, "plans", body)?;
        if after.is_some() && id.is_some() {
            return Err(Failure::InvalidInput);
        }
        let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        let Some(running) = gate.running(epoch)? else {
            if Harness::has_app_records(
                gate.store.root(),
                OWNER,
                "due",
                "plan/",
            )
            .map_err(|_| Failure::Unavailable)?
            {
                return Err(Failure::Unavailable);
            }
            return if after.is_some() {
                Err(Failure::CursorExpired)
            } else {
                Ok(json!({"items":[],"nextCursor":null}))
            };
        };
        let h = &running.harness;
        let rows = if let Some(id) = id {
            match schedule::load(h, id) {
                Ok(saved) => vec![saved],
                Err(e) if e == "unknown schedule" => vec![],
                Err(_) => return Err(Failure::Unavailable),
            }
        } else {
            schedule::page(h, after).map_err(|_| Failure::Unavailable)?
        };
        let next = if id.is_none()
            && let Some(last) = rows.last()
            && !schedule::page(h, Some(&last.plan.id))
                .map_err(|_| Failure::Unavailable)?
                .is_empty()
        {
            Some(cursor(epoch, "plans", &last.plan.id))
        } else {
            None
        };
        let now = Timestamp::now();
        let items = rows
            .iter()
            .map(|saved| project(saved, now))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({"items":items,"nextCursor":next}))
    }

    pub(crate) fn save_schedule(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        let Change {
            expected_revision,
            plan,
        } = serde_json::from_value(body.clone())
            .map_err(|_| Failure::InvalidInput)?;
        let expected = decimal(&expected_revision)?;
        let plan = plan.validate()?;
        let running = self.local(gate, epoch)?;
        let h = &running.harness;
        gate.authorized(epoch)?;
        let id = plan.id.clone();
        match schedule::save(h, plan, expected) {
            Ok(saved) => project(&saved, Timestamp::now())
                .map_err(|_| Failure::Unconfirmed),
            Err(e) if e == "schedule changed" => {
                let revision = match schedule::load(h, &id) {
                    Ok(saved) => saved.revision,
                    Err(e) if e == "unknown schedule" => 0,
                    Err(_) => return Err(Failure::Unavailable),
                };
                Err(Failure::Changed(revision))
            }
            Err(e) if e == "retired schedule" => Err(Failure::Forbidden),
            Err(e)
                if matches!(
                    e.as_str(),
                    "invalid start date"
                        | "invalid local time"
                        | "unknown time zone"
                        | "invalid schedule"
                        | "invalid reminder"
                ) =>
            {
                Err(Failure::InvalidInput)
            }
            Err(_) => Err(Failure::Unconfirmed),
        }
    }

    pub(crate) fn brief_history(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        body: &Value,
    ) -> Result<Value, Failure> {
        let after = boundary(epoch, "history", body)?;
        let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        if let Some(active) = gate.running(epoch)? {
            return history(&active, epoch, after);
        }
        if !Self::closed_settings(gate.store.root())?.0 {
            return Err(Failure::Forbidden);
        }
        let page = Harness::read_closed_app(
            gate.store.root(),
            OWNER,
            "morning-brief",
            |tx| due::read_history(tx, after),
        )
        .map_err(history_error)?;
        match page {
            Some(page) => Ok(history_page(page, epoch)),
            None if after.is_some() => Err(Failure::CursorExpired),
            None => Ok(json!({"items":[],"nextCursor":null})),
        }
    }
}

pub(super) fn history(
    running: &Running,
    epoch: &str,
    after: Option<&str>,
) -> Result<Value, Failure> {
    let page = due::history(&running.harness, &running.work, after)
        .map_err(history_error)?;
    Ok(history_page(page, epoch))
}

fn history_error(e: String) -> Failure {
    match e.as_str() {
        "application disabled" => Failure::Forbidden,
        "expired history cursor" => Failure::CursorExpired,
        _ => Failure::Unavailable,
    }
}

fn history_page(page: flowy_morning_brief::Page, epoch: &str) -> Value {
    let items = page.items.iter().map(brief_view).collect::<Vec<_>>();
    let next = page.next_cursor.map(|k| cursor(epoch, "history", &k));
    json!({"items":items,"nextCursor":next})
}

pub(super) type ConfirmWatch =
    Box<dyn Fn(&str, &str, &str) -> bool + Send + Sync>;
impl crate::ipc::PaIpc {
    #[must_use]
    pub fn on_watch_confirm(
        &self,
        confirm: impl Fn(&str, &str, &str) -> bool + Send + Sync + 'static,
    ) -> bool {
        self.gate
            .workspace
            .confirm_watch
            .set(Box::new(confirm))
            .is_ok()
    }
}
