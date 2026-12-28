//! Explicit synthetic journey through the same account client as the GPUI view.
//! No user files or conversation history. Outputs observations, never a pass flag.
use flowy_pa_client::{Update, account_client, desktop_root, gateway::Gateway};
use serde_json::json;
use std::{
    collections::HashSet,
    thread,
    time::{Duration, Instant},
};

const A: &str = "帮我调研 SQLite FTS5 全文检索的使用方式、优缺点和适用场景，整理成一份 Markdown 文档，附官方资料链接，完成后发给我。";
const B: &str = "另外，帮我整理一份深圳三日游的 HTML 攻略，包含景点、美食和每日行程。这是另一项独立任务。";
const Q: &str = "SQLite 是什么？简单用两句话回答我。";
const P: &str = "刚才两个任务分别进展如何？";
const EDIT: &str = "只改深圳攻略，第三天改吃盐田海鲜粥，其余安排不变。";

fn main() -> Result<(), String> {
    let mode = std::env::args()
        .nth(1)
        .ok_or("explicit synthetic journey required")?;
    let (inputs, limit): (&[&str], usize) = match mode.as_str() {
        "--one" => (&[A], 12),
        "--pair" => (&[A, B, Q, P], 27),
        "--reverse" => (&[B, A, Q], 24),
        "--amend" => (&[A, B, Q, EDIT], 30),
        _ => return Err("unknown journey".into()),
    };
    let root = tempfile::Builder::new()
        .prefix("synthetic-pa-")
        .tempdir()
        .map_err(|_| "temp unavailable")?
        .keep();
    let gateway = Gateway::connect(&desktop_root()?, limit)?;
    let rt =
        tokio::runtime::Runtime::new().map_err(|_| "runtime unavailable")?;
    let client = account_client(gateway.clone(), &root, rt.handle().clone())?;
    let start = Instant::now();
    let mut sent = 0;
    let mut opened = HashSet::new();
    let mut pending = 0;
    let mut terminal = false;
    println!("{}", json!({"root":root,"limit":limit}));
    for prompt in inputs.iter().take(2) {
        if !client.submit((*prompt).into()) {
            return Err("offline".into());
        }
        sent += 1;
    }
    while start.elapsed() < Duration::from_secs(300) {
        let Some(event) = client.poll() else {
            thread::sleep(Duration::from_millis(30));
            continue;
        };
        let ms = start.elapsed().as_millis();
        match event {
            Update::Closed
            | Update::FileError(_)
            | Update::Submitted(Err(_)) => {
                println!("{}", json!({"ms":ms,"client_error":true}));
                break;
            }
            Update::Submitted(Ok(id)) => {
                println!("{}", json!({"ms":ms,"accepted":id}));
            }
            Update::File { title, text } => {
                println!("{}", json!({"ms":ms,"title":title,"preview":text}));
                pending -= 1;
            }
            Update::Snapshot(s) => {
                println!(
                    "{}",
                    json!({"ms":ms,"requests":gateway.requests(),"view":s})
                );
                for msg in &s.messages {
                    if let Some(parent) = &msg.reply_to {
                        for file in &msg.assets {
                            if opened.insert(file.id.clone())
                                && client.open(parent.clone(), file.id.clone())
                            {
                                pending += 1;
                            }
                        }
                    }
                }
                let idle = s
                    .messages
                    .iter()
                    .filter(|m| {
                        m.reply_to.is_none()
                            && !matches!(
                                m.status.as_str(),
                                "queued" | "running"
                            )
                    })
                    .count()
                    == sent;
                let both = s.tasks.len() == 2
                    && s.tasks.iter().all(|t| t.status == "running");
                if sent == 2 && both {
                    for prompt in &inputs[2..] {
                        if client.submit((*prompt).into()) {
                            sent += 1;
                        }
                    }
                    continue;
                }
                terminal = idle
                    && !s.tasks.iter().any(|t| {
                        matches!(
                            t.status.as_str(),
                            "queued" | "running" | "pending_report"
                        )
                    });
            }
        }
        if terminal && pending == 0 {
            break;
        }
    }
    println!(
        "{}",
        json!({"terminal":terminal,"sent":sent,"opened":opened.len(),"pending":pending,"turns":gateway.turn_ids()})
    );
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(3));
    thread::sleep(Duration::from_secs(3));
    println!("{}", gateway.usage()?);
    Ok(())
}
