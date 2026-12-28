use super::{
    Inner, Outcome, Task, actions, assets,
    chat::Store,
    concierge::{param, schema},
    live, pi,
};
use rpi_agent::AgentTool;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

const WORK: &str = include_str!("prompts/work.md");
const MILESTONES: [&str; 2] = ["plan_set", "phase_done"];
const MILESTONE_MAX_CHARS: usize = 300;

pub async fn drive(weak: Weak<Inner>, key: String, signal: CancellationToken) {
    let mut attempted = 0;
    while run(&weak, &key, &signal, &mut attempted).await.is_err() {
        let Ok(host) = live(&weak) else { return };
        let Ok(mut db) = host.store() else { return };
        if signal.is_cancelled() {
            return;
        }
        if let Ok(mut task) = db.task(&key) {
            if task.status == "queued" && task.revision > attempted {
                attempted = task.revision;
                continue;
            }
            if matches!(
                task.status.as_str(),
                "running" | "queued" | "pending_report"
            ) {
                task.status = "interrupted".into();
                let _ = db.save(&task);
            }
        }
        db.active.remove(&key);
        break;
    }
}

async fn run(
    weak: &Weak<Inner>,
    key: &str,
    signal: &CancellationToken,
    attempted: &mut u64,
) -> Outcome<()> {
    loop {
        let (task, model, stream, has_previous) = {
            let host = live(weak)?;
            let db = host.store()?;
            let mut t = db.task(key)?;
            if signal.is_cancelled() || t.status != "queued" {
                return Ok(());
            }
            *attempted = t.revision;
            let has_previous = t.revision > 1 && db.delivered(&t)?.is_some();
            t.received = t.revision;
            t.status = "running".into();
            db.save(&t)?;
            drop(db);
            (t, host.model.clone(), host.stream.clone(), has_previous)
        };
        let mut prompt = task
            .requests
            .iter()
            .map(|r| r.brief.as_str())
            .collect::<Vec<_>>()
            .join("\n\nUpdated request:\n");
        let mut instructions = WORK.to_owned();
        if !task.feedback.is_empty() {
            use std::fmt::Write;
            let _ = write!(
                instructions,
                "\nThe last {} updates are result-review feedback, not new user requirements. Preserve all user requirements.",
                task.feedback.len()
            );
            for correction in &task.feedback {
                prompt.push_str("\n\nUpdated request:\n");
                prompt.push_str(correction);
            }
        }
        let tools = tools(weak, &task, has_previous);
        let answer = pi::run(
            model,
            stream,
            instructions,
            prompt.into(),
            tools,
            signal.clone(),
            format!("work/{key}/{}", task.revision),
        )
        .await;
        let host = live(weak)?;
        let mut db = host.store()?;
        if signal.is_cancelled() {
            return Ok(());
        }
        let mut current = db.task(key)?;
        if current.revision != task.revision {
            // The pending request now owns the next turn. Never publish the late answer.
            continue;
        }
        if current.status != "running" {
            return Ok(());
        }
        match answer {
            Ok(reply) if !reply.text.trim().is_empty() => {
                current.report = Some(reply.text);
                current.status = "pending_report".into();
                db.save(&current)?;
                host.incoming
                    .send(super::concierge::Turn::Report {
                        task: key.into(),
                        revision: current.revision,
                        attempt: current.review_attempt,
                    })
                    .map_err(|_| "report queue closed".to_owned())?;
            }
            Ok(_) => {
                current.status = "failed".into();
                db.save(&current)?;
            }
            Err(_) => {
                current.status = "interrupted".into();
                db.save(&current)?;
            }
        }
        db.active.remove(key);
        drop(db);
        return Ok(());
    }
}

fn tools(
    weak: &Weak<Inner>,
    task: &Task,
    has_previous: bool,
) -> Vec<Arc<dyn AgentTool>> {
    let mut progress = schema(&["kind", "text"]);
    progress["properties"]["kind"]["enum"] = json!(MILESTONES);
    progress["properties"]["text"]["description"] = json!(format!(
        "What happened, in at most {MILESTONE_MAX_CHARS} characters. Keep any numbers, identifiers and links exact."
    ));
    let specs = [
        (
            "progress_report",
            "Report a milestone in long work to the Concierge. Use plan_set for a settled plan or phase_done for a substantial finished step. Never use this for a question, failure, periodic update or final result.",
            progress,
        ),
        (
            "write",
            "Create a local Markdown, HTML or text file. Use a plain filename ending in .md, .html or .txt without directories, and the entire document in content. Work within the output budget: prefer a compact page, no decorative CSS, embedded fonts or images. When the provider explicitly reports truncation before execution, retry once with a shorter complete file.",
            schema(&["name", "content"]),
        ),
        (
            "read",
            "Read a file written in this revision",
            schema(&["name"]),
        ),
        (
            "read_previous",
            "On revision, read the previous delivery before editing. Keep all unrelated content intact.",
            schema(&[]),
        ),
    ];
    specs
        .into_iter()
        .chain(actions::tools())
        .filter(|(name, _, _)| *name != "read_previous" || has_previous)
        .map(|(name, description, props)| {
            let inner = weak.clone();
            let key = task.id.clone();
            let rev = task.revision;
            pi::tool(
                name,
                description,
                props,
                Arc::new(move |args| {
                    execute(&live(&inner)?, &key, rev, name, &args)
                }),
            )
        })
        .collect()
}

// The work chat supplies its own identity. Re-read the current revision under
// the same store lock as the update so a late report cannot undo an edit.
fn report_progress(
    db: &Store,
    key: &str,
    rev: u64,
    args: &Value,
) -> Outcome<String> {
    let kind = param(args, "kind")?;
    let text = param(args, "text")?.trim();
    if !MILESTONES.contains(&kind)
        || args.as_object().is_none_or(|a| a.len() != 2)
    {
        return Err(
            "expected only kind (plan_set or phase_done) and text".into()
        );
    }
    if text.chars().count() > MILESTONE_MAX_CHARS {
        return Err(format!(
            "progress not sent, limit is {MILESTONE_MAX_CHARS} characters"
        ));
    }
    let mut task = db.task(key)?;
    if task.id != key
        || task.revision != rev
        || task.received != rev
        || task.status != "running"
        || db
            .active
            .get(key)
            .is_none_or(CancellationToken::is_cancelled)
    {
        return Err("this task turn is no longer current".into());
    }
    task.progress = Some(format!("{kind}: {text}"));
    db.save(&task)?;
    Ok(json!({"reported":kind}).to_string())
}

fn execute(
    host: &Arc<Inner>,
    key: &str,
    rev: u64,
    tool: &str,
    args: &Value,
) -> Outcome<String> {
    if tool == "progress_report" {
        let db = host.store()?;
        return report_progress(&db, key, rev, args);
    }
    let t = host.store()?.task(key)?;
    if t.revision != rev || t.status != "running" {
        return Err("this task turn is no longer current".into());
    }
    if tool == "read_previous" {
        let asset = host
            .store()?
            .delivered(&t)?
            .ok_or_else(|| "no prior delivery for this task".to_owned())?;
        return host.document(&asset);
    }
    match tool {
        "write" => {
            let name = param(args, "name")?;
            assets::write(&host.root, key, rev, name, param(args, "content")?)?;
            Ok(json!({"path":name, "next":"The document exists. Use execute_action with action_name core:show_file and json_args.path set to this path. Do not write it again."}).to_string())
        }
        "read" => {
            let name = param(args, "name")?;
            if !assets::exists(&host.root, key, rev, name)? {
                return Ok(json!({"status":"error","error":"File does not exist in this revision. For a prior delivery use read_previous if available. Otherwise use the task brief to create this revision."}).to_string());
            }
            assets::read(&host.root, key, rev, name)
        }
        "list_actions" | "search_actions" | "read_action" => {
            // A rejected lookup has made no change. Let Pi correct the query.
            Ok(actions::discover(tool, args)
                .unwrap_or_else(|error| json!({"status":"error","error":error}))
                .to_string())
        }
        "execute_action" if param(args, "action_name")? == actions::SHOW => {
            let path = param(&args["json_args"], "path")?;
            let asset = if let Some(a) =
                t.staged.iter().find(|a| a.name == path)
            {
                assets::open(&host.root, a)?;
                a.clone()
            } else {
                // Only the known pre-write failure is recoverable. Never
                // retry an uncertain copy, failed seal or lost receipt.
                if !assets::exists(&host.root, key, rev, path)? {
                    return Ok(json!({"status":"error","error":"File does not exist in this revision. Use write first, then show its returned path."}).to_string());
                }
                let a = assets::show(&host.root, key, rev, path)?;
                let db = host.store()?;
                let mut fresh = db.task(key)?;
                if fresh.revision != rev || fresh.status != "running" {
                    return Err("superseded snapshot".into());
                }
                fresh.staged.push(a.clone());
                db.save(&fresh)?;
                drop(db);
                a
            };
            Ok(json!({"status":"ok","data":{"source":asset.name,"asset":asset.id}}).to_string())
        }
        _ => Err("unknown action".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milestone_tool_takes_no_target_and_is_available_without_prior_files() {
        let task = Task::first("first", "Draft", "Draft a note");
        let specs = tools(&Weak::new(), &task, false);
        assert!(
            !specs
                .iter()
                .any(|tool| tool.schema().name == "read_previous")
        );
        let progress = specs
            .iter()
            .find(|tool| tool.schema().name == "progress_report")
            .unwrap();
        let schema =
            serde_json::to_value(&progress.schema().parameters).unwrap();
        assert_eq!(schema["required"], json!(["kind", "text"]));
        assert_eq!(
            schema["properties"]["kind"]["enum"],
            json!(["plan_set", "phase_done"])
        );
        assert_eq!(schema["additionalProperties"], false);
        assert!(WORK.contains("progress_report"));
    }

    #[test]
    fn progress_is_scoped_to_the_live_work_revision_and_never_delivers() {
        let root = tempfile::tempdir().unwrap();
        let mut db = Store::open(root.path()).unwrap();
        let mut task = Task::first("first", "Draft", "Draft a note");
        let other = Task::first("second", "Draft", "Draft a second note");
        db.save(&other).unwrap();
        task.status = "running".into();
        task.received = task.revision;
        let key = task.id.clone();
        db.save(&task).unwrap();
        let plan = json!({"kind":"plan_set","text":"  Outline ready  "});
        assert!(report_progress(&db, &key, 1, &plan).is_err());
        db.active.insert(key.clone(), CancellationToken::new());
        task.status = "stopped".into();
        db.save(&task).unwrap();
        assert!(report_progress(&db, &key, 1, &plan).is_err());
        task.status = "running".into();
        db.save(&task).unwrap();
        assert_eq!(
            report_progress(&db, &key, 1, &plan).unwrap(),
            r#"{"reported":"plan_set"}"#
        );
        let fresh = db.task(&key).unwrap();
        assert_eq!(fresh.progress.as_deref(), Some("plan_set: Outline ready"));
        assert_eq!(fresh.status, "running");
        assert!(fresh.staged.is_empty() && fresh.report.is_none());
        assert!(db.snapshot().unwrap().messages.is_empty());
        assert!(db.task(&other.id).unwrap().progress.is_none());

        task.revision = 2;
        task.received = 2;
        db.save(&task).unwrap();
        let phase = json!({"kind":"phase_done","text":"📄".repeat(300)});
        assert!(report_progress(&db, &key, 1, &phase).is_err());
        for bad in [
            json!({"kind":"failed","text":"blocked"}),
            json!({"kind":"phase_done","text":" "}),
            json!({"kind":"phase_done","text":"📄".repeat(301)}),
            json!({"kind":"phase_done","text":"other","task":other.id}),
        ] {
            assert!(report_progress(&db, &key, 2, &bad).is_err());
        }
        assert!(db.task(&key).unwrap().progress.is_none());
        assert_eq!(
            report_progress(&db, &key, 2, &phase).unwrap(),
            r#"{"reported":"phase_done"}"#
        );
        db.active[&key].cancel();
        assert!(report_progress(&db, &key, 2, &plan).is_err());
        assert_eq!(
            db.task(&key).unwrap().progress,
            Some(format!("phase_done: {}", "📄".repeat(300)))
        );
    }
}
