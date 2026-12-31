//! Main tools for inspecting and updating Concierge-owned task chats:
//! `chat_list`, `chat_read`, and `chat_update`.

use super::{param, summary};
use crate::{
    Inner, Outcome, Task,
    chat::{
        Store, dialogue,
        schedule::{ScheduleChange, TaskPatch},
        task_meta::{self, ListBucket},
    },
};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::{Map, Value, json};
use std::sync::Arc;

const MAX_LIST_ITEMS: usize = 20;

pub(super) fn list_schema() -> Value {
    json!({
        "type": "object",
        "description": "Returns every non-archived Main-owned task matching the filters, in original order (not capped at 20). Only the 20 most recently modified non-ended or 24h-recently-ended tasks carry a 200-char delivered_preview from their latest published delivery; other rows omit preview and unreviewed report text. Use chat_read for full content.",
        "properties": {
            "details":{"type":"boolean","description":"Include the private note, schedule brief and last change time. Default false."},
            "includeEnded": {
                "type": "boolean",
                "description": "Include ended tasks (done, stopped, incomplete, failed) in the returned list. Default false. Expired ended tasks (>24h) are listed but do not receive a delivered_preview."
            },
            "recentlyEnded": {
                "type": "boolean",
                "description": "Include tasks ended within the last 24 hours. Default false. They compete for the 20 most-recently-modified preview slots alongside non-ended tasks."
            },
            "here": {
                "type": "boolean",
                "description": "Limit results to tasks started from this chat. Default false."
            },
            "status": {
                "type": "string",
                "enum": ["needs_you", "active", "later", "ended"],
                "description": "Filter by task bucket: needs_you (waiting on user), active (queued/running/review), later (put off or paused), or ended (done/stopped/incomplete/failed)."
            }
        },
        "required": [],
        "additionalProperties": false
    })
}

pub(super) fn read_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "chatId": {
                "type": "string",
                "description": "Exact id of the selected task from chat_list. Never use a message id, source, title, or list index."
            },
            "last": {
                "type": "integer",
                "minimum": 1,
                "maximum": dialogue::MAX_READ_LAST,
                "description": "Number of most recent task dialogue messages to return (default 6, max 30)."
            },
            "from": {
                "type": "integer",
                "minimum": 0,
                "description": "Non-negative character offset within each returned message text (default 0; each slice is capped at 30000 characters)."
            }
        },
        "required": ["chatId"],
        "additionalProperties": false
    })
}

pub(super) fn update_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "chatId": {
                "type": "string",
                "description": "Exact id of the selected task from chat_list. Never use a message id, source, title, or list index."
            },
            "name": {
                "type": "string",
                "description": "New task title (trimmed, non-empty, at most 50 characters)."
            },
            "note": {
                "type": ["string", "null"],
                "description": "Concierge-private note for this task. Trim-empty string or null clears it. Never shown to the user, snapshots, Work, or logs."
            },
            "archived": {
                "type": "boolean",
                "description": "true archives the task and terminates unfinished or pending-approval work; false only unarchives without restarting."
            },
            "putOff": {
                "type": "boolean",
                "description": "Only true is allowed, and only while the task is waiting for the user's answer; bound to the current wait."
            },
            "putOffUntil": {
                "type": "string",
                "description": "Only valid together with putOff=true. Strict ISO-8601 timestamp with explicit timezone (e.g. 2026-12-31T18:00:00+08:00 or Z)."
            },
            "schedule": schedule_schema(true)
        },
        "required": ["chatId"],
        "additionalProperties": false
    })
}

pub(super) fn schedule_schema(allow_null: bool) -> Value {
    let ty = if allow_null {
        json!(["object", "null"])
    } else {
        json!("object")
    };
    json!({
        "type": ty,
        "description": "Recurring schedule configuration, saved only: never starts a task, grants execution/payment authorization, or decides approvals. Object requires local 24-hour at (no cron). On chat_update pass null to remove the schedule; null is invalid on chat_start. For when_it_matters, Main reviews every authorized run and may stay silent in main chat only for completed no-change plain-text reply_in_chat runs (never file deliverables, waits, approvals, or format changes).",
        "properties": {
            "at": {
                "type": "string",
                "pattern": "^([0-9]|0[0-9]|1[0-9]|2[0-3]):[0-5][0-9]$",
                "description": "Local wall-clock time of day in H:MM or HH:MM (canonicalized to HH:MM, 24-hour, e.g. 09:00). Never a cron expression or full timestamp."
            },
            "tzid": {
                "type": ["string", "null"],
                "description": "IANA timezone name (e.g. Asia/Shanghai), never a fixed offset such as +08:00. Omit to inherit existing timezone on update; null resets to floating system-local timezone."
            },
            "days": {
                "type": ["array", "null"],
                "items": {"type": "string", "enum": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]},
                "minItems": 1,
                "description": "Weekdays mon..sun. Omit or null for daily; all seven days also mean daily."
            },
            "brief": {
                "type": "string",
                "minLength": 1,
                "description": "Private recurring instruction for claimed runs. Omit on create to inherit the task brief or on update to keep the current schedule brief."
            },
            "report": {
                "type": "string",
                "enum": ["every_run", "when_it_matters"],
                "description": "Report policy (default every_run). With when_it_matters, Main reviews every authorized run and may stay silent in main chat only for completed no-change plain-text reply_in_chat runs (never file deliverables, waits, approvals, or format changes)."
            }
        },
        "required": ["at"],
        "additionalProperties": false
    })
}

/// Build one Main-visible task record. Includes Main-private `note` (never
/// present in public `Snapshot` or Work/Report prompts) and suppresses any
/// unreviewed `pending_report` output. `brief` is gated by `with_brief`.
pub(super) fn main_row(
    task: &Task,
    delivered_preview: Option<String>,
    with_brief: bool,
) -> Outcome<Value> {
    let mut row = summary(task);
    row["state"] = json!(task_meta::list_bucket(task).as_str());
    row["archived"] = json!(task.archived);
    if let Some(put_off) = task.active_put_off() {
        row["putOff"] = json!(true);
        row["putOffWaitId"] = json!(put_off.wait_id);
        if let Some(until) = &put_off.until {
            row["putOffUntil"] = json!(until);
        }
    }
    if let Some(note) = &task.private_note {
        row["note"] = json!(note.as_str());
    }
    if let Some(milestone) = &task.progress {
        row["milestone"] = json!(milestone);
    }
    if let Some(preview) = delivered_preview {
        row["delivered_preview"] = json!(preview);
    }
    if let Some(wait) = &task.waiting {
        row["waiting"] = json!({
            "wait_id": wait.wait_id,
            "kind": wait.kind,
            "prompt": wait.prompt,
        });
    }
    if let Some(ended_at) = &task.ended_at {
        row["ended_at"] = json!(ended_at);
    }
    if let Some(schedule) = task.schedule_view(Timestamp::now(), with_brief)? {
        row["schedule"] = schedule;
    }
    Ok(row)
}

fn optional_bool(obj: &Map<String, Value>, key: &str) -> Outcome<bool> {
    match obj.get(key) {
        None => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(format!("{key} must be a boolean")),
    }
}

fn is_recent_ended(db: &Store, task: &Task, now_ms: i64) -> Outcome<bool> {
    let Some(ended_ms) = db.task_ended_at_ms(task)? else {
        return Ok(false);
    };
    let age_ms = now_ms.saturating_sub(ended_ms);
    Ok(ended_ms <= now_ms.saturating_add(60_000)
        && age_ms <= task_meta::RECENT_ENDED_MS)
}

#[cfg(test)]
fn list(db: &Store, args: &Value) -> Outcome<String> {
    list_in(db, args, "main", false)
}
pub(super) fn list_in(
    db: &Store,
    args: &Value,
    current: &str,
    topics: bool,
) -> Outcome<String> {
    let obj = args
        .as_object()
        .ok_or("chat_list arguments must be an object")?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "includeEnded" | "recentlyEnded" | "here" | "status" | "details"
        ) {
            return Err(format!("unsupported chat_list field: {key}"));
        }
    }
    let include_ended = optional_bool(obj, "includeEnded")?;
    let recently_ended = optional_bool(obj, "recentlyEnded")?;
    let details = optional_bool(obj, "details")?;
    let here = optional_bool(obj, "here")?;
    let status = match obj.get("status") {
        None => None,
        Some(Value::String(raw)) => Some(ListBucket::parse(raw)?),
        Some(_) => return Err("status must be a string".into()),
    };

    let now_ms = task_meta::now_utc_ms()?;
    let mut matched: Vec<(i64, i64, Task)> = Vec::new();
    for (rowid, task) in db.tasks_with_rowid()? {
        if !db.is_main_owned(&task)? || task.archived {
            continue;
        }
        if (here || !topics)
            && task.origin_chat.as_deref().unwrap_or("main") != current
        {
            continue;
        }
        let bucket = if db.watches.later(&task)
            && !task_meta::is_ended_status(&task.status)
        {
            ListBucket::Later
        } else {
            task_meta::list_bucket(&task)
        };
        let keep = match status {
            Some(want) => bucket == want,
            None => {
                bucket != ListBucket::Ended
                    || include_ended
                    || (recently_ended && is_recent_ended(db, &task, now_ms)?)
            }
        };
        if !keep {
            continue;
        }
        let recency = task
            .updated_at
            .as_deref()
            .and_then(|ts| task_meta::parse_iso8601_tz_ms(ts).ok())
            .unwrap_or(0);
        matched.push((recency, rowid, task));
    }
    // Every matching task stays in the returned list in original rowid order.
    // Only the 20 most recently modified non-ended or 24h-recently-ended tasks
    // are eligible for a delivered preview; cap that ID set, not `matched`.
    let mut preview_candidates: Vec<usize> = Vec::new();
    for (idx, (_, _, task)) in matched.iter().enumerate() {
        if !task_meta::is_ended_status(&task.status)
            || is_recent_ended(db, task, now_ms)?
        {
            preview_candidates.push(idx);
        }
    }
    preview_candidates.sort_by(|&a, &b| {
        matched[b]
            .0
            .cmp(&matched[a].0)
            .then_with(|| matched[b].1.cmp(&matched[a].1))
    });
    preview_candidates.truncate(MAX_LIST_ITEMS);
    let preview_ids: std::collections::HashSet<String> = preview_candidates
        .into_iter()
        .map(|i| matched[i].2.id.clone())
        .collect();

    matched.sort_by_key(|(_, rowid, _)| *rowid);

    let mut rows = Vec::with_capacity(matched.len());
    if topics && !here && status.is_none() {
        for t in db
            .chats()?
            .into_iter()
            .filter(|t| t.chat_id != current && !t.archived)
        {
            rows.push(json!({"chatId":t.chat_id,"title":t.name,"kind":if t.chat_id=="main"{"main chat"}else{"topic chat"}}));
        }
    }
    for (_, _, task) in &matched {
        if preview_ids.contains(&task.id) {
            let preview = db.delivered_preview(task)?;
            rows.push(main_row(task, preview, details)?);
        } else {
            // Listed without a preview; never bypass via summary.report or
            // expose unreviewed drafts, and skip preview body scans.
            let mut row = main_row(task, None, details)?;
            row["report"] = Value::Null;
            rows.push(row);
        }
        if let Some(row) = rows.last_mut() {
            if details {
                row["updatedAt"] = json!(task.updated_at);
            } else if let Some(obj) = row.as_object_mut() {
                obj.remove("note");
            }
        }
        if topics && let Some(row) = rows.last_mut() {
            row["kind"] = json!("task chat");
            row["chatId"] = json!(task.id);
            row["from"] = json!(task.origin_chat.as_deref().unwrap_or("main"));
        }
        if db.watches.later(task)
            && !task_meta::is_ended_status(&task.status)
            && let Some(row) = rows.last_mut()
        {
            row["state"] = json!("later");
        }
    }
    Ok(Value::Array(rows).to_string())
}

pub(super) fn read(host: &Arc<Inner>, args: &Value) -> Outcome<String> {
    let obj = args
        .as_object()
        .ok_or("chat_read arguments must be an object")?;
    for key in obj.keys() {
        if !matches!(key.as_str(), "chatId" | "last" | "from") {
            return Err(format!("unsupported chat_read field: {key}"));
        }
    }
    let key = param(args, "chatId")?;
    let last = match obj.get("last") {
        None => dialogue::DEFAULT_READ_LAST,
        Some(val) => {
            let raw = val.as_u64().ok_or_else(|| {
                format!(
                    "last must be an integer between 1 and {}",
                    dialogue::MAX_READ_LAST
                )
            })?;
            let n = usize::try_from(raw)
                .map_err(|_| "last exceeds maximum allowed")?;
            if !(1..=dialogue::MAX_READ_LAST).contains(&n) {
                return Err(format!(
                    "last must be between 1 and {}",
                    dialogue::MAX_READ_LAST
                ));
            }
            n
        }
    };
    let from = match obj.get("from") {
        None => 0usize,
        Some(val) => {
            let raw =
                val.as_u64().ok_or("from must be a non-negative integer")?;
            usize::try_from(raw).map_err(|_| "from offset is out of range")?
        }
    };

    let db = host.store()?;
    let t = db.task(key)?;
    if !db.is_main_owned(&t)? {
        return Err("unknown task".into());
    }
    let delivered = db.delivered(&t)?;
    let preview = db.delivered_preview(&t)?;
    let later = db.watches.later(&t);
    let messages = db.read_dialogue(&t, last, from)?;
    drop(db);

    let mut result = main_row(&t, preview, true)?;
    if later && !task_meta::is_ended_status(&t.status) {
        result["state"] = json!("later");
    }
    if let Some(wait) = t.forwardable_wait() {
        result["waiting"]["cardId"] = json!(wait.wait_id);
    }
    result["messages"] = Value::Array(messages);
    result["last"] = json!(last);
    result["from"] = json!(from);
    if let Some(asset) = delivered {
        let content = host.document(&asset)?;
        result["delivered"] = json!({"asset": asset, "content": content});
    }
    Ok(result.to_string())
}

pub(super) fn update(db: &mut Store, args: &Value) -> Outcome<String> {
    let obj = args
        .as_object()
        .ok_or("chat_update arguments must be an object")?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "chatId"
                | "name"
                | "note"
                | "archived"
                | "putOff"
                | "putOffUntil"
                | "schedule"
        ) {
            return Err(format!("unsupported chat_update field: {key}"));
        }
    }
    let key = param(args, "chatId")?;

    // Validate every supplied field before reading or mutating any state.
    let new_name = match obj.get("name") {
        None => None,
        Some(Value::String(raw)) => Some(task_meta::validate_name(raw)?),
        Some(_) => return Err("name must be a string".into()),
    };
    let new_note = match obj.get("note") {
        None => None,
        Some(val) => Some(task_meta::normalize_note(val)?),
    };
    let new_archived = match obj.get("archived") {
        None => None,
        Some(Value::Bool(flag)) => Some(*flag),
        Some(_) => return Err("archived must be a boolean".into()),
    };
    let put_off_flag = match obj.get("putOff") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(Value::Bool(false)) => {
            return Err("putOff can only be true".into());
        }
        Some(_) => return Err("putOff must be true".into()),
    };
    let put_off_until = match obj.get("putOffUntil") {
        None => None,
        Some(_) if !put_off_flag => {
            return Err("putOffUntil requires putOff=true".into());
        }
        Some(Value::String(raw)) => {
            task_meta::parse_iso8601_tz_ms(raw)?;
            Some(raw.clone())
        }
        Some(_) => {
            return Err(
                "putOffUntil must be a strict ISO-8601 timestamp with timezone"
                    .into(),
            );
        }
    };
    if put_off_flag && new_archived == Some(true) {
        return Err("cannot set putOff and archived=true together".into());
    }
    let schedule = match obj.get("schedule") {
        None => None,
        Some(value) => Some(ScheduleChange::parse(value)?),
    };
    let set_schedule = matches!(schedule, Some(ScheduleChange::Set(_)));
    if put_off_flag && set_schedule {
        return Err("cannot set putOff and schedule together".into());
    }

    let patch = TaskPatch {
        name: new_name,
        note: new_note,
        archived: new_archived,
        put_off: if put_off_flag {
            Some(put_off_until)
        } else {
            None
        },
        schedule,
        wait_for_schedule: set_schedule,
    };
    // Only a schedule Set touches system timezone; never silently fall back to UTC.
    let local_tz = if set_schedule {
        TimeZone::try_system()
            .map_err(|_| "system timezone unavailable for schedule")?
    } else {
        TimeZone::UTC
    };
    let t = db.apply_task_patch(key, patch, Timestamp::now(), &local_tz)?;
    let preview = db.delivered_preview(&t)?;
    let mut row = main_row(&t, preview, false)?;
    if obj.contains_key("schedule") {
        row["executionAuthorized"] = json!(false);
        row["next"] = json!(
            "Only the schedule configuration was saved (or removed if schedule was null). Nothing was started or woken and no execution or payment authorization was granted; separate independent execution authorization is still required. Setting a schedule places an eligible idle/unstarted task into schedule wait (status paused, never an automatic paid run). With when_it_matters, Main reviews every authorized run and may stay silent in main chat only for completed no-change plain-text reply_in_chat runs (never promise silence for file deliverables, waits, approvals, or format changes)."
        );
    }
    Ok(row.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::schedule::ScheduleInput;
    const SECRET: &str = "私密周期指令-NEVER-LEAK-A4C1";

    fn ts(raw: &str) -> Timestamp {
        raw.parse().unwrap()
    }

    fn done_task(store: &Store, title: &str) -> Task {
        let mut t = Task::first(&crate::id(), title, "委托");
        t.status = "done".into();
        t.received = 1;
        store.save(&t).unwrap();
        store.task(&t.id).unwrap()
    }

    fn sched(store: &mut Store, id: &str, v: Value) -> Task {
        let s = ScheduleChange::Set(ScheduleInput::parse(&v).unwrap());
        let p = TaskPatch {
            schedule: Some(s),
            ..Default::default()
        };
        let now = ts("2026-04-06T08:00:00Z");
        store.apply_task_patch(id, p, now, &TimeZone::UTC).unwrap()
    }

    #[test]
    fn schedule_view_reads_store_and_only_includes_brief_on_explicit_details() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let base = done_task(&store, "日报");
        let id = base.id.as_str();
        let plain = done_task(&store, "普通");
        let input = json!({"at": "9:00", "tzid": "UTC", "days": ["wed", "mon"],
            "brief": SECRET, "report": "when_it_matters"});
        let t = sched(&mut store, id, input);
        let now = ts("2026-04-06T08:00:00Z");
        let v = t.schedule_view(now, false).unwrap().unwrap();
        let want = json!({"at": "09:00", "tzid": "UTC", "days": ["mon", "wed"],
            "report": "when_it_matters", "nextRunAt": "2026-04-06T09:00:00.000Z"});
        assert_eq!(v, want);
        let sr = main_row(&t, None, true).unwrap();
        assert_eq!(sr["schedule"]["brief"], SECRET);
        let detailed =
            list(&store, &json!({"includeEnded":true,"details":true})).unwrap();
        let rows: Vec<Value> = serde_json::from_str(&detailed).unwrap();
        let selected = rows.iter().find(|r| r["id"] == t.id).unwrap();
        assert_eq!(selected["schedule"]["brief"], SECRET);
        assert!(selected["updatedAt"].is_string());
        assert!(list(&store, &json!({"details":1})).is_err());

        // Projection reads current persisted Store state, not a stale handle.
        sched(&mut store, id, json!({"at": "10:30"}));
        let app0 = done_task(&store, "应用任务");
        let mut app = sched(&mut store, &app0.id, json!({"at": "08:00"}));
        app.source = "app/x".into();
        store.save(&app).unwrap();
        let listed = list(&store, &json!({"includeEnded": true})).unwrap();
        let rows: Vec<Value> = serde_json::from_str(&listed).unwrap();
        let row = rows.iter().find(|r| r["id"] == json!(t.id)).unwrap();
        assert_eq!(row["schedule"]["at"], "10:30");
        assert!(row["schedule"].get("brief").is_none());
        let plain_row =
            rows.iter().find(|r| r["id"] == json!(plain.id)).unwrap();
        assert!(plain_row.get("schedule").is_none());
        assert!(!listed.contains(SECRET) && !listed.contains(&app.id));
        let snap = serde_json::to_string(&store.snapshot().unwrap()).unwrap();
        assert!(!snap.contains(SECRET));
        let bad = json!({"chatId": app.id, "name": "越权改名"});
        assert!(update(&mut store, &bad).is_err());
        assert_eq!(store.task(&app.id).unwrap().title, "应用任务");
    }

    #[test]
    fn update_patch_atomic_wait_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let base = done_task(&store, "原任务名");
        let input = json!({"at": "09:00", "tzid": "UTC", "brief": SECRET});
        let t = sched(&mut store, &base.id, input);
        let before = store.task(&t.id).unwrap();
        let bad_cases = [
            json!({"chatId": t.id, "name": "坏名", "note": "坏注", "putOff": true}),
            json!({"chatId": t.id, "name": "坏名", "note": "坏注", "schedule": {"at": "25:00"}}),
            json!({"chatId": t.id, "name": "坏名", "schedule": {"at": "10:00", "tzid": "+08:00"}}),
            json!({"chatId": t.id, "name": "坏名", "schedule": "0 10 * * *"}),
            json!({"chatId": t.id, "name": "坏名", "archived": true, "schedule": {"at": "10:00"}}),
            json!({"chatId": t.id, "name": "坏名", "putOff": true, "schedule": {"at": "10:00"}}),
            json!({"chatId": t.id, "putOff": false}),
            json!({"chatId": t.id, "putOffUntil": "2099-01-01T00:00:00Z"}),
        ];
        for bad in &bad_cases {
            assert!(update(&mut store, bad).is_err(), "unexpected ok: {bad}");
        }
        let after = store.task(&t.id).unwrap();
        assert_eq!(after.title, "原任务名");
        assert!(after.private_note.is_none());
        assert_eq!(after.title_version, before.title_version);
        assert_eq!(after.note_version, before.note_version);
        assert_eq!(after.schedule_version(), before.schedule_version());
        assert_eq!(after.schedule().unwrap().at, before.schedule().unwrap().at);

        // Valid schedule update inherits tzid/brief, enters schedule wait, and clears via null.
        let upd = json!({"chatId": t.id, "name": "周期新名", "schedule": {"at": "10:30"}});
        let out = update(&mut store, &upd).unwrap();
        let row: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(row["title"], "周期新名");
        assert_eq!(row["schedule"]["at"], "10:30");
        assert_eq!(row["schedule"]["tzid"], "UTC");
        assert_eq!(row["executionAuthorized"], false);
        assert!(row["schedule"].get("brief").is_none());
        let saved = store.task(&t.id).unwrap();
        assert_eq!(saved.status, "paused");
        assert_eq!(saved.schedule().unwrap().brief.as_str(), SECRET);
        let cleared = update(
            &mut store,
            &json!({"chatId": t.id, "name": "移除计划", "schedule": null}),
        )
        .unwrap();
        let row: Value = serde_json::from_str(&cleared).unwrap();
        assert_eq!(row["title"], "移除计划");
        assert!(row.get("schedule").is_none());
        assert!(store.task(&t.id).unwrap().schedule().is_none());

        let mut w = done_task(&store, "待答");
        let wait_id = crate::id();
        w.status = "waiting".into();
        w.waiting = Some(crate::Waiting {
            wait_id: wait_id.clone(),
            kind: "information".into(),
            prompt: "确认?".into(),
        });
        store.save(&w).unwrap();
        let args = json!({"chatId": w.id, "name": "已改名", "note": "私注",
            "putOff": true, "putOffUntil": "2099-12-31T18:00:00+08:00"});
        let out = update(&mut store, &args).unwrap();
        let row: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(row["title"], "已改名");
        assert_eq!(row["note"], "私注");
        assert_eq!(row["putOff"], true);
        assert_eq!(row["putOffWaitId"], json!(wait_id));
        assert!(row.get("messages").is_none() && row.get("schedule").is_none());
        let saved_w = store.task(&w.id).unwrap();
        assert_eq!(saved_w.put_off.unwrap().wait_id, wait_id);

        let token = tokio_util::sync::CancellationToken::new();
        store.active.insert(t.id.clone(), token.clone());
        let arch = json!({"chatId": t.id, "archived": true});
        assert!(update(&mut store, &arch).is_ok());
        assert!(token.is_cancelled());
        update(&mut store, &json!({"chatId": t.id, "archived": false}))
            .unwrap();
        let unarchived = store.task(&t.id).unwrap();
        assert!(!unarchived.archived && unarchived.schedule().is_none());
    }
}
