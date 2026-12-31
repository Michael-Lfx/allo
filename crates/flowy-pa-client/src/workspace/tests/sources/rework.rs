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
                    json!({"task": review_task_id(&c.messages), "message": "Verify the public source again"}),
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
            c.tools.iter().any(|t| t.name == "request_input"),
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
        if has("request_input") && !has("chat_start") {
            if !result("request_input") {
                seen.lock().unwrap().push(json!({
                    "role": "work",
                    "has_search": has("WebSearch"),
                    "has_fetch": has("WebFetch"),
                    "has_request_input": has("request_input"),
                    "chat_only": !has("write") && !has("edit"),
                }));
            }
            let action = if !result("request_input") {
                Content::tool_call(
                    "park",
                    "request_input",
                    json!({"prompt":"Confirm source"}),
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
    assert_eq!(work_ctx["has_request_input"], true, "Work: {work_ctx}");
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
