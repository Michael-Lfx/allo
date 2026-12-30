//! Hold independent Work requests across turns while a real IPC client
//! reconnects and asks Main for progress.
use super::*;
use rpi_agent::stream_fn;
use rpi_ai::{Content, Message, UserContent};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

const FIVE: &str = "请分别为五组写计划。另外，闰年二月有几天？";
const NEXT: &str = "现在另行交办第五组的计划。";
const PROGRESS: &str = "闰年二月有几天？第五组进展如何？";
const LEAP: &str = "闰年二月有 29 天。";

#[derive(Default)]
struct Load {
    starts: [AtomicUsize; 5],
    holds: [Arc<tokio::sync::Notify>; 5],
    live: Mutex<Vec<(usize, CancellationToken)>>,
    peak: AtomicUsize,
}

impl Load {
    fn count(&self, n: usize) -> usize {
        self.starts[n].load(Ordering::SeqCst)
    }

    fn worker(
        &self,
        index: usize,
        signal: CancellationToken,
    ) -> Arc<tokio::sync::Notify> {
        let mut live = self.live.lock().unwrap();
        live.retain(|(_, token)| !token.is_cancelled());
        assert!(!live.iter().any(|(n, _)| *n == index));
        live.push((index, signal));
        self.peak.fetch_max(live.len(), Ordering::SeqCst);
        self.starts[index].fetch_add(1, Ordering::SeqCst);
        self.holds[index].clone()
    }

    fn stream(self: &Arc<Self>) -> rpi_agent::StreamFn {
        let load = self.clone();
        stream_fn(move |model, ctx, options| {
            let Some(Message::User(first)) = ctx.messages.first() else {
                panic!("missing input")
            };
            let UserContent::Text(text) = &first.content else {
                panic!("unexpected attachment")
            };
            if ctx.tools.iter().any(|t| t.name == "write") {
                let n = text.lines().next().unwrap().parse::<usize>().unwrap();
                return crate::fixture::reply(
                    model,
                    Content::text("done"),
                    Some(load.worker(n, options.signal.clone())),
                );
            }
            let results: Vec<_> = ctx
                .messages
                .iter()
                .filter_map(|m| {
                    if let Message::ToolResult(r) = m {
                        Some(r)
                    } else {
                        None
                    }
                })
                .collect();
            let start = |i: usize| {
                Content::tool_call(
                    format!("start-{i}"),
                    "chat_start",
                    json!({"title":"计划","brief":i.to_string()}),
                )
            };
            let step = match (text.as_str(), results.len()) {
                (FIVE, n) if n < 5 => start(n),
                (FIVE, 5) => {
                    let receipt: Value = serde_json::from_str(
                        &Content::text_only(&results[4].content, ""),
                    )
                    .unwrap();
                    assert_eq!(receipt["error"], "task_limit");
                    Content::tool_call(
                        "independent",
                        "say",
                        json!({"text":LEAP,"kind":"answer"}),
                    )
                }
                (NEXT, 0) => start(4),
                (PROGRESS, 0) => {
                    Content::tool_call("check", "chat_list", json!({}))
                }
                (PROGRESS, 1) => {
                    let rows: Vec<Value> = serde_json::from_str(
                        &Content::text_only(&results[0].content, ""),
                    )
                    .unwrap();
                    let [_, _, _, _, last] = rows.as_slice() else {
                        panic!("expected five tasks")
                    };
                    let state = last["status"].as_str().unwrap();
                    let received = last["received"].as_u64().unwrap();
                    Content::tool_call(
                        "progress",
                        "say",
                        json!({"kind":"answer","text":format!("{LEAP}第五组 {state}，实收 {received}。")}),
                    )
                }
                _ => Content::text("done"),
            };
            crate::fixture::reply(model, step, None)
        })
    }
}

async fn messages(
    pa: &PaIpc,
    epoch: &Value,
    source: &Value,
    count: usize,
) -> Value {
    let until = Instant::now() + Duration::from_secs(12);
    loop {
        let page = pa
            .pa_messages_get(request(
                epoch,
                json!({"taskId":null,"cursor":null}),
            ))
            .await
            .unwrap();
        let rows = data(page.clone());
        let replies: Vec<_> = rows["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["replyTo"] == *source)
            .collect();
        if replies.len() >= count {
            assert_eq!(replies.len(), count);
            return page;
        }
        assert!(Instant::now() < until, "missing main replies: {rows}");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn independent_turns_keep_running_across_windows_and_main_questions() {
    let (root, _listener, gateway, _) = local_gateway();
    let path = root.path().join("capacity");
    let (pa, account) = sources::test_pa(&path);
    let first = confirm(&pa, &account).await;
    let (model, _) = crate::fixture::sample();
    let load = Arc::new(Load::default());
    let h = Harness::open(&path, OWNER, model, load.stream()).unwrap();
    assert!(
        pa.gate
            .install(first.as_str().unwrap(), || Running::bind(
                gateway.clone(),
                h
            ))
            .is_ok()
    );
    let original = input(FIVE);
    let source = data(
        pa.pa_input_submit(request(&first, original.clone()))
            .await
            .unwrap(),
    )["messageId"]
        .clone();
    let limited = messages(&pa, &first, &source, 2).await;
    let rows = limited["data"]["items"].as_array().unwrap();
    assert_eq!(rows.iter().filter(|m| m["text"] == LEAP).count(), 1);
    assert_eq!(
        rows.iter()
            .filter(|m| m["text"].as_str().unwrap().contains("第五项未创建"))
            .count(),
        1
    );
    emit_scenario("CC01-limit", "pa_messages_get", &limited);
    let recorded =
        data(pa.pa_input_submit(request(&first, original)).await.unwrap());
    assert_eq!(recorded["links"].as_array().unwrap().len(), 4);
    let initial = snapshot(&pa, &first, |s| {
        s["tasks"].as_array().is_some_and(|v| {
            v.len() == 4
                && v.iter()
                    .all(|t| t["state"] == "running" && t["received"] == "1")
        }) && (0..4).all(|n| load.count(n) == 1)
    })
    .await;
    emit_scenario("CC01-full", "pa_snapshot_get", &initial);

    let next = input(NEXT);
    let submitted = Instant::now();
    let accepted = data(
        pa.pa_input_submit(request(&first, next.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(accepted["intake"], "accepted");
    let source = &accepted["messageId"];
    let running = snapshot(&pa, &first, |s| {
        task(s, source)["state"] == "running" && load.count(4) == 1
    })
    .await;
    let latency = submitted.elapsed();
    let fifth = task(&running["data"], source);
    assert_eq!(fifth["received"], "1");
    assert!(
        running["data"]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["state"] == "running" && t["received"] == "1")
    );
    emit_scenario("CC02-next", "pa_snapshot_get", &running);
    pa.window_closed();
    let epoch = confirm(&pa, &account).await;
    assert_ne!(epoch, first);
    let _events = pa.subscribe();
    let get =
        |epoch: &Value| request(epoch, json!({"inputId":next["inputId"]}));
    let stale = pa.pa_input_get(get(&first)).await.unwrap();
    assert_eq!(stale["error"]["code"], "STALE_EPOCH");
    let again =
        snapshot(&pa, &epoch, |s| task(s, source)["state"] == "running").await;
    assert_eq!(task(&again["data"], source), fifth);
    emit_scenario("CC02-remounted", "pa_snapshot_get", &again);
    let lookup = pa.pa_input_get(get(&epoch)).await.unwrap();
    assert_eq!(lookup["data"]["messageId"], *source);
    assert_eq!(lookup["data"]["links"][0]["taskId"], fifth["taskId"]);
    assert_eq!(lookup["data"]["links"][0]["received"], "1");
    emit_scenario("CC02-receipt", "pa_input_get", &lookup);

    let start = Instant::now();
    let question = data(
        pa.pa_input_submit(request(&epoch, input(PROGRESS)))
            .await
            .unwrap(),
    );
    let progress = messages(&pa, &epoch, &question["messageId"], 1).await;
    let elapsed = start.elapsed();
    assert!(
        progress["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["replyTo"] == question["messageId"]
                && r["text"] == "闰年二月有 29 天。第五组 running，实收 1。")
    );
    emit_scenario("CC02-progress", "pa_messages_get", &progress);
    assert!((0..5).all(|i| load.count(i) == 1));
    let released = &initial["data"]["tasks"][1]["taskId"];
    load.holds[1].notify_one();
    let after =
        snapshot(&pa, &epoch, |s| {
            task(s, source)["received"] == "1"
                && s["tasks"].as_array().unwrap().iter().any(|t| {
                    t["taskId"] == *released && t["state"] != "running"
                })
        })
        .await;
    assert_eq!(task(&after["data"], source)["taskId"], fifth["taskId"]);
    assert_eq!(task(&after["data"], source)["state"], "running");
    emit_scenario("CC02-after", "pa_snapshot_get", &after);
    let replay = data(pa.pa_input_submit(request(&epoch, next)).await.unwrap());
    assert_eq!(replay["links"][0]["taskId"], fifth["taskId"]);
    assert_eq!(replay["links"][0]["received"], "1");
    let peak = load.peak.load(Ordering::SeqCst);
    let starts: Vec<_> = (0..5).map(|i| load.count(i)).collect();
    println!(
        "capacity-window {}",
        json!({"peak":peak,"starts":starts,"mainResponseUs":elapsed.as_micros(),"submitToStartObservedUs":latency.as_micros()})
    );
    assert_eq!(peak, starts.len());
    assert_eq!(starts, [1, 1, 1, 1, 1]);
    drop(pa);
    for hold in &load.holds {
        hold.notify_one()
    }
}
