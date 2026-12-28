//! Explicit synthetic journey through the same account client as the GPUI view.
//! No user files or conversation history. Outputs observations, never a pass flag.
use flowy_pa_client::{
    Client, Update, account_client, desktop_root, gateway::Gateway,
};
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
const DEADLINE: Duration = Duration::from_secs(300);
const QUIET: Duration = Duration::from_millis(300);

// A posted reply can precede the review stream's final turn. Each returned
// event resets the quiet window, including a snapshot with no new file.
fn next_update(
    client: &Client,
    gateway: &Gateway,
    start: Instant,
    terminal: bool,
    pending: usize,
) -> Result<Update, &'static str> {
    let mut quiet: Option<(Instant, usize)> = None;
    while start.elapsed() < DEADLINE {
        if let Some(event) = client.poll() {
            return Ok(event);
        }
        if terminal && pending == 0 {
            if !gateway.wait_for_idle(Duration::ZERO) {
                quiet = None;
            }
            let wait = Duration::from_millis(100)
                .min(DEADLINE.saturating_sub(start.elapsed()));
            if gateway.wait_for_idle(wait) {
                let count = gateway.requests();
                if quiet.is_none_or(|(_, previous)| previous != count) {
                    quiet = Some((Instant::now(), count));
                }
            } else {
                quiet = None;
            }
            if let Some((since, count)) = quiet
                && since.elapsed() >= QUIET
                && gateway.wait_for_idle(Duration::ZERO)
                && gateway.requests() == count
                && start.elapsed() < DEADLINE
            {
                return client.poll().ok_or("quiet");
            }
        }
        thread::sleep(
            Duration::from_millis(30)
                .min(DEADLINE.saturating_sub(start.elapsed())),
        );
    }
    Err(if !terminal {
        "no_terminal"
    } else if pending != 0 {
        "pending_files"
    } else if !gateway.wait_for_idle(Duration::ZERO) {
        "stream_timeout"
    } else {
        "quiet_timeout"
    })
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or("explicit synthetic journey required")?;
    let (inputs, ceiling): (&[&str], usize) = match mode.as_str() {
        "--one" => (&[A], 12),
        "--pair" => (&[A, B, Q, P], 27),
        "--reverse" => (&[B, A, Q], 24),
        "--amend" => (&[A, B, Q, EDIT], 30),
        "--staged-amend" | "--reverse-amend" => (&[B, A, Q, EDIT], 30),
        _ => return Err("unknown journey".into()),
    };
    let limit = match (args.next(), args.next()) {
        (None, None) => ceiling,
        (Some(raw), None) if raw.bytes().all(|b| b.is_ascii_digit()) => raw
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=ceiling).contains(n))
            .ok_or("invalid request limit")?,
        _ => return Err("expected one optional numeric request limit".into()),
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
    let mut requested = HashSet::new();
    let mut opened = 0;
    let mut pending = 0;
    let mut terminal = false;
    println!("{}", json!({"root":root,"limit":limit}));
    for prompt in inputs.iter().take(2) {
        if !client.submit((*prompt).into()) {
            return Err("offline".into());
        }
        sent += 1;
    }
    let exit = loop {
        let event =
            match next_update(&client, &gateway, start, terminal, pending) {
                Ok(event) => event,
                Err(reason) => break reason,
            };
        let ms = start.elapsed().as_millis();
        match event {
            Update::Closed
            | Update::FileError(_)
            | Update::Submitted(Err(_)) => {
                println!("{}", json!({"ms":ms,"client_error":true}));
                break "client_error";
            }
            Update::Submitted(Ok(id)) => {
                println!("{}", json!({"ms":ms,"accepted":id}));
            }
            Update::File {
                parent,
                asset,
                title,
                text,
            } => {
                println!(
                    "{}",
                    json!({"ms":ms,"parent":parent,"asset":asset,"title":title,"preview":text})
                );
                pending -= 1;
                opened += 1;
            }
            Update::Snapshot(s) => {
                println!(
                    "{}",
                    json!({"ms":ms,"requests":gateway.requests(),"view":s})
                );
                for msg in &s.messages {
                    if let Some(parent) = &msg.reply_to {
                        for file in &msg.assets {
                            if requested.insert(file.id.clone()) {
                                if client.open(parent.clone(), file.id.clone())
                                {
                                    pending += 1;
                                } else {
                                    println!(
                                        "{}",
                                        json!({"ms":ms,"open_rejected":file.id})
                                    );
                                }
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
                if mode == "--staged-amend"
                    && sent == 3
                    && s.tasks.iter().any(|t| {
                        t.revision == 1
                            && t.staged.len() == 1
                            && matches!(
                                t.status.as_str(),
                                "running" | "pending_report"
                            )
                            && s.messages
                                .iter()
                                .any(|m| m.id == t.source && m.text == B)
                    })
                {
                    if !client.submit(EDIT.into()) {
                        return Err("offline".into());
                    }
                    sent += 1;
                    terminal = false;
                    continue;
                }
                if sent == 2 && both {
                    terminal = false;
                    let end = if mode == "--staged-amend" {
                        3
                    } else {
                        inputs.len()
                    };
                    for prompt in &inputs[2..end] {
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
    };
    let streams_idle = gateway.wait_for_idle(Duration::ZERO);
    let observed_ms = start.elapsed().as_millis();
    drop(client);
    rt.shutdown_timeout(Duration::from_secs(3));
    let turns = gateway.turn_ids();
    println!(
        "{}",
        json!({"terminal":terminal,"sent":sent,"opened":opened,"requested":requested.len(),
            "pending":pending,"turns":turns,"exit":exit,
            "streams_idle":streams_idle,"observed_ms":observed_ms})
    );
    thread::sleep(Duration::from_secs(3));
    let usage = gateway.usage()?;
    println!("{usage}");
    if usage["requests"] != turns.len()
        || !usage["turns"].as_array().is_some_and(|rows| {
            rows.iter()
                .map(|row| row["turn_id"].as_str())
                .eq(turns.iter().map(|id| Some(id.as_str())))
        })
        || gateway.turn_ids() != turns
    {
        return Err("observed turn IDs differ from usage".into());
    }
    if usage["reconciled"] != true {
        return Err(
            "missing or inconsistent usage receipt; stop before the next run"
                .into(),
        );
    }
    if exit != "quiet" || !streams_idle || opened != requested.len() {
        return Err("incomplete observation or file preview".into());
    }
    Ok(())
}
