//! Observe Main's actual Pi tools and read the saved result through public IPC.
use super::super::catalog;
use super::*;

mod guards;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn main_configures_both_brief_slots_once_and_reports_saved_local_times() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("slots");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, _| {
        let call = match c.messages.last() {
            Some(Message::ToolResult(r))
                if r.tool_name == "brief_configure" =>
            {
                tx.send(
                    serde_json::from_str::<Value>(&Content::text_only(
                        &r.content, "",
                    ))
                    .unwrap_or(Value::Null),
                )
                .unwrap();
                Content::tool_call(
                    "ack",
                    "say",
                    json!({"text":"已调整简报时段。","kind":"acknowledgement"}),
                )
            }
            Some(Message::ToolResult(_)) => Content::text("done"),
            _ => {
                let names =
                    c.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>();
                tx.send(json!(names)).unwrap();
                if names.contains(&"brief_configure") {
                    Content::tool_call(
                        "times",
                        "brief_configure",
                        json!({"enabled":true,"times":["17:15","08:25"]}),
                    )
                } else {
                    Content::text("done")
                }
            }
        };
        crate::fixture::reply(m, call, None)
    });
    let active = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            crate::due::set_enabled(&h, false)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("binding failed"));
    let msg = input("请开启每天早上 08:25 和下午 17:15 的简报。");
    submit(&pa, &epoch, &account, &msg).await;
    let get = async |rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>| {
        tokio::time::timeout(Duration::from_secs(8), rx.recv())
            .await
            .unwrap()
            .unwrap()
    };
    let tools = get(&mut rx).await;
    assert!(
        tools
            .as_array()
            .unwrap()
            .contains(&json!("brief_configure")),
        "missing brief_configure on private Main"
    );
    assert!(!tools.as_array().unwrap().contains(&json!("brief_publish")));
    let receipt = get(&mut rx).await;
    assert_eq!(receipt["enabled"], true);
    assert_eq!(receipt["times"], json!(["08:25", "17:15"]));
    assert_eq!(
        settled(&active.harness, msg["inputId"].as_str().unwrap()).await,
        "done"
    );
    data(pa.pa_input_submit(request(&epoch, msg)).await.unwrap());
    let page = data(
        pa.pa_schedules_get(request(
            &epoch,
            json!({"planId":null,"cursor":null}),
        ))
        .await
        .unwrap(),
    );
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for row in items {
        assert_eq!(row["plan"]["kind"], "dailyBrief");
        assert_eq!(row["plan"]["mode"], "active");
        assert_eq!(row["revision"], "1");
        assert!(
            receipt["times"]
                .as_array()
                .unwrap()
                .contains(&row["plan"]["time"])
        );
        assert!(row["nextAt"].is_string());
    }
    assert_eq!(active.gateway.requests(), 0);
}
mod replay;

async fn submit(
    pa: &PaIpc,
    epoch: &Value,
    account: &TcpListener,
    message: &Value,
) {
    let ready = async {
        catalog::catalog_reply(
            account_request(account).await.unwrap(),
            Some(1),
        );
    };
    let (accepted, ()) = tokio::join!(
        pa.pa_input_submit(request(epoch, message.clone())),
        ready
    );
    data(accepted.unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn main_accepts_a_fixed_reminder_when_morning_brief_is_disabled() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("local");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, _| {
        let answer = match c.messages.last() {
            Some(Message::ToolResult(r)) => {
                let _ = tx.send(json!({"tool":r.tool_name, "error":r.is_error,
                    "result":Content::text_only(&r.content,"")}));
                if r.tool_name == "defer" {
                    Content::tool_call(
                        "reply",
                        "say",
                        json!({"text":"已安排报销提醒。","kind":"acknowledgement"}),
                    )
                } else {
                    Content::text("done")
                }
            }
            _ => {
                let tools =
                    c.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>();
                let _ = tx.send(json!({"tools":tools}));
                if tools.contains(&"defer") {
                    Content::tool_call(
                        "fixed",
                        "defer",
                        json!({
                            "note":"提醒我报销","at":"2100-03-01T09:00","time_zone":"Asia/Shanghai"
                        }),
                    )
                } else {
                    Content::text("done")
                }
            }
        };
        crate::fixture::reply(m, answer, None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            crate::due::set_enabled(&h, false)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("binding failed"));
    let message = input("请在北京时间 2100 年 3 月 1 日早上 9 点提醒我报销。");
    submit(&pa, &epoch, &account, &message).await;
    let tools = tokio::time::timeout(Duration::from_secs(8), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == "defer"),
        "absent on Main {tools}"
    );
    let action = tokio::time::timeout(Duration::from_secs(8), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(action["tool"], "defer", "{action}");
    assert_eq!(action["error"], false, "{action}");
    let query = json!({"planId":message["inputId"],"cursor":null});
    let page = data(pa.pa_schedules_get(request(&epoch, query)).await.unwrap());
    let row = &page["items"][0];
    assert_eq!(row["revision"], "1", "{row}");
    assert_eq!(row["plan"]["text"], "提醒我报销");
    assert_eq!(row["plan"]["kind"], "once");
    assert_eq!(row["plan"]["timeZone"], "Asia/Shanghai");
    assert_eq!(row["nextAt"], "2100-03-01T01:00:00Z");
    use crate::due::schedule;
    use crate::workspace::calendar::ActiveWork;
    let h = &running.harness;
    let id = message["inputId"].as_str().unwrap().to_owned();
    assert_eq!(settled(h, &id).await, "done");
    assert_eq!(rx.try_recv().unwrap()["tool"], "say");
    let before = h.snapshot().unwrap();
    assert!(before.tasks.is_empty());
    // A lost submission reply is reconciled on the original key.
    data(pa.pa_input_submit(request(&epoch, message)).await.unwrap());
    pa.window_closed();
    let work = ActiveWork {
        gate: &pa.gate,
        running: &running,
    };
    let at = "2100-03-01T01:00:00Z".parse().unwrap();
    for n in 0..2 {
        let saved = schedule::load(h, &id).unwrap();
        let result =
            schedule::check(h, &work, &pa.gate.workspace, &saved, at, at)
                .await
                .unwrap();
        if n == 0 {
            assert!(matches!(
                result,
                schedule::Check::Recorded(schedule::Effect::Delivered { .. })
            ));
        } else {
            assert_eq!(result, schedule::Check::Idle);
        }
    }
    let view = h.snapshot().unwrap();
    let sent = view
        .messages
        .iter()
        .filter(|m| m.origin == "notice")
        .collect::<Vec<_>>();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].text, "提醒我报销");
    assert!(view.tasks.is_empty());
    assert!(rx.try_recv().is_err());
    assert_eq!(running.gateway.requests(), 0);
}

async fn settled(h: &Harness, id: &str) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(message) =
                h.snapshot().unwrap().messages.into_iter().find(|m| {
                    m.id == id
                        && matches!(m.status.as_str(), "done" | "interrupted")
                })
            {
                return message.status;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Main did not settle")
}

async fn change(target: &'static str, prompt: &str, expected: &str) {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("local");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, _| {
        let decision = match c.messages.last() {
            Some(Message::ToolResult(tool)) => {
                let result = serde_json::from_str::<Value>(
                    &Content::text_only(&tool.content, ""),
                )
                .unwrap_or_default();
                let _ = tx.send(json!({"name":tool.tool_name,"result":result,"error":tool.is_error}));
                match tool.tool_name.as_str() {
                    "search_routine" if target != "search_routine" => {
                        let row = &result["items"][0];
                        let mut args = json!({"plan_id": row["plan"]["planId"], "expected_revision":row["revision"]});
                        if target == "update_routine" {
                            args["at"] = json!("2100-03-02T09:30");
                        }
                        Content::tool_call("change", target, args)
                    }
                    "say" => Content::text("done"),
                    _ => Content::tool_call(
                        "reply",
                        "say",
                        json!({"text":"已核对报销提醒。"}),
                    ),
                }
            }
            _ => {
                let names =
                    c.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>();
                let _ = tx.send(json!({"tools":names}));
                if names.contains(&target) {
                    Content::tool_call(
                        "lookup",
                        "search_routine",
                        json!({"query":"报销"}),
                    )
                } else {
                    Content::text("done")
                }
            }
        };
        crate::fixture::reply(m, decision, None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("binding failed"));
    let plan = key();
    let seed = json!({"planId":plan,"kind":"once","text":"到财务部报销","mode":"active",
        "startDate":"2100-03-01","time":"09:00","timeZone":"Asia/Shanghai",
        "graceSeconds":"42","notify":true});
    data(
        pa.pa_schedule_save(request(
            &epoch,
            json!({"plan":seed,"expectedRevision":"0"}),
        ))
        .await
        .unwrap(),
    );
    let message = input(prompt);
    submit(&pa, &epoch, &account, &message).await;
    let outcome =
        settled(&running.harness, message["inputId"].as_str().unwrap()).await;
    let available = rx.try_recv().unwrap();
    assert!(
        available["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == target),
        "missing {target} on Main {available}"
    );
    assert_eq!(outcome, "done");
    let search = rx.try_recv().unwrap();
    assert_eq!(search["name"], "search_routine");
    assert_eq!(search["result"]["items"][0]["plan"], seed, "{search}");
    if target != "search_routine" {
        let changed = rx.try_recv().unwrap();
        assert_eq!(changed["name"], target);
        assert_eq!(changed["result"]["applied"], true, "{changed}");
    }
    assert_eq!(rx.try_recv().unwrap()["name"], "say");
    data(pa.pa_input_submit(request(&epoch, message)).await.unwrap());
    let page = data(
        pa.pa_schedules_get(request(
            &epoch,
            json!({"planId":null,"cursor":null}),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let row = &page["items"][0];
    assert_eq!(row["revision"], expected);
    let mut after = seed;
    match target {
        "update_routine" => {
            after["startDate"] = json!("2100-03-02");
            after["time"] = json!("09:30");
            assert_eq!(row["nextAt"], "2100-03-02T01:30:00Z");
        }
        "delete_routine" => {
            after["mode"] = json!("cancelled");
            assert_eq!(row["phase"], "inactive");
            assert!(row["nextAt"].is_null());
        }
        _ => {}
    }
    assert_eq!(row["plan"], after);
    assert!(running.harness.snapshot().unwrap().tasks.is_empty());
    assert!(rx.try_recv().is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn search_from_main_reads_without_changing_the_original() {
    change("search_routine", "帮我查一下报销的提醒，不要改动。", "1").await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn reschedule_from_main_preserves_zone_alert_and_operation() {
    change(
        "update_routine",
        "把报销提醒改到 2100 年 3 月 2 日九点半。",
        "2",
    )
    .await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancel_from_main_keeps_the_retired_plan() {
    change("delete_routine", "取消报销的提醒。", "2").await
}
