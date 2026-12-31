//! Root Work plans are independent of milestones, user-visible delivery and
//! the current runner state. A later plan replaces the entire snapshot.
use super::{Inner, Outcome, Value, current_work};
use serde_json::json;
pub(crate) fn schema() -> Value {
    json!({"type":"object","required":["todos"],"additionalProperties":false,"properties":{
        "todos":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["content","status"],
        "properties":{"content":{"type":"string"},"activeForm":{"type":"string"},
        "status":{"type":"string","enum":["pending","in_progress","completed"]}}}}
    }})
}

pub(crate) fn parse(args: &Value) -> Outcome<Value> {
    let raw = args["todos"].as_array().ok_or("expected todos")?;
    let steps: Vec<_> = raw
        .iter()
        .filter_map(|entry| {
            let text = entry["content"].as_str()?.trim();
            let status = entry["status"].as_str()?;
            if text.is_empty()
                || !matches!(status, "pending" | "in_progress" | "completed")
            {
                return None;
            }
            let mut step = json!({"text":text,"status":status});
            if let Some(active) = entry["activeForm"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                step["activeText"] = json!(active);
            }
            Some(step)
        })
        .collect();
    if steps.is_empty() && !raw.is_empty() {
        return Err("no valid plan steps".into());
    }
    Ok(json!({"steps":steps}))
}

pub(super) fn update(
    host: &Inner,
    key: &str,
    rev: u64,
    args: &Value,
) -> Outcome<String> {
    let plan = parse(args)?;
    let db = host.store()?;
    let mut task = current_work(&db, key, rev)?;
    if task.archived || host.cancel.is_cancelled() {
        return Err("work session closed".into());
    }
    task.plan = Some((rev, plan.clone()));
    db.save(&task)?;
    Ok(plan.to_string())
}
