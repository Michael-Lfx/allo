use super::{
    Inner, Outcome, Task, actions, assets,
    concierge::{param, schema},
    live, pi,
};
use rpi_agent::AgentTool;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

const WORK: &str = include_str!("prompts/work.md");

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
        let prompt = task
            .requests
            .iter()
            .map(|r| r.brief.as_str())
            .chain(task.feedback.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("\n\nUpdated request:\n");
        let tools = tools(weak, &task, has_previous);
        let answer = pi::run(
            model,
            stream,
            WORK.into(),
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
                if current.pending_input.is_some() {
                    current.status = "interrupted".into();
                    db.save(&current)?;
                    db.active.remove(key);
                    return Ok(());
                }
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
    let specs = [
        (
            "write",
            "Create a local Markdown, HTML or text file. Use a plain filename ending in .md, .html or .txt without directories, and the entire document in content.",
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

fn execute(
    host: &Arc<Inner>,
    key: &str,
    rev: u64,
    tool: &str,
    args: &Value,
) -> Outcome<String> {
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
        "read" => assets::read(&host.root, key, rev, param(args, "name")?),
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
