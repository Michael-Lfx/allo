//! Four ordinary Main messages on a fresh test workspace. Do not log text.
use super::*;
use jiff::{Timestamp, civil::Date};

fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}

const STEPS: [(&str, &str, &str, &str); 4] = [
    ("create", "明天上午九点提醒我报销。", "1", "09:00"),
    (
        "list",
        "只查询一下报销提醒的时间，别新增也别修改。",
        "1",
        "09:00",
    ),
    ("edit", "把刚才的报销提醒改到明天上午九点半。", "2", "09:30"),
    ("cancel", "取消刚才那条报销提醒。", "3", "09:30"),
];

pub(super) async fn plans(w: &Window) -> Check<Vec<Value>> {
    let result = data(
        w.ipc
            .pa_schedules_get(req(
                &w.epoch,
                json!({"cursor":null,"planId":null}),
            ))
            .await,
    )?;
    if !result["nextCursor"].is_null() {
        return Err("additional plans");
    }
    result["items"].as_array().cloned().ok_or("missing plans")
}

fn actions_match(w: &Window, input: &str, op: &str) -> Check<bool> {
    let expected: &[&str] = match op {
        "create" => &["defer", "say"],
        "list" => &["search_routine", "say"],
        "edit" => &["search_routine", "update_routine", "say"],
        "cancel" => &["search_routine", "delete_routine", "say"],
        _ => return Err("unknown reminder operation"),
    };
    let channel = format!("chat/{input}");
    let guard = w.gateway.0.turns.lock().map_err(|_| "missing turns")?;
    let mut tools = vec![];
    for row in guard
        .recent
        .iter()
        .filter(|t| t.reservation.as_ref() == Some(&channel))
    {
        let result = row.outcome.as_ref().ok_or("missing outcome")?;
        if result["lane"] != "main" {
            return Ok(false);
        }
        for tool in result["tools"].as_array().ok_or("missing tools")? {
            tools.push(tool.as_str().ok_or("missing tool name")?);
        }
    }
    Ok(tools == expected)
}

async fn run(
    w: &Window,
    keys: &mut Vec<String>,
    day: Date,
    zone: &str,
    checks: &mut Value,
) -> Check<()> {
    if !plans(w).await?.is_empty() || !w.snapshot()?.tasks.is_empty() {
        return Err("nonempty test workspace");
    }
    for (op, prompt, rev, time) in STEPS {
        let input = id();
        keys.push(input.clone());
        w.submit(&input, prompt, &[]).await?;
        if keys.len() == STEPS.len() {
            checks["accepted"] = json!(true);
        }
        let view = w.wait(180, |v| documents::terminal(v, &input)).await?;
        let done = view
            .messages
            .iter()
            .any(|m| m.id == input && m.status == "done");
        let spoken = view.messages.iter().any(|m| {
            m.reply_to.as_deref() == Some(&input)
                && !m.text.trim().is_empty()
                && m.origin == "main"
        });
        if !done || !spoken || !view.tasks.is_empty() {
            return Err("missing direct Main reply");
        }
        let actual_actions = actions_match(w, &input, op)?;
        if keys.len() == STEPS.len() {
            checks["terminal"] = json!(true);
            checks["no_work"] = json!(true);
        }
        let before = w.gateway.requests();
        let readback = plans(w).await?;
        let [row] = readback.as_slice() else {
            return Err("expected one saved reminder");
        };
        let item = &row["plan"];
        let mode = if op == "cancel" {
            "cancelled"
        } else {
            "active"
        };
        let clock = time
            .parse::<jiff::civil::Time>()
            .map_err(|_| "invalid test time")?;
        let target = jiff::tz::TimeZone::get(zone)
            .and_then(|tz| tz.to_timestamp(day.to_datetime(clock)))
            .map_err(|_| "cannot resolve test time")?;
        let next = if op == "cancel" {
            row["phase"] == "inactive" && row["nextAt"].is_null()
        } else {
            row["phase"] == "next"
                && row["nextAt"]
                    .as_str()
                    .and_then(|s| s.parse::<Timestamp>().ok())
                    == Some(target)
        };
        let day_ok = item["startDate"] == day.to_string();
        let zone_ok = item["timeZone"] == zone;
        let text_ok = item["text"].as_str().is_some_and(|s| s.contains("报销"));
        let same = plans(w).await? == readback;
        let delta = w.gateway.requests() - before;
        println!(
            "live_reminder {}",
            json!({"op":op,"input":input,"plan":item["planId"],
            "revision":row["revision"],"mode":item["mode"],"time":item["time"],
            "records":readback.len(),"day_matches":day_ok,"zone_matches":zone_ok,
            "note_matches":text_ok,"next_matches":next,"read_delta":delta,
            "expected_actions":actual_actions})
        );
        if item["planId"] != keys[0]
            || item["kind"] != "once"
            || item["time"] != time
            || row["revision"] != rev
            || item["mode"] != mode
            || !day_ok
            || !zone_ok
            || !text_ok
            || !actual_actions
            || !next
            || !same
            || delta != 0
        {
            return Err("unexpected schedule or read effect");
        }
        checks[match op {
            "create" => "created",
            "list" => "listed",
            "edit" => "rescheduled",
            _ => "cancelled",
        }] = json!(true);
    }
    checks["readback"] = json!(true);
    Ok(())
}

pub(super) async fn verify() -> Check<()> {
    let zone =
        jiff::tz::TimeZone::try_system().map_err(|_| "no local time zone")?;
    let name = zone.iana_name().ok_or("named local time zone required")?;
    let day = zone
        .to_datetime(Timestamp::now())
        .date()
        .tomorrow()
        .map_err(|_| "no next date")?;
    let w = Window::start("reminder", 48).await?;
    let mut keys = vec![];
    let mut checks = json!({"accepted":false,"terminal":false,"created":false,"listed":false,
        "rescheduled":false,"cancelled":false,"readback":false,"no_work":false});
    let result = run(&w, &mut keys, day, name, &mut checks).await;
    let ok = result.is_ok();
    println!(
        "live_scenario {}",
        json!({"scenario":"reminder","ok":ok,"checks":checks})
    );
    w.settle(&keys).await?;
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn narrowing_to_say_must_not_turn_main_into_a_review() {
    use crate::gateway::routing_tests::{read_payload, routed_loopback};
    use rpi_ai::{
        AssistantMessageEvent, Context, Message, SimpleStreamOptions, Tool,
        UserMessage,
    };
    use std::io::Write;
    for (session, lane) in [("report/task/1", "review"), ("chat/user", "main")]
    {
        let (_root, listener, gateway) = routed_loopback();
        let server = tokio::task::spawn_blocking(move || {
            let until = std::time::Instant::now() + Duration::from_secs(7);
            let mut socket = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < until =>
                    {
                        std::thread::sleep(Duration::from_millis(4))
                    }
                    Err(e) => panic!("loopback failed {e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            let (id, _) = read_payload(&socket);
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            id
        });
        let mut context = Context::new(vec![Message::User(UserMessage::new(
            "test".to_owned(),
            0,
        ))]);
        context.tools.push(Tool {
            name: "say".into(),
            description: String::new(),
            parameters: json!({"type":"object"}).into(),
            constrained_sampling: None,
        });
        let mut events = (gateway.stream())(
            &gateway.model(),
            &context,
            &SimpleStreamOptions {
                session_id: Some(session.into()),
                ..Default::default()
            },
        );
        while let Some(e) = events.next().await {
            if let AssistantMessageEvent::Error { .. } = e {
                panic!("unexpected failure")
            }
        }
        let id = server.await.unwrap();
        let turns = gateway.0.turns.lock().unwrap();
        let turn = turns.recent.iter().find(|t| t.id == id).unwrap();
        assert_eq!(turn.reservation.as_deref(), Some(session));
        assert_eq!(turn.outcome.as_ref().unwrap()["lane"], lane, "{session}");
    }
}
