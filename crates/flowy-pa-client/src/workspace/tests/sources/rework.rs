//! Review send-back of a text task keeps only the proven input's web scope.
use super::isolation::{
    Driver, Step, hit, install_script, page_site, parse_result, tool_counts,
};
use super::*;
use crate::workspace::sources::resolve_web;
use std::sync::Arc as StdArc;
use tokio::sync::{Notify, mpsc};

const GOAL: &str = "Check quasarh2 bulletin online. Reply in chat only.";
const ANSWER_1: &str = "Unverified draft summary.";
const ANSWER_2: &str = "Verified summary from public source";

fn review_task_id(messages: &[Message]) -> String {
    let user = first_user_text(messages);
    let raw = user
        .trim()
        .trim_start_matches("<task_events>")
        .trim_end_matches("</task_events>")
        .trim();
    let facts: Value = serde_json::from_str(raw).unwrap();
    facts["task"].as_str().unwrap().to_owned()
}

fn script(
    page_url: String,
) -> (rpi_agent::StreamFn, mpsc::UnboundedReceiver<Step>) {
    let (tx, rx) = mpsc::unbounded_channel::<Step>();
    let work_round = StdArc::new(AtomicUsize::new(0));
    let review_count = StdArc::new(std::sync::Mutex::new(0_usize));
    let stream = stream_fn(move |m, c, _| {
        let is_review = c.tools.iter().any(|t| t.name == "chat_send")
            && !c.tools.iter().any(|t| t.name == "chat_start");
        if is_review {
            assert!(c.tools.iter().any(|t| t.name == "say"));
            let last_is_result =
                matches!(c.messages.last(), Some(Message::ToolResult(_)));
            let current = {
                let mut count = review_count.lock().unwrap();
                if !last_is_result {
                    *count += 1;
                }
                *count
            };
            if last_is_result {
                return crate::fixture::reply(m, Content::text("done"), None);
            }
            if current == 1 {
                let gate = StdArc::new(Notify::new());
                let _ = tx.send(Step {
                    label: "review_1",
                    value: json!({
                        "task": review_task_id(&c.messages),
                        "has_search": c.tools.iter().any(|t| t.name == "WebSearch"),
                        "has_fetch": c.tools.iter().any(|t| t.name == "WebFetch"),
                    }),
                    gate: gate.clone(),
                });
                let action = Content::tool_call(
                    "sendback",
                    "chat_send",
                    json!({"chatId": review_task_id(&c.messages), "text": "Verify the public source again"}),
                );
                return crate::fixture::reply(m, action, Some(gate));
            }
            return crate::fixture::reply(
                m,
                Content::tool_call("approve", "say", json!({"complete": true})),
                None,
            );
        }
        if c.tools.iter().any(|t| t.name == "chat_start") {
            let action = match c.messages.last() {
                Some(Message::ToolResult(r)) if r.tool_name == "chat_start" => {
                    Content::tool_call(
                        "ack",
                        "say",
                        json!({"text":"已交办","kind":"acknowledgement"}),
                    )
                }
                Some(Message::ToolResult(r)) if r.tool_name == "say" => {
                    Content::text("done")
                }
                _ => Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"Bulletin","brief":GOAL,"reply_in_chat":"Reply in chat only"}),
                ),
            };
            return crate::fixture::reply(m, action, None);
        }

        assert!(
            c.tools.iter().any(|t| t.name == "ask_question"),
            "expected task Work context"
        );
        assert!(
            !c.tools
                .iter()
                .any(|t| t.name == "write" || t.name == "edit"),
            "text-only Work must not carry write/edit"
        );
        let has_search = c.tools.iter().any(|t| t.name == "WebSearch");
        let has_fetch = c.tools.iter().any(|t| t.name == "WebFetch");
        let round = work_round.load(Ordering::SeqCst);
        let (ns, nf) = tool_counts(&c.messages);
        let last_tool = match c.messages.last() {
            Some(Message::ToolResult(r)) => r.tool_name.as_str(),
            _ => "",
        };
        let send_step = |label: &'static str,
                         value: Value,
                         action: Content,
                         pause: bool| {
            let gate = StdArc::new(Notify::new());
            let _ = tx.send(Step {
                label,
                value,
                gate: gate.clone(),
            });
            crate::fixture::reply(m, action, pause.then_some(gate))
        };
        if round == 0 {
            return match (ns, nf, last_tool) {
                (0, 0, _) => send_step(
                    "r1_search",
                    json!({"has_search":has_search,"has_fetch":has_fetch}),
                    Content::tool_call(
                        "r1s",
                        "WebSearch",
                        json!({"query":"quasarh2"}),
                    ),
                    true,
                ),
                (1, 0, "WebSearch") => {
                    let v = match c.messages.last() {
                        Some(Message::ToolResult(r)) => parse_result(r),
                        _ => Value::Null,
                    };
                    let url = v["results"][0]["url"]
                        .as_str()
                        .unwrap_or(&page_url)
                        .to_owned();
                    send_step(
                        "r1_fetch",
                        v,
                        Content::tool_call(
                            "r1f",
                            "WebFetch",
                            json!({"url":url}),
                        ),
                        true,
                    )
                }
                (1, 1, "WebFetch") => {
                    let v = match c.messages.last() {
                        Some(Message::ToolResult(r)) => parse_result(r),
                        _ => Value::Null,
                    };
                    work_round.store(1, Ordering::SeqCst);
                    send_step("r1_text", v, Content::text(ANSWER_1), false)
                }
                _ => send_step(
                    "r1_other",
                    Value::Null,
                    Content::text(ANSWER_1),
                    false,
                ),
            };
        }
        match (ns, nf, last_tool) {
            (0, 0, _) => send_step(
                "r2_pre_fetch_call",
                json!({"has_search":has_search,"has_fetch":has_fetch}),
                Content::tool_call(
                    "r2pre",
                    "WebFetch",
                    json!({"url":page_url}),
                ),
                true,
            ),
            (0, 1, "WebFetch") => {
                let v = match c.messages.last() {
                    Some(Message::ToolResult(r)) => parse_result(r),
                    _ => Value::Null,
                };
                send_step(
                    "r2_pre_fetch_result",
                    v,
                    Content::tool_call(
                        "r2s",
                        "WebSearch",
                        json!({"query":"quasarh2"}),
                    ),
                    true,
                )
            }
            (1, 1, "WebSearch") => {
                let v = match c.messages.last() {
                    Some(Message::ToolResult(r)) => parse_result(r),
                    _ => Value::Null,
                };
                let url = v["results"][0]["url"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| page_url.clone());
                send_step(
                    "r2_search_result",
                    v,
                    Content::tool_call("r2f", "WebFetch", json!({"url":url})),
                    true,
                )
            }
            (1, 2, "WebFetch") => {
                let v = match c.messages.last() {
                    Some(Message::ToolResult(r)) => parse_result(r),
                    _ => Value::Null,
                };
                send_step(
                    "r2_fetch_result",
                    v,
                    Content::text(format!("{ANSWER_2} {page_url}")),
                    false,
                )
            }
            _ => crate::fixture::reply(
                m,
                Content::text(format!("{ANSWER_2} {page_url}")),
                None,
            ),
        }
    });
    (stream, rx)
}

fn search_hitting(url: &str) -> (SearchService, Arc<AtomicUsize>) {
    let searches = Arc::new(AtomicUsize::new(0));
    let count = searches.clone();
    let target = url.to_owned();
    let service: SearchService = Arc::new(move |q| {
        count.fetch_add(1, Ordering::SeqCst);
        let hits = if q == "quasarh2" {
            hit(&target)
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(hits) })
    });
    (service, searches)
}

async fn review_first(
    pa: &PaIpc,
    epoch: &Value,
    d: &mut Driver,
    input_id: &str,
) -> (String, Value, StdArc<Notify>) {
    let (s1, g1) = d.take("r1_search").await;
    assert_eq!(s1["has_search"], true, "rev1 must receive WebSearch");
    assert_eq!(s1["has_fetch"], true, "rev1 must receive WebFetch");
    g1.notify_one();
    let (search_v, g2) = d.take("r1_fetch").await;
    assert_eq!(search_v["status"], "ok", "{search_v}");
    g2.notify_one();
    let (fetch_v, _) = d.take("r1_text").await;
    assert_eq!(fetch_v["status"], "ok", "{fetch_v}");
    let (review_v, gr) = d.take("review_1").await;
    let epoch_id = epoch.as_str().unwrap();
    let (_, view) = pa
        .gate
        .workspace
        .snapshot(&pa.gate, epoch_id)
        .unwrap_or_else(|_| panic!("snapshot"));
    let t = view
        .tasks
        .iter()
        .find(|t| t.source == input_id)
        .expect("linked task");
    assert_eq!(t.status, "pending_report", "{t:?}");
    assert_eq!((t.revision, t.received), (1, 1));
    assert_eq!(review_v["task"], json!(t.id));
    (t.id.clone(), review_v, gr)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reviewed_text_work_searches_again_with_dedup_and_reaches_main() {
    let site = page_site().await;
    let page_url = site.url("/page");
    let (search, searches) = search_hitting(&page_url);
    let (stream, rx) = script(page_url.clone());
    let (root, _local, gateway, _) = local_gateway();
    let (pa, epoch) =
        install_script(&root.path().join("history"), gateway, search, stream)
            .await;
    let original = input(GOAL);
    let key = original["inputId"].as_str().unwrap().to_owned();
    let receipt = data(
        pa.pa_input_submit(request(&epoch, original.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(receipt["intake"], "accepted");
    let mut d = Driver::new(rx);
    let (_task_id, review_v, gr) =
        review_first(&pa, &epoch, &mut d, &key).await;
    assert_eq!(review_v["has_search"], false, "review never gets WebSearch");
    assert_eq!(review_v["has_fetch"], false, "review never gets WebFetch");
    gr.notify_one();

    let (pre, gp) = d.take("r2_pre_fetch_call").await;
    assert_eq!(
        pre["has_search"], true,
        "rev2 must receive WebSearch: {pre}"
    );
    assert_eq!(pre["has_fetch"], true, "rev2 must receive WebFetch: {pre}");
    gp.notify_one();

    let (pre_result, gs) = d.take("r2_pre_fetch_result").await;
    assert_eq!(pre_result["status"], "error", "{pre_result}");
    assert_eq!(pre_result["reason"], "forbidden", "{pre_result}");
    assert!(pre_result.get("source").is_none());
    assert_eq!(
        site.count("/page"),
        1,
        "rev1 candidate hit network before rev2 search"
    );
    gs.notify_one();

    let (s_result, gf) = d.take("r2_search_result").await;
    assert_eq!(s_result["status"], "ok", "{s_result}");
    assert_eq!(s_result["results"][0]["url"], json!(page_url));
    assert_eq!(
        searches.load(Ordering::SeqCst),
        1,
        "identical query must use cache"
    );
    gf.notify_one();

    let (f_result, _) = d.take("r2_fetch_result").await;
    assert_eq!(f_result["status"], "ok", "{f_result}");
    assert_eq!(f_result["source"]["text"], "public document");
    assert_eq!(site.count("/page"), 1, "identical fetch must use cache");

    let expected_text = format!("{ANSWER_2} {page_url}");
    snapshot(&pa, &epoch, |v| {
        task(v, &receipt["messageId"])["state"] == "finished"
    })
    .await;
    let page = data(
        pa.pa_messages_get(request(
            &epoch,
            json!({"taskId":null,"cursor":null}),
        ))
        .await
        .unwrap(),
    );
    let published: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| {
            m["origin"] == "report" && m["replyTo"] == receipt["messageId"]
        })
        .collect();
    assert_eq!(published.len(), 1, "{page}");
    assert_eq!(published[0]["text"], json!(expected_text));
    let input_view = data(
        pa.pa_input_get(request(&epoch, json!({"inputId":key})))
            .await
            .unwrap(),
    );
    assert_eq!(input_view["intake"], "accepted");
    assert_eq!(input_view["links"][0]["revision"], "1");
    assert_eq!(input_view["links"][0]["received"], "2");
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    assert_eq!(site.count("/page"), 1);
    let replay =
        data(pa.pa_input_submit(request(&epoch, original)).await.unwrap());
    assert_eq!(replay["messageId"], receipt["messageId"]);
    assert_eq!(searches.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_report_snapshot_retains_binding_until_cancel() {
    let site = page_site().await;
    let page_url = site.url("/page");
    let (search, _searches) = search_hitting(&page_url);
    let (stream, rx) = script(page_url);
    let (root, _local, gateway, _) = local_gateway();
    let (pa, epoch) =
        install_script(&root.path().join("history"), gateway, search, stream)
            .await;
    let original = input(GOAL);
    let key = original["inputId"].as_str().unwrap().to_owned();
    data(pa.pa_input_submit(request(&epoch, original)).await.unwrap());

    let mut d = Driver::new(rx);
    let (task_id, _review_v, _gr) =
        review_first(&pa, &epoch, &mut d, &key).await;
    let epoch_id = epoch.as_str().unwrap();
    let (_, pending_view) = pa
        .gate
        .workspace
        .snapshot(&pa.gate, epoch_id)
        .unwrap_or_else(|_| panic!("snapshot"));
    pa.gate.workspace.sources.retain_active(&pending_view);
    assert!(
        pa.gate.workspace.sources.retained(&key),
        "pending_report snapshot evicted the input source binding"
    );
    let running = pa.gate.running(epoch_id).ok().flatten().expect("running");
    assert!(
        resolve_web(&pa.gate, &running, &key, Some((&task_id, 1))).is_none(),
        "retained binding must not be usable while review holds pending_report"
    );

    // Pause (cancel) during review stops the task and drops the scope.
    data(pa.pa_input_submit(request(
        &epoch,
        json!({"inputId":uuid::Uuid::now_v7().to_string(),"taskId":task_id,"expectedRevision":"1","kind":"pause","text":"","uploadIds":[],"waitId":null}),
    )).await.unwrap());
    let (_, paused_view) = pa
        .gate
        .workspace
        .snapshot(&pa.gate, epoch_id)
        .unwrap_or_else(|_| panic!("snapshot"));
    assert!(paused_view.tasks.iter().any(|t| t.status == "paused"));
    pa.gate.workspace.sources.retain_active(&paused_view);
    assert!(!pa.gate.workspace.sources.retained(&key));
    assert!(
        resolve_web(&pa.gate, &running, &key, Some((&task_id, 1))).is_none()
    );
    assert!(resolve_web(&pa.gate, &running, &key, None).is_none());
    assert_eq!(site.count("/page"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rework_scope_rejects_stale_foreign_new_input_and_logout() {
    let site = page_site().await;
    let page_url = site.url("/page");
    let (search, _searches) = search_hitting(&page_url);
    let (stream, rx) = script(page_url.clone());
    let (root, _local, gateway, _) = local_gateway();
    let (pa, epoch) =
        install_script(&root.path().join("history"), gateway, search, stream)
            .await;
    let original = input(GOAL);
    let key = original["inputId"].as_str().unwrap().to_owned();
    data(pa.pa_input_submit(request(&epoch, original)).await.unwrap());

    let mut d = Driver::new(rx);
    let (task_id, _review_v, gr) =
        review_first(&pa, &epoch, &mut d, &key).await;
    gr.notify_one();
    let (pre, gp) = d.take("r2_pre_fetch_call").await;
    assert_eq!(
        pre["has_search"], true,
        "rev2 must receive web tools: {pre}"
    );
    assert_eq!(pre["has_fetch"], true);

    let epoch_id = epoch.as_str().unwrap();
    let running = pa.gate.running(epoch_id).ok().flatten().expect("running");
    let (_, view) = pa
        .gate
        .workspace
        .snapshot(&pa.gate, epoch_id)
        .unwrap_or_else(|_| panic!("snapshot"));
    let t = view.tasks.iter().find(|t| t.id == task_id).unwrap();
    assert_eq!(
        (t.revision, t.received),
        (2, 2),
        "rev2 must have taken receipt"
    );
    assert_eq!(t.status, "running");
    assert_eq!(t.feedback.len(), 1);
    let stored = data(
        pa.pa_input_get(request(&epoch, json!({"inputId":key})))
            .await
            .unwrap(),
    );
    assert_eq!(stored["links"][0]["revision"], "1");
    assert_eq!(stored["links"][0]["received"], "2");
    // Separate from snapshot eviction: the binding is still present and the
    // input's link revision (1) differs from the current task revision (2).
    assert!(pa.gate.workspace.sources.retained(&key));

    assert!(
        resolve_web(&pa.gate, &running, &key, Some((&task_id, 2))).is_some(),
        "proven internal rework lost its input's web scope"
    );
    assert!(
        resolve_web(&pa.gate, &running, &key, Some((&task_id, 1))).is_none(),
        "old revision must not resolve"
    );
    assert!(
        resolve_web(&pa.gate, &running, &key, Some(("other-task", 2)))
            .is_none()
    );
    let wrong_input = uuid::Uuid::now_v7().to_string();
    assert!(
        resolve_web(&pa.gate, &running, &wrong_input, Some((&task_id, 2)))
            .is_none()
    );

    // A new user revision on this task replaces the latest user input.
    let next_key = uuid::Uuid::now_v7().to_string();
    let amended = data(pa.pa_input_submit(request(
        &epoch,
        json!({"inputId":next_key,"taskId":task_id,"expectedRevision":"2","kind":"message","text":"Summarize differently without web","uploadIds":[],"waitId":null}),
    )).await.unwrap());
    assert_eq!(amended["intake"], "accepted");
    assert!(
        resolve_web(&pa.gate, &running, &key, Some((&task_id, 2))).is_none(),
        "old input must not resurrect after a user revision"
    );
    assert!(
        resolve_web(&pa.gate, &running, &key, Some((&task_id, 3))).is_none()
    );
    if let Some(caps) =
        resolve_web(&pa.gate, &running, &next_key, Some((&task_id, 3)))
    {
        let fetch = caps.fetch.expect("fetch capability");
        let token = tokio_util::sync::CancellationToken::new();
        let out = fetch(page_url.clone(), token).await.unwrap_or_default();
        assert!(
            out.contains("forbidden"),
            "sidebar input borrowed candidate: {out}"
        );
    }
    gp.notify_one();

    // Switching account / logging out invalidates generation and clears scope.
    data(pa.pa_logout(request(&epoch, json!({}))).await.unwrap());
    assert!(!pa.gate.workspace.sources.retained(&key));
    assert!(
        resolve_web(&pa.gate, &running, &key, Some((&task_id, 2))).is_none()
    );
    assert!(resolve_web(&pa.gate, &running, &key, None).is_none());
    assert_eq!(site.count("/page"), 1);
}

struct PiProbe {
    pa: PaIpc,
    epoch: Value,
    key: String,
    records: StdArc<std::sync::Mutex<Vec<Value>>>,
    _root: tempfile::TempDir,
    _site: super::isolation::Site,
}

async fn pi_probe(
    text: &str,
    delegate: Option<(&'static str, &'static str)>,
) -> PiProbe {
    let site = page_site().await;
    let page_url = site.url("/release");
    let (search, _searches) = search_hitting(&page_url);
    let records = StdArc::new(std::sync::Mutex::new(Vec::new()));
    let seen = records.clone();
    let stream = stream_fn(move |m, c, _| {
        let has = |name: &str| c.tools.iter().any(|t| t.name == name);
        let result = |name: &str| {
            c.messages
                .iter()
                .any(|msg| matches!(msg, Message::ToolResult(r) if r.tool_name == name))
        };
        if has("ask_question") && !has("chat_start") {
            if !result("ask_question") {
                seen.lock().unwrap().push(json!({
                    "role": "work",
                    "has_search": has("WebSearch"),
                    "has_fetch": has("WebFetch"),
                    "has_ask_question": has("ask_question"),
                    "chat_only": !has("write") && !has("edit"),
                }));
            }
            let action = if !result("ask_question") {
                Content::tool_call(
                    "park",
                    "ask_question",
                    json!({"questions":[{"id":"q1","question":"Confirm source","type":"text"}]}),
                )
            } else {
                Content::text("done")
            };
            return crate::fixture::reply(m, action, None);
        }
        if has("chat_start") {
            if !result("chat_start") {
                seen.lock().unwrap().push(json!({
                    "role": "main",
                    "has_search": has("WebSearch"),
                    "has_fetch": has("WebFetch"),
                }));
                if let Some((goal, quote)) = delegate {
                    return crate::fixture::reply(
                        m,
                        Content::tool_call(
                            "start",
                            "chat_start",
                            json!({
                                "title":"Release comparison",
                                "brief":format!("{goal} release notes summary"),
                                "reply_in_chat":quote,
                                "goal_quote":goal,
                            }),
                        ),
                        None,
                    );
                }
            }
            let action = match c.messages.last() {
                Some(Message::ToolResult(r)) if r.tool_name == "chat_start" => {
                    Content::tool_call(
                        "ack",
                        "say",
                        json!({"text":"Started","kind":"acknowledgement"}),
                    )
                }
                _ => Content::text("done"),
            };
            return crate::fixture::reply(m, action, None);
        }
        crate::fixture::reply(m, Content::text("done"), None)
    });
    let (root, _local, gateway, _) = local_gateway();
    let (pa, epoch) =
        install_script(&root.path().join("history"), gateway, search, stream)
            .await;
    let key = uuid::Uuid::now_v7().to_string();
    let body = json!({"inputId":key,"taskId":null,"expectedRevision":null,"kind":"message","text":text,"uploadIds":[],"waitId":null});
    let receipt =
        data(pa.pa_input_submit(request(&epoch, body)).await.unwrap());
    assert_eq!(receipt["intake"], "accepted");
    assert_eq!(receipt["messageId"], key);
    PiProbe {
        pa,
        epoch,
        key,
        records,
        _root: root,
        _site: site,
    }
}

impl PiProbe {
    async fn input_and_pages(&self) -> (Value, Value) {
        let stored = data(
            self.pa
                .pa_input_get(request(&self.epoch, json!({"inputId":self.key})))
                .await
                .unwrap(),
        );
        let page = data(
            self.pa
                .pa_messages_get(request(
                    &self.epoch,
                    json!({"taskId":null,"cursor":null}),
                ))
                .await
                .unwrap(),
        );
        (stored, page)
    }

    async fn poll_snapshot(&self, condition: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let reply = self
                .pa
                .pa_snapshot_get(request(&self.epoch, json!({})))
                .await
                .unwrap();
            let view = &reply["data"];
            if condition(view) {
                return view.clone();
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out polling snapshot: {reply}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

fn has_role<'a>(records: &'a [Value], role: &str) -> Option<&'a Value> {
    records.iter().find(|r| r["role"] == role)
}

async fn wait_pi_roles(
    probe: &PiProbe,
    want_work: bool,
) -> (Value, Option<Value>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        {
            let records = probe.records.lock().unwrap();
            if let Some(main) = has_role(&records, "main")
                && (!want_work || has_role(&records, "work").is_some())
            {
                let main = main.clone();
                let work = has_role(&records, "work").cloned();
                drop(records);
                return (main, work);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            let page = probe.input_and_pages().await;
            panic!(
                "missing Pi contexts: {:?} page={page:?}",
                probe.records.lock().unwrap()
            );
        }
        // Poll real snapshot and input receipts while the turns run.
        let _ = probe
            .pa
            .pa_snapshot_get(request(&probe.epoch, json!({})))
            .await
            .unwrap();
        let _ = probe.input_and_pages().await;
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn research_prompt_first_main_and_work_pi_contexts_have_web_tools() {
    let goal = "对比 Rust 1.87.0 和 1.88.0 两篇官方发布公告";
    let quote = "最终直接在聊天里回复，不要文件。";
    let probe = pi_probe(
        crate::gateway::acceptance::research::PROMPT,
        Some((goal, quote)),
    )
    .await;

    let (main_ctx, work_ctx) = wait_pi_roles(&probe, true).await;
    let work_ctx = work_ctx.expect("first Work Pi context");

    // Poll real public snapshot until the independent Work is linked and visible.
    let view = probe
        .poll_snapshot(|v| {
            v["tasks"].as_array().is_some_and(|tasks| !tasks.is_empty())
        })
        .await;
    let epoch_id = probe.epoch.as_str().unwrap();
    let (_, typed) = probe
        .pa
        .gate
        .workspace
        .snapshot(&probe.pa.gate, epoch_id)
        .unwrap_or_else(|_| panic!("workspace snapshot"));
    let linked: Vec<_> = typed
        .tasks
        .iter()
        .filter(|t| t.source == probe.key)
        .collect();
    assert_eq!(linked.len(), 1, "{view}");
    assert_eq!(view["tasks"].as_array().map(Vec::len), Some(1));

    let (stored, _page) = probe.input_and_pages().await;
    assert_eq!(stored["intake"], "accepted");
    assert_eq!(stored["inputId"], probe.key.as_str());
    assert_eq!(stored["links"][0]["taskId"], json!(linked[0].id));

    assert_eq!(main_ctx["has_search"], true, "Main: {main_ctx}");
    assert_eq!(main_ctx["has_fetch"], true, "Main: {main_ctx}");
    assert_eq!(work_ctx["chat_only"], true, "Work: {work_ctx}");
    assert_eq!(work_ctx["has_ask_question"], true, "Work: {work_ctx}");
    assert_eq!(work_ctx["has_search"], true, "Work: {work_ctx}");
    assert_eq!(work_ctx["has_fetch"], true, "Work: {work_ctx}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn respective_overlap_controls_keep_real_opt_outs_refused() {
    // Different phrasing without the `分别` overlap still gets both tools in Main.
    let plain = pi_probe(
        "请建一个独立研究任务，分别检索 Rust 1.87.0 发布公告并联网阅读。最终直接在聊天里回复，不要文件。",
        None,
    )
    .await;
    let (main, work) = wait_pi_roles(&plain, false).await;
    assert_eq!(main["has_search"], true, "{main}");
    assert_eq!(main["has_fetch"], true, "{main}");
    assert!(work.is_none(), "non-delegating script started a work");

    // Genuine opt-out clauses mixed with `分别联网` or on their own still refuse.
    for refused in [
        "请分别联网检索 Rust 1.87.0，但不要联网",
        "请别联网查一下 Rust 1.87.0",
        "分别上网查资料，别搜索",
        "Please research Rust 1.87.0, do not search",
    ] {
        let probe = pi_probe(refused, None).await;
        let (main, work) = wait_pi_roles(&probe, false).await;
        assert_eq!(main["has_search"], false, "{refused}: {main}");
        assert_eq!(main["has_fetch"], false, "{refused}: {main}");
        assert!(work.is_none(), "unexpected work for {refused}");
    }
}

fn all_user_text(messages: &[Message]) -> String {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::User(u) => Some(match &u.content {
                UserContent::Text(s) => s.clone(),
                UserContent::Blocks(b) => Content::text_only(b, ""),
            }),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn approve_review(messages: &[Message]) -> (Value, Content) {
    let raw = first_user_text(messages);
    let inner = raw
        .trim()
        .trim_start_matches("<task_events>")
        .trim_end_matches("</task_events>")
        .trim();
    let facts: Value = serde_json::from_str(inner).unwrap();
    let mut args = json!({"complete": true});
    if let Some(id) = facts["reply_in_chat"]["update"]["for_input"].as_str() {
        args["reply_for"] = json!(id);
    }
    (facts, Content::tool_call("approve", "say", args))
}

fn order_stream(
    reorder: bool,
    marker: &'static str,
    web: bool,
    p_url: String,
    c_url: String,
) -> (rpi_agent::StreamFn, mpsc::UnboundedReceiver<Step>) {
    let (tx, rx) = mpsc::unbounded_channel::<Step>();
    let stream = stream_fn(move |m, c, _| {
        let has = |n: &str| c.tools.iter().any(|t| t.name == n);
        let flags = || json!({"has_search": has("WebSearch"), "has_fetch": has("WebFetch")});
        let reply = |act| crate::fixture::reply(m, act, None);
        let send =
            |label: &'static str, value: Value, act: Content, p: bool| {
                let gate = StdArc::new(Notify::new());
                let _ = tx.send(Step {
                    label,
                    value,
                    gate: gate.clone(),
                });
                crate::fixture::reply(m, act, p.then_some(gate))
            };
        let plan = |start: &'static str,
                    url: &str,
                    calls: &[(&'static str, &str)],
                    done: Option<String>| {
            let f = flags();
            if f["has_search"] != true || f["has_fetch"] != true {
                let text = done.unwrap_or_else(|| "without web".into());
                return send(start, f, Content::text(text), true);
            }
            let (ns, nf) = tool_counts(&c.messages);
            let n = ns + nf;
            let mk = |i: usize, prev: &Value| {
                let (_, arg) = calls[i];
                if arg.is_empty() || arg.starts_with("http") {
                    let u = if arg.is_empty() {
                        prev["results"][0]["url"].as_str().unwrap_or(url)
                    } else {
                        arg
                    };
                    Content::tool_call(
                        format!("f{i}"),
                        "WebFetch",
                        json!({"url": u}),
                    )
                } else {
                    Content::tool_call(
                        format!("s{i}"),
                        "WebSearch",
                        json!({"query": arg}),
                    )
                }
            };
            if n == 0 {
                return send(start, f, mk(0, &Value::Null), true);
            }
            let prev = match c.messages.last() {
                Some(Message::ToolResult(r)) => parse_result(r),
                _ => Value::Null,
            };
            if n < calls.len() {
                let next = mk(n, &prev);
                return send(calls[n - 1].0, prev, next, true);
            }
            let text = done.expect("superseded turn must abort");
            if n == calls.len() {
                return send(calls[n - 1].0, prev, Content::text(text), false);
            }
            reply(Content::text(text))
        };

        if has("say") && !has("chat_start") {
            if matches!(c.messages.last(), Some(Message::ToolResult(_))) {
                return reply(Content::text("done"));
            }
            let (facts, approve) = approve_review(&c.messages);
            assert_eq!(
                has("chat_send"),
                facts["answer"] == "rev1 draft",
                "only the initial delegated review may send work back"
            );
            if reorder {
                let tid = facts["task"].as_str().unwrap();
                let ans = facts["answer"].as_str().unwrap_or("");
                if ans == "rev1 draft" {
                    return send(
                        "review_1",
                        json!({"task": tid}),
                        approve,
                        true,
                    );
                }
                if web
                    && facts["corrections"] == 0
                    && ans.starts_with("rev3 draft")
                {
                    return send("review_3", flags(), approve, true);
                }
            }
            return reply(approve);
        }
        if has("chat_start") {
            let last = match c.messages.last() {
                Some(Message::ToolResult(r)) => Some(r),
                _ => None,
            };
            if first_user_text(&c.messages) == GOAL {
                let act = match last.map(|r| r.tool_name.as_str()) {
                    Some("chat_start") => Content::tool_call(
                        "ack",
                        "say",
                        json!({"text":"已交办","kind":"acknowledgement"}),
                    ),
                    Some("say") => Content::text("done"),
                    _ => Content::tool_call(
                        "start",
                        "chat_start",
                        json!({"title":"Bulletin","brief":GOAL,"reply_in_chat":"Reply in chat only"}),
                    ),
                };
                return reply(act);
            }
            return match last {
                Some(r) if r.tool_name == "chat_list" => {
                    let ts: Vec<Value> = serde_json::from_str(
                        &Content::text_only(&r.content, ""),
                    )
                    .unwrap();
                    let args = json!({"chatId": ts[0]["id"], "text": "Also check ravenh2 online"});
                    reply(Content::tool_call("relay", "chat_send", args))
                }
                Some(r) if r.tool_name == "chat_send" => send(
                    "main_earlier_sent",
                    parse_result(r),
                    Content::tool_call(
                        "ack2",
                        "say",
                        json!({"text":"已补充","kind":"acknowledgement"}),
                    ),
                    false,
                ),
                Some(r) if r.tool_name == "say" => reply(Content::text("done")),
                _ => send(
                    "main_earlier_ready",
                    flags(),
                    Content::tool_call("list", "chat_list", json!({})),
                    true,
                ),
            };
        }

        assert!(has("ask_question"), "expected Work context");
        let text = all_user_text(&c.messages);
        if !reorder {
            if text.contains("cometh2") {
                return plan(
                    "r4_start",
                    &c_url,
                    &[("r4_search", "cometh2")],
                    Some(format!("Verified cometh2 {c_url}")),
                );
            }
            if !text.contains(marker) {
                return send(
                    "r1_start",
                    flags(),
                    Content::text("rev1 draft"),
                    true,
                );
            }
            return plan(
                "r3_start",
                &p_url,
                &[
                    ("r3_m1_rejected", "quasarh2"),
                    ("r3_m2_rejected", "ravenh2"),
                    ("r3_search", "pulsarh2"),
                    ("r3_fetch", ""),
                    ("r3_stale", "novah2"),
                ],
                (!web).then(|| "rev3 without web".into()),
            );
        }
        if !text.contains(marker) {
            return reply(Content::text("rev1 draft"));
        }
        if !text.contains("ravenh2") {
            return send(
                "r2_start",
                flags(),
                Content::text("rev2 draft"),
                true,
            );
        }
        if !text.contains("Verify pulsarh2 source again") {
            let done = if web {
                format!("rev3 draft {p_url}")
            } else {
                "rev3 without web".into()
            };
            return plan(
                "r3_start",
                &p_url,
                &[
                    ("r3_earlier_rejected", "ravenh2"),
                    ("r3_search", "pulsarh2"),
                    ("r3_fetch", ""),
                ],
                Some(done),
            );
        }
        plan(
            "r4_start",
            &p_url,
            &[
                ("r4_pre_fetch", p_url.as_str()),
                ("r4_search", "pulsarh2"),
                ("r4_fetch", ""),
            ],
            Some(format!("Verified rev4 {p_url}")),
        )
    });
    (stream, rx)
}

struct OrderSession {
    site: super::isolation::Site,
    p_url: String,
    c_url: String,
    pa: PaIpc,
    epoch: Value,
    running: Arc<Running>,
    m1: String,
    d: Driver,
    queries: Arc<std::sync::Mutex<Vec<String>>>,
}

impl OrderSession {
    async fn open(
        dir: &Path,
        gw: Gateway,
        reorder: bool,
        marker: &'static str,
        web: bool,
    ) -> Self {
        let site = page_site().await;
        let (p_url, c_url, r_url) =
            (site.url("/pulsar"), site.url("/comet"), site.url("/raven"));
        let routes = [
            ("pulsarh2", p_url.clone()),
            ("cometh2", c_url.clone()),
            ("ravenh2", r_url),
        ];
        let queries = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = queries.clone();
        let search: SearchService = Arc::new(move |q| {
            log.lock().unwrap().push(q.clone());
            let hits = routes
                .iter()
                .find(|(k, _)| *k == q)
                .map(|(_, u)| hit(u))
                .unwrap_or_default();
            Box::pin(async move { Ok(hits) })
        });
        let (stream, rx) =
            order_stream(reorder, marker, web, p_url.clone(), c_url.clone());
        let (pa, epoch) = install_script(dir, gw, search, stream).await;
        let m1_in = input(GOAL);
        let m1 = m1_in["inputId"].as_str().unwrap().to_owned();
        let r1 =
            data(pa.pa_input_submit(request(&epoch, m1_in)).await.unwrap());
        assert_eq!(r1["intake"], "accepted");
        assert_eq!(r1["messageId"], m1);
        let running = pa
            .gate
            .running(epoch.as_str().unwrap())
            .ok()
            .flatten()
            .expect("running");
        Self {
            site,
            p_url,
            c_url,
            pa,
            epoch,
            running,
            m1,
            d: Driver::new(rx),
            queries,
        }
    }

    async fn edit(
        &self,
        tid: &str,
        rev: &str,
        text: &str,
        link: (&str, &str),
    ) -> String {
        let key = uuid::Uuid::now_v7().to_string();
        let body = json!({
            "inputId": key, "taskId": tid, "expectedRevision": rev,
            "kind": "message", "text": text, "uploadIds": [], "waitId": null
        });
        let r = data(
            self.pa
                .pa_input_submit(request(&self.epoch, body))
                .await
                .unwrap(),
        );
        assert_eq!(r["intake"], "accepted");
        assert_eq!(r["links"][0]["revision"], link.0);
        assert_eq!(r["links"][0]["received"], link.1);
        key
    }

    fn task(
        &self,
        id: &str,
        st: &str,
        rev: u64,
        recv: u64,
    ) -> flowy_pa_harness::Task {
        let (_, view) = self
            .pa
            .gate
            .workspace
            .snapshot(&self.pa.gate, self.epoch.as_str().unwrap())
            .ok()
            .expect("snapshot");
        let t = view
            .tasks
            .into_iter()
            .find(|t| t.id == id || t.source == id)
            .expect("task");
        assert_eq!(
            (t.status.as_str(), t.revision, t.received),
            (st, rev, recv)
        );
        t
    }

    fn assert_reqs(t: &flowy_pa_harness::Task, want: &[(&str, u64)]) {
        let got: Vec<_> = t
            .requests
            .iter()
            .map(|r| (r.parent.as_str(), r.revision))
            .collect();
        let exp: Vec<_> = want.iter().map(|&(p, r)| (p, Some(r))).collect();
        assert_eq!(got, exp);
    }

    fn scope(&self, k: &str, tid: &str, rev: u64) -> bool {
        self.running.harness.input_work_scope(k, tid, rev)
    }

    fn web(&self, k: &str, tid: &str, rev: u64) -> bool {
        resolve_web(&self.pa.gate, &self.running, k, Some((tid, rev))).is_some()
    }

    async fn take_tools(
        &mut self,
        label: &'static str,
        expect: bool,
    ) -> StdArc<Notify> {
        let (v, g) = self.d.take(label).await;
        assert_eq!(v["has_search"], expect, "{label}: {v}");
        assert_eq!(v["has_fetch"], expect, "{label}: {v}");
        g
    }

    async fn enter(
        &mut self,
        label: &'static str,
        tid: &str,
        rev: u64,
        expect: bool,
    ) {
        let g = self.take_tools(label, expect).await;
        self.task(tid, "running", rev, rev);
        g.notify_one();
    }

    async fn take_err(&mut self, label: &'static str, reason: &str) {
        let (v, g) = self.d.take(label).await;
        assert_eq!(v["status"], "error", "{label}: {v}");
        assert_eq!(v["reason"], reason, "{label}: {v}");
        g.notify_one();
    }

    async fn take_ok(
        &mut self,
        label: &'static str,
    ) -> (Value, StdArc<Notify>) {
        let (v, g) = self.d.take(label).await;
        assert_eq!(v["status"], "ok", "{label}: {v}");
        (v, g)
    }

    async fn finish(&self, recv: &str, links: &[(&str, &str)], want: &[&str]) {
        let mid = json!(self.m1);
        snapshot(&self.pa, &self.epoch, |v| {
            task(v, &mid)["state"] == "finished"
        })
        .await;
        for &(key, rev) in links {
            let v = data(
                self.pa
                    .pa_input_get(request(&self.epoch, json!({"inputId": key})))
                    .await
                    .unwrap(),
            );
            assert_eq!(v["intake"], "accepted");
            assert_eq!(v["links"][0]["revision"], rev);
            assert_eq!(v["links"][0]["received"], recv);
        }
        assert_eq!(*self.queries.lock().unwrap(), want);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rapid_revisions_skipping_intermediate_receipt_bind_latest_web_scope_only()
 {
    for (m3_text, marker, web) in [
        (
            "Check pulsarh2 and novah2 bulletin online.",
            "pulsarh2",
            true,
        ),
        (
            "Summarize offline only, 不要联网.",
            "Summarize offline only",
            false,
        ),
    ] {
        let (root, _local, gw, _) = local_gateway();
        let mut s = OrderSession::open(
            &root.path().join("history"),
            gw,
            false,
            marker,
            web,
        )
        .await;
        let g_r1 = s.take_tools("r1_start", true).await;
        let tid = s.task(&s.m1, "running", 1, 1).id;

        // Two consecutive edits arrive while rev1 runs, so rev2 is never received.
        let m2 = s
            .edit(&tid, "1", "Check ravenh2 bulletin online.", ("2", "1"))
            .await;
        let m3 = s.edit(&tid, "2", m3_text, ("3", "1")).await;
        let tq = s.task(&tid, "queued", 3, 1);
        OrderSession::assert_reqs(&tq, &[(&s.m1, 1), (&m2, 2), (&m3, 3)]);

        assert!(s.scope(&m3, &tid, 3));
        for (k, t, r) in [
            (&s.m1, tid.as_str(), 3),
            (&m2, &tid, 3),
            (&m3, &tid, 2),
            (&m3, &tid, 1),
            (&m3, "other-task", 3),
        ] {
            assert!(!s.scope(k, t, r));
        }
        assert!(!s.web(&s.m1, &tid, 3) && !s.web(&m2, &tid, 3));
        if !web {
            assert!(!s.web(&m3, &tid, 3));
        }
        g_r1.notify_one();

        s.enter("r3_start", &tid, 3, web).await;
        let mut m4 = None;
        if web {
            s.take_err("r3_m1_rejected", "ungroundedQuery").await;
            s.take_err("r3_m2_rejected", "ungroundedQuery").await;
            let (sr, gs) = s.take_ok("r3_search").await;
            assert_eq!(sr["results"][0]["url"], s.p_url);
            assert_eq!(*s.queries.lock().unwrap(), vec!["pulsarh2"]);
            gs.notify_one();
            let (fr, gf) = s.take_ok("r3_fetch").await;
            assert_eq!(fr["source"]["text"], "public document");
            assert_eq!(s.site.count("/pulsar"), 1);

            // Supersede rev3 into queued rev4 before rev3's grounded `novah2` call.
            let k4 = s
                .edit(&tid, "3", "Check cometh2 bulletin online.", ("4", "3"))
                .await;
            s.task(&tid, "queued", 4, 3);
            assert!(s.scope(&k4, &tid, 4) && s.web(&k4, &tid, 4));
            assert!(
                !s.scope(&m3, &tid, 3)
                    && !s.scope(&m3, &tid, 4)
                    && !s.web(&m3, &tid, 3)
            );
            gf.notify_one();

            s.enter("r4_start", &tid, 4, true).await;
            let (sr4, _) = s.take_ok("r4_search").await;
            assert_eq!(sr4["results"][0]["url"], s.c_url);
            m4 = Some(k4);
        }

        let recv = if web { "4" } else { "3" };
        let mut links =
            vec![(s.m1.as_str(), "1"), (m2.as_str(), "2"), (m3.as_str(), "3")];
        if let Some(k4) = &m4 {
            links.push((k4.as_str(), "4"));
        }
        let want: &[&str] = if web { &["pulsarh2", "cometh2"] } else { &[] };
        s.finish(recv, &links, want).await;
        assert_eq!(s.site.count("/pulsar"), usize::from(web));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn late_main_reordering_binds_latest_user_order_and_requires_direct_followup()
 {
    for (later_text, marker, web) in [
        ("Check pulsarh2 bulletin online instead.", "pulsarh2", true),
        (
            "Summarize offline instead, 不要联网.",
            "Summarize offline instead",
            false,
        ),
    ] {
        let (root, _local, gw, _) = local_gateway();
        let mut s = OrderSession::open(
            &root.path().join("history"),
            gw,
            true,
            marker,
            web,
        )
        .await;
        let (rev1_v, g_rev1) = s.d.take("review_1").await;
        let tid = rev1_v["task"].as_str().unwrap().to_owned();

        // Main accepts `earlier` first, pausing before interpreting it into chat_send.
        let earlier_in =
            input("Please also check ravenh2 online for the bulletin.");
        let earlier = earlier_in["inputId"].as_str().unwrap().to_owned();
        let er = data(
            s.pa.pa_input_submit(request(&s.epoch, earlier_in))
                .await
                .unwrap(),
        );
        assert_eq!(er["intake"], "accepted");
        let g_main = s.take_tools("main_earlier_ready", true).await;

        // Sidebar accepts `later` after `earlier` and starts rev2 immediately.
        let later = s.edit(&tid, "1", later_text, ("2", "1")).await;
        let g_r2 = s.take_tools("r2_start", web).await;

        // Late Main interpretation lands as rev3 and reorders ahead of `later` (rev2).
        g_main.notify_one();
        let (sent_v, _) = s.d.take("main_earlier_sent").await;
        assert_eq!(sent_v["revision"], 3, "{sent_v}");

        let tr = s.task(&tid, "queued", 3, 2);
        assert!(tr.feedback.is_empty());
        OrderSession::assert_reqs(
            &tr,
            &[(&s.m1, 1), (&earlier, 3), (&later, 2)],
        );
        assert!(s.scope(&later, &tid, 3));
        assert!(
            !s.scope(&earlier, &tid, 3)
                && !s.scope(&s.m1, &tid, 3)
                && !s.scope(&later, &tid, 2)
        );
        assert!(!s.web(&earlier, &tid, 3) && !s.web(&s.m1, &tid, 3));
        if !web {
            assert!(!s.web(&later, &tid, 3));
        }
        g_rev1.notify_one();
        g_r2.notify_one();

        s.enter("r3_start", &tid, 3, web).await;
        if web {
            s.take_err("r3_earlier_rejected", "ungroundedQuery").await;
            let (sr3, g_sr3) = s.take_ok("r3_search").await;
            assert_eq!(sr3["results"][0]["url"], s.p_url);
            assert_eq!(*s.queries.lock().unwrap(), vec!["pulsarh2"]);
            g_sr3.notify_one();
            let _ = s.take_ok("r3_fetch").await;
            assert_eq!(s.site.count("/pulsar"), 1);

            let g_rev3 = s.take_tools("review_3", false).await;
            assert!(!s.web(&later, &tid, 3));
            g_rev3.notify_one();

            s.finish("3", &[(&later, "2"), (&earlier, "3")], &["pulsarh2"])
                .await;
            let followup = s
                .edit(
                    &tid,
                    "3",
                    "Verify pulsarh2 source again online.",
                    ("4", "3"),
                )
                .await;
            let g_r4 = s.take_tools("r4_start", true).await;
            assert!(s.task(&tid, "running", 4, 4).feedback.is_empty());
            assert!(
                s.scope(&followup, &tid, 4)
                    && !s.scope(&later, &tid, 4)
                    && !s.scope(&earlier, &tid, 4)
                    && !s.scope(&later, &tid, 3)
            );
            g_r4.notify_one();

            s.take_err("r4_pre_fetch", "forbidden").await;
            let (_, g_sr4) = s.take_ok("r4_search").await;
            assert_eq!(
                *s.queries.lock().unwrap(),
                vec!["pulsarh2", "pulsarh2"]
            );
            g_sr4.notify_one();
            let _ = s.take_ok("r4_fetch").await;
            assert_eq!(s.site.count("/pulsar"), 2);
        }

        let recv = if web { "4" } else { "3" };
        let want: &[&str] = if web { &["pulsarh2", "pulsarh2"] } else { &[] };
        s.finish(recv, &[(&later, "2"), (&earlier, "3")], want)
            .await;
        assert_eq!(s.site.count("/pulsar"), 2 * usize::from(web));
        assert_eq!(s.site.count("/raven"), 0);
    }
}
