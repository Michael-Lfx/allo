use super::{
    Inner, Outcome, Task, assets,
    concierge::{param, schema},
    live, pi,
};
use rpi_agent::AgentTool;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

const WORK: &str = "You are the Flowy task assistant. Work on this task only. Read the complete request and apply later changes in order. When revising a delivered document, use read_previous and keep unrelated content intact. Create requested documents as actual local files with write. Use execute_action with name core:show_file and path equal to each file name to share it. Only displayed copies reach the user. Do not claim a missing deliverable or invent facts. Give a short final report in the user's language.";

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
        let (task, model, stream) = {
            let host = live(weak)?;
            let db = host.store()?;
            let mut t = db.task(key)?;
            if signal.is_cancelled() || t.status != "queued" {
                return Ok(());
            }
            *attempted = t.revision;
            t.received = t.revision;
            t.status = "running".into();
            db.save(&t)?;
            drop(db);
            (t, host.model.clone(), host.stream.clone())
        };
        let prompt = task
            .requests
            .iter()
            .map(|r| r.brief.as_str())
            .chain(task.feedback.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("\n\nUpdated request:\n");
        let tools = tools(weak, &task);
        let answer = pi::run(
            model,
            stream,
            WORK.into(),
            prompt,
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
            Ok(text) if !text.trim().is_empty() => {
                current.report = Some(text);
                current.status = "pending_report".into();
                db.save(&current)?;
                host.incoming
                    .send(super::concierge::Turn::Report {
                        task: key.into(),
                        revision: current.revision,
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

fn tools(weak: &Weak<Inner>, task: &Task) -> Vec<Arc<dyn AgentTool>> {
    let specs: &[(&str, &str, &[&str])] = &[
        (
            "write",
            "Create a new local Markdown, HTML or text file. Use a leaf file name.",
            &["name", "content"],
        ),
        ("read", "Read a file written in this revision", &["name"]),
        (
            "read_previous",
            "Read this task's last delivered document as text",
            &[],
        ),
        (
            "execute_action",
            "Use core:show_file to share an immutable copy of a file from this task",
            &["name", "path"],
        ),
    ];
    specs
        .iter()
        .map(|&(name, description, props)| {
            let inner = weak.clone();
            let key = task.id.clone();
            let rev = task.revision;
            pi::tool(
                name,
                description,
                schema(props),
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
    let name = param(args, "name")?;
    match tool {
        "write" => {
            assets::write(&host.root, key, rev, name, param(args, "content")?)?;
            Ok(json!({"path":name}).to_string())
        }
        "read" => assets::read(&host.root, key, rev, name),
        "execute_action" if name == "core:show_file" => {
            let path = param(args, "path")?;
            let asset =
                if let Some(a) = t.staged.iter().find(|a| a.name == path) {
                    assets::open(&host.root, a)?;
                    a.clone()
                } else {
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
            Ok(json!({"file":asset.name,"asset":asset.id}).to_string())
        }
        _ => Err("unknown action".into()),
    }
}
