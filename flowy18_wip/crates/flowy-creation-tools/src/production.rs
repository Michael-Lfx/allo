//! Production tools over the local book.
//!
//! These never call the media gateway. Spending and adoption stay on the
//! existing approval path; the book still refuses a submit that was not confirmed.

use std::path::{Path, PathBuf};

use flowy_agent_core::{SessionOrigin, ToolExecutionResult};
use flowy_media_gen::{
    AdoptedFrames, AssembleGate, BookFault, ClipDraft, Join, PlanListing,
    ProductionBook, fault_code, load_book, save_book, wait_budget_secs,
};
use serde_json::{Value, json};

use crate::policy::is_project;

macro_rules! need {
    ($args:expr, $key:literal) => {
        match $args.get($key).and_then(Value::as_str) {
            Some(value) => value,
            None => return missing($key),
        }
    };
}

const WRITES: &[&str] = &[
    "plan_open",
    "clip_add",
    "batch_propose",
    "batch_submit",
    "clip_adopt",
    "assemble_run",
];

pub fn run_production(
    catalog: &Path,
    origin: &SessionOrigin,
    name: &str,
    args: &Value,
) -> ToolExecutionResult {
    if WRITES.contains(&name) && !is_project(origin) {
        return ToolExecutionResult::error(
            "home_session",
            "production writes belong to the project session",
        );
    }
    match name {
        "media_run_wait" => media_run_wait(args),
        "plan_status" => plan_status(catalog, args),
        "plan_open" => plan_open(catalog, args),
        "clip_add" => clip_add(catalog, args),
        "batch_propose" => batch_propose(catalog, args),
        "batch_submit" => batch_submit(catalog, args),
        "clip_adopt" => clip_adopt(catalog, args),
        "assemble_run" => assemble_run(catalog, args),
        _ => ToolExecutionResult::error("tool", "unknown production tool"),
    }
}

fn media_run_wait(args: &Value) -> ToolExecutionResult {
    let requested = args.get("seconds").and_then(Value::as_u64).unwrap_or(30);
    let wait_secs = wait_budget_secs(requested);
    ToolExecutionResult::success_text(
        format!("wait_secs={wait_secs} lease=false"),
        json!({ "wait_secs": wait_secs, "lease": false }),
    )
}

fn plan_status(catalog: &Path, args: &Value) -> ToolExecutionResult {
    let (_path, book) = match open_book(catalog) {
        Ok(opened) => opened,
        Err(message) => return ToolExecutionResult::error("book", message),
    };
    let plan_id = args
        .get("plan_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let opus_id = args
        .get("opus_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if !plan_id.is_empty() {
        if let Ok(status) = book.status(plan_id) {
            let rendered = serde_json::to_string(&status).unwrap_or_default();
            return ToolExecutionResult::success_text(
                rendered,
                json!({ "plan_id": plan_id }),
            );
        }
        let for_opus = book.listings(Some(plan_id));
        if !for_opus.is_empty() {
            return listed(for_opus);
        }
        return missing_plan(&book, plan_id);
    }
    listed(book.listings(opus_id))
}

fn plan_open(catalog: &Path, args: &Value) -> ToolExecutionResult {
    let id = need!(args, "plan_id");
    let opus_id = need!(args, "opus_id");
    let cap = args.get("cap").and_then(Value::as_u64).unwrap_or(0);
    let balance = args.get("balance").and_then(Value::as_u64).unwrap_or(0);
    let auto = args.get("auto").and_then(Value::as_bool).unwrap_or(false);
    let (_path, book) = match open_book(catalog) {
        Ok(opened) => opened,
        Err(message) => return ToolExecutionResult::error("book", message),
    };
    if let Some(active) =
        book.listings(None).into_iter().find(|plan| plan.active)
    {
        let text = format!(
            "plan {} is already active for opus {}",
            active.plan_id, active.opus_id
        );
        return ToolExecutionResult::success_text(
            text,
            json!({
                "plan_id": active.plan_id,
                "opus_id": active.opus_id,
                "already_open": true
            }),
        );
    }
    mutate(catalog, |book| {
        book.open_plan(id, opus_id, auto, cap, balance)?;
        Ok(json!({ "plan_id": id, "already_open": false }))
    })
}

fn clip_add(catalog: &Path, args: &Value) -> ToolExecutionResult {
    let plan_id = need!(args, "plan_id");
    let clip_id = need!(args, "clip_id");
    let prompt = need!(args, "prompt");
    let join = match args.get("join").and_then(Value::as_str).unwrap_or("c") {
        "a" => Join::Continue,
        "b" => Join::Inherit,
        _ => Join::Independent,
    };
    let frames = AdoptedFrames {
        sheet: flag(args, "sheet"),
        layout: flag(args, "layout"),
        previous_out: flag(args, "previous_out"),
        keyframe: flag(args, "keyframe"),
    };
    mutate(catalog, |book| {
        book.upsert_clip(
            plan_id,
            ClipDraft {
                id: clip_id.to_string(),
                join,
                prompt: prompt.to_string(),
                video: args
                    .get("video")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                frames,
                script_blocked: flag(args, "script_blocked"),
                source_hash: args
                    .get("source_hash")
                    .and_then(Value::as_str)
                    .unwrap_or("src")
                    .to_string(),
            },
        )?;
        let state = book.preflight(clip_id)?;
        Ok(json!({ "clip_id": clip_id, "state": state }))
    })
}

fn batch_propose(catalog: &Path, args: &Value) -> ToolExecutionResult {
    let ticket_id = need!(args, "ticket_id");
    let plan_id = need!(args, "plan_id");
    let expires_at =
        args.get("expires_at").and_then(Value::as_u64).unwrap_or(0);
    let Some(clip_ids) = string_list(args, "clip_ids") else {
        return missing("clip_ids");
    };
    mutate(catalog, |book| {
        let estimate =
            book.propose(ticket_id, plan_id, &clip_ids, expires_at)?;
        Ok(json!({ "ticket_id": ticket_id, "estimate": estimate }))
    })
}

fn batch_submit(catalog: &Path, args: &Value) -> ToolExecutionResult {
    let ticket_id = need!(args, "ticket_id");
    let now = args.get("now").and_then(Value::as_u64).unwrap_or(0);
    let confirmed = flag(args, "user_confirmed");
    mutate(catalog, |book| {
        book.set_consent(flag(args, "upload_consented"));
        book.submit(ticket_id, now, confirmed)?;
        Ok(json!({ "ticket_id": ticket_id, "submitted": true }))
    })
}

fn clip_adopt(catalog: &Path, args: &Value) -> ToolExecutionResult {
    let clip_id = need!(args, "clip_id");
    mutate(catalog, |book| {
        book.adopt(clip_id, flag(args, "user_confirmed"))?;
        Ok(json!({ "clip_id": clip_id, "adopted": true }))
    })
}

fn assemble_run(catalog: &Path, args: &Value) -> ToolExecutionResult {
    let plan_id = need!(args, "plan_id");
    let (_path, book) = match open_book(catalog) {
        Ok(opened) => opened,
        Err(message) => return ToolExecutionResult::error("book", message),
    };
    match book.assemble(plan_id) {
        AssembleGate::Ready => ToolExecutionResult::success_text(
            "assemble=ready",
            json!({ "plan_id": plan_id, "ready": true }),
        ),
        AssembleGate::Blocked => ToolExecutionResult::error(
            "assemble_blocked",
            "a clip is not adopted",
        ),
    }
}

fn mutate(
    catalog: &Path,
    edit: impl FnOnce(&mut ProductionBook) -> Result<Value, BookFault>,
) -> ToolExecutionResult {
    let (path, mut book) = match open_book(catalog) {
        Ok(opened) => opened,
        Err(message) => return ToolExecutionResult::error("book", message),
    };
    let observation = match edit(&mut book) {
        Ok(value) => value,
        Err(fault) => return book_fault(&book, fault),
    };
    book.bump_generation();
    if let Err(error) = save_book(&path, &book) {
        return ToolExecutionResult::error("book", error.to_string());
    }
    let text =
        serde_json::to_string(&observation).unwrap_or_else(|_| "ok".to_owned());
    ToolExecutionResult::success_text(text, observation)
}

fn listed(rows: Vec<PlanListing>) -> ToolExecutionResult {
    let text = if rows.is_empty() {
        "plans: none".to_owned()
    } else {
        serde_json::to_string(&rows)
            .unwrap_or_else(|_| "plans: none".to_owned())
    };
    ToolExecutionResult::success_text(text, json!({ "plans": rows }))
}

fn missing_plan(book: &ProductionBook, plan_id: &str) -> ToolExecutionResult {
    ToolExecutionResult::error(
        "missing",
        format!(
            "missing: no plan {plan_id}. known plans: {}",
            known_plans(book)
        ),
    )
}

fn known_plans(book: &ProductionBook) -> String {
    let ids = book
        .listings(None)
        .into_iter()
        .map(|plan| plan.plan_id)
        .collect::<Vec<_>>()
        .join(", ");
    if ids.is_empty() {
        "none".to_owned()
    } else {
        ids
    }
}

fn book_fault(book: &ProductionBook, fault: BookFault) -> ToolExecutionResult {
    let code = fault_code(fault);
    let detail = match fault {
        BookFault::Missing => format!(
            "no matching plan or clip. known plans: {}",
            known_plans(book)
        ),
        BookFault::Occupied => {
            let active = book.listings(None).into_iter().find(|plan| plan.active).map_or_else(
                || "none".to_owned(),
                |plan| plan.plan_id,
            );
            format!("plan {active} is already active")
        }
        BookFault::Preflight => {
            "a clip is blocked. Video prompts include the silent-film mark 不要生成对白声. Independent and inherit clips need the keyframe flag. Continue clips need previous_out. sheet and layout are required".to_owned()
        }
        BookFault::Balance => "the plan cannot cover this estimate".to_owned(),
        BookFault::Consent => "upload is not confirmed".to_owned(),
        BookFault::Ticket => {
            "the ticket is missing, expired, unconfirmed, or the clips changed"
                .to_owned()
        }
        BookFault::AdoptNeedsUser => "this clip waits for the user".to_owned(),
        BookFault::Revision => {
            "the clip is already in progress or adopted".to_owned()
        }
        BookFault::Attempts => "this clip has no attempts left".to_owned(),
        BookFault::AssembleBlocked => "a clip is not adopted".to_owned(),
        BookFault::Attention => "a clip still needs attention".to_owned(),
        BookFault::ContinuationLimit => {
            "this plan has no continuations left".to_owned()
        }
    };
    ToolExecutionResult::error(code, format!("{code}: {detail}"))
}

/// Generation of the production book next to the catalog, or zero when the
/// book is missing or unreadable. Directory listings do not change it.
#[must_use]
pub fn production_generation(data_root: &Path) -> u64 {
    let path = crate::catalog_path(data_root).parent().map_or_else(
        || data_root.join("production.json"),
        |dir| dir.join("production.json"),
    );
    load_book(&path).map_or(0, |book| book.generation())
}

fn open_book(catalog: &Path) -> Result<(PathBuf, ProductionBook), String> {
    let Some(dir) = catalog.parent() else {
        return Err("catalog has no parent".to_string());
    };
    let path = dir.join("production.json");
    load_book(&path)
        .map(|book| (path, book))
        .map_err(|error| error.to_string())
}

fn string_list(args: &Value, key: &str) -> Option<Vec<String>> {
    args.get(key).and_then(Value::as_array).map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    })
}

fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn missing(key: &str) -> ToolExecutionResult {
    ToolExecutionResult::error("args", format!("missing {key}"))
}

pub fn parameters(name: &str) -> Value {
    match name {
        "media_run_wait" => json!({
            "type": "object",
            "properties": { "seconds": { "type": "integer" } },
            "additionalProperties": false
        }),
        "plan_status" => json!({
            "type": "object",
            "properties": {
                "plan_id": { "type": "string" },
                "opus_id": { "type": "string" }
            },
            "additionalProperties": false
        }),
        "assemble_run" => json!({
            "type": "object",
            "properties": { "plan_id": { "type": "string" } },
            "required": ["plan_id"],
            "additionalProperties": false
        }),
        "plan_open" => json!({
            "type": "object",
            "properties": {
                "plan_id": { "type": "string" },
                "opus_id": { "type": "string" },
                "auto": { "type": "boolean" },
                "cap": { "type": "integer" },
                "balance": { "type": "integer" }
            },
            "required": ["plan_id", "opus_id"],
            "additionalProperties": false
        }),
        "clip_add" => json!({
            "type": "object",
            "properties": {
                "plan_id": { "type": "string" },
                "clip_id": { "type": "string" },
                "prompt": { "type": "string" },
                "join": { "type": "string" },
                "video": { "type": "boolean" },
                "sheet": { "type": "boolean" },
                "layout": { "type": "boolean" },
                "previous_out": { "type": "boolean" },
                "keyframe": { "type": "boolean" },
                "script_blocked": { "type": "boolean" },
                "source_hash": { "type": "string" }
            },
            "required": ["plan_id", "clip_id", "prompt"],
            "additionalProperties": false
        }),
        "batch_propose" => json!({
            "type": "object",
            "properties": {
                "ticket_id": { "type": "string" },
                "plan_id": { "type": "string" },
                "clip_ids": { "type": "array", "items": { "type": "string" } },
                "expires_at": { "type": "integer" }
            },
            "required": ["ticket_id", "plan_id", "clip_ids"],
            "additionalProperties": false
        }),
        "batch_submit" => json!({
            "type": "object",
            "properties": {
                "ticket_id": { "type": "string" },
                "now": { "type": "integer" },
                "user_confirmed": { "type": "boolean" },
                "upload_consented": { "type": "boolean" }
            },
            "required": ["ticket_id"],
            "additionalProperties": false
        }),
        "clip_adopt" => json!({
            "type": "object",
            "properties": {
                "clip_id": { "type": "string" },
                "user_confirmed": { "type": "boolean" }
            },
            "required": ["clip_id"],
            "additionalProperties": false
        }),
        _ => json!({ "type": "object", "additionalProperties": false }),
    }
}
