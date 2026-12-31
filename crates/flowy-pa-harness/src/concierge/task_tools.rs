//! Main tools for inspecting and updating Concierge-owned task chats:
//! `chat_list`, `chat_read`, and `chat_update`.

use super::{param, summary};
use crate::{
    Inner, Outcome, Task,
    chat::{
        Store, dialogue,
        task_meta::{self, ListBucket, PutOff},
    },
};
use serde_json::{Map, Value, json};
use std::sync::Arc;

const MAX_LIST_ITEMS: usize = 20;

pub(super) fn list_schema() -> Value {
    json!({
        "type": "object",
        "description": "Returns every non-archived Main-owned task matching the filters, in original order (not capped at 20). Only the 20 most recently modified non-ended or 24h-recently-ended tasks carry a 200-char delivered_preview from their latest published delivery; other rows omit preview and unreviewed report text. Use chat_read for full content.",
        "properties": {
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
            }
        },
        "required": ["chatId"],
        "additionalProperties": false
    })
}

/// Build one Main-visible task record. Includes Main-private `note` (never
/// present in public `Snapshot` or Work/Report prompts) and suppresses any
/// unreviewed `pending_report` output.
pub(super) fn main_row(
    task: &Task,
    delivered_preview: Option<String>,
) -> Value {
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
    row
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

pub(super) fn list(db: &Store, args: &Value) -> Outcome<String> {
    let obj = args
        .as_object()
        .ok_or("chat_list arguments must be an object")?;
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "includeEnded" | "recentlyEnded" | "here" | "status"
        ) {
            return Err(format!("unsupported chat_list field: {key}"));
        }
    }
    let include_ended = optional_bool(obj, "includeEnded")?;
    let recently_ended = optional_bool(obj, "recentlyEnded")?;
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
        if here && !task.is_origin_here() {
            continue;
        }
        let bucket = task_meta::list_bucket(&task);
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
    for (_, _, task) in &matched {
        if preview_ids.contains(&task.id) {
            let preview = db.delivered_preview(task)?;
            rows.push(main_row(task, preview));
        } else {
            // Listed without a preview; never bypass via summary.report or
            // expose unreviewed drafts, and skip preview body scans.
            let mut row = main_row(task, None);
            row["report"] = Value::Null;
            rows.push(row);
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
    let messages = db.read_dialogue(&t, last, from)?;
    drop(db);

    let mut result = main_row(&t, preview);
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
            "chatId" | "name" | "note" | "archived" | "putOff" | "putOffUntil"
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

    let mut t = db.task(key)?;
    if !db.is_main_owned(&t)? {
        return Err("unknown task".into());
    }
    let wait_id = if put_off_flag {
        if t.archived || t.status != "waiting" {
            return Err(
                "putOff requires the task to be waiting for the user's answer"
                    .into(),
            );
        }
        Some(
            t.waiting
                .as_ref()
                .map(|w| w.wait_id.clone())
                .ok_or("putOff requires an active wait on this task")?,
        )
    } else {
        None
    };

    // All validation passed. Apply only the requested fields atomically.
    let mut dirty = false;
    let mut cancel_active = false;
    if let Some(name) = new_name {
        if t.initial_title.is_none() && name != t.title {
            t.initial_title = Some(t.title.clone());
        }
        t.title = name;
        t.title_version = t.title_version.saturating_add(1);
        dirty = true;
    }
    if let Some(note) = new_note {
        t.private_note = note;
        t.note_version = t.note_version.saturating_add(1);
        dirty = true;
    }
    if let Some(flag) = new_archived {
        if flag {
            if !task_meta::is_ended_status(&t.status) && t.status != "unknown" {
                t.stop(false);
            } else if t.status == "unknown" {
                t.waiting = None;
                t.put_off = None;
            }
            t.archived = true;
            t.archived_version = t.archived_version.saturating_add(1);
            cancel_active = true;
            dirty = true;
        } else if t.archived {
            t.archived = false;
            t.archived_version = t.archived_version.saturating_add(1);
            dirty = true;
        }
    }
    if let Some(wait_id) = wait_id {
        t.put_off = Some(PutOff {
            wait_id,
            until: put_off_until,
        });
        t.put_off_version = t.put_off_version.saturating_add(1);
        dirty = true;
    }

    if dirty {
        db.save(&t)?;
        t = db.task(key)?;
    }
    if cancel_active && let Some(cancel) = db.active.get(key) {
        cancel.cancel();
    }
    let preview = db.delivered_preview(&t)?;
    Ok(main_row(&t, preview).to_string())
}
