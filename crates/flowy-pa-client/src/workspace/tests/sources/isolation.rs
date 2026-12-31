//! Independent Works and Main of one input do not borrow discovered URLs.
use super::*;
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};

pub(super) struct Step {
    pub(super) label: &'static str,
    pub(super) value: Value,
    pub(super) gate: Arc<Notify>,
}

pub(super) struct Driver {
    rx: mpsc::UnboundedReceiver<Step>,
    pending: HashMap<&'static str, Step>,
    all_gates: Vec<Arc<Notify>>,
}

impl Driver {
    pub(super) fn new(rx: mpsc::UnboundedReceiver<Step>) -> Self {
        Self {
            rx,
            pending: HashMap::new(),
            all_gates: Vec::new(),
        }
    }

    pub(super) async fn take(
        &mut self,
        label: &'static str,
    ) -> (Value, Arc<Notify>) {
        let step = match self.pending.remove(label) {
            Some(step) => step,
            None => loop {
                let step = tokio::time::timeout(
                    Duration::from_secs(20),
                    self.rx.recv(),
                )
                .await
                .expect("timed out waiting for scripted web turn")
                .expect("scripted web channel closed");
                if step.label == label {
                    break step;
                }
                assert!(
                    self.pending.insert(step.label, step).is_none(),
                    "duplicate scripted step"
                );
            },
        };
        self.all_gates.push(step.gate.clone());
        (step.value, step.gate)
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        for gate in &self.all_gates {
            gate.notify_one();
        }
    }
}

pub(super) fn parse_result(r: &rpi_ai::ToolResultMessage) -> Value {
    serde_json::from_str(&Content::text_only(&r.content, "")).unwrap()
}

pub(super) fn tool_counts(messages: &[Message]) -> (usize, usize) {
    let mut search = 0;
    let mut fetch = 0;
    for message in messages {
        if let Message::ToolResult(r) = message {
            if r.tool_name == "WebSearch" {
                search += 1;
            } else if r.tool_name == "WebFetch" {
                fetch += 1;
            }
        }
    }
    (search, fetch)
}

pub(super) struct Site {
    url_base: String,
    hits: Arc<std::sync::Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Site {
    pub(super) fn count(&self, path: &str) -> usize {
        self.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| seen.as_str() == path)
            .count()
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("{}{}", self.url_base, path)
    }
}

pub(super) async fn page_site() -> Site {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let tcp = tokio::net::TcpListener::from_std(listener).unwrap();
    let hits = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = hits.clone();
    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = tcp.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let path =
                    head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                log.lock().unwrap().push(path);
                let body = "public document";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(response.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Site {
        url_base: format!("http://example.org:{port}"),
        hits,
        task,
    }
}

pub(super) async fn install_script(
    root: &Path,
    gateway: Gateway,
    search: SearchService,
    stream: rpi_agent::StreamFn,
) -> (PaIpc, Value) {
    let (mut pa, account) = test_pa(root);
    let gate = Arc::get_mut(&mut pa.gate).unwrap();
    gate.workspace.web_search = Some(search);
    gate.workspace.web_http = SafeHttpClient::with_parts(
        SafeHttpPolicy::default(),
        Arc::new(AllowLoopbackIpPolicy),
        Arc::new(FakeDnsResolver::new(vec![vec![
            "127.0.0.1".parse().unwrap(),
        ]])),
    );
    let epoch = confirm(&pa, &account).await;
    let (model, _) = crate::fixture::sample();
    let harness = Harness::open(root, OWNER, model, stream).unwrap();
    assert!(
        pa.gate
            .install(epoch.as_str().unwrap(), || Running::bind(
                gateway, harness
            ))
            .is_ok()
    );
    (pa, epoch)
}

pub(super) fn hit(url: &str) -> Vec<SearchHit> {
    vec![SearchHit {
        url: url.to_owned(),
        title: Some("Candidate".into()),
        snippet: Some("summary only".into()),
        published_at: None,
    }]
}

fn delegate_two(a_query: &str, b_query: &str, messages: &[Message]) -> Content {
    let starts = messages
        .iter()
        .filter(|msg| {
            matches!(msg, Message::ToolResult(r) if r.tool_name == "chat_start")
        })
        .count();
    if matches!(messages.last(), Some(Message::ToolResult(r)) if r.tool_name == "say")
    {
        Content::text("done")
    } else if starts == 0 {
        Content::tool_call(
            "task-a",
            "chat_start",
            json!({"title":"A","brief":format!("ROLE_A {a_query}")}),
        )
    } else if starts == 1 {
        Content::tool_call(
            "task-b",
            "chat_start",
            json!({"title":"B","brief":format!("ROLE_B {b_query}")}),
        )
    } else {
        Content::tool_call(
            "ack",
            "say",
            json!({"text":"已交办","kind":"acknowledgement"}),
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sibling_works_do_not_share_candidates_but_share_search_and_read_dedup()
{
    let site = page_site().await;
    let shared_url = site.url("/shared");
    let searches = Arc::new(AtomicUsize::new(0));
    let count = searches.clone();
    let found = shared_url.clone();
    let search: SearchService = Arc::new(move |q| {
        count.fetch_add(1, Ordering::SeqCst);
        let hits = if q == "quasarh2" {
            hit(&found)
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(hits) })
    });
    let (tx, rx) = mpsc::unbounded_channel::<Step>();
    let b_url = shared_url.clone();
    let stream = stream_fn(move |m, c, _| {
        let is_work = c.tools.iter().any(|t| t.name == "write");
        let (label, value, action) = if !is_work {
            (
                "main_done",
                Value::Null,
                delegate_two("quasarh2", "quasarh2", &c.messages),
            )
        } else if first_user_text(&c.messages).contains("ROLE_A") {
            let (ns, nf) = tool_counts(&c.messages);
            match (ns, nf, c.messages.last()) {
                (0, 0, _) => (
                    "a_ready",
                    Value::Null,
                    Content::tool_call(
                        "as",
                        "WebSearch",
                        json!({"query":"quasarh2"}),
                    ),
                ),
                (1, 0, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebSearch" =>
                {
                    let v = parse_result(r);
                    let url = v["results"][0]["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    (
                        "a_search",
                        v,
                        Content::tool_call(
                            "af",
                            "WebFetch",
                            json!({"url":url}),
                        ),
                    )
                }
                (1, 1, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "a_fetch",
                        parse_result(r),
                        Content::tool_call(
                            "park-a",
                            "ask_question",
                            json!({"questions":[{"id":"q1","question":"Confirm source","type":"text"}]}),
                        ),
                    )
                }
                _ => ("a_done", Value::Null, Content::text("done")),
            }
        } else {
            let (ns, nf) = tool_counts(&c.messages);
            match (ns, nf, c.messages.last()) {
                (0, 0, _) => (
                    "b_ready",
                    Value::Null,
                    Content::tool_call("bf0", "WebFetch", json!({"url":b_url})),
                ),
                (0, 1, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "b_pre_fetch",
                        parse_result(r),
                        Content::tool_call(
                            "bs",
                            "WebSearch",
                            json!({"query":"quasarh2"}),
                        ),
                    )
                }
                (1, 1, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebSearch" =>
                {
                    (
                        "b_search",
                        parse_result(r),
                        Content::tool_call(
                            "bf1",
                            "WebFetch",
                            json!({"url":b_url}),
                        ),
                    )
                }
                (1, 2, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "b_post_fetch",
                        parse_result(r),
                        Content::tool_call(
                            "park-b",
                            "ask_question",
                            json!({"questions":[{"id":"q1","question":"Confirm source","type":"text"}]}),
                        ),
                    )
                }
                _ => ("b_done", Value::Null, Content::text("done")),
            }
        };
        let pause = if label.ends_with("_done") {
            None
        } else {
            let gate = Arc::new(Notify::new());
            let _ = tx.send(Step {
                label,
                value,
                gate: gate.clone(),
            });
            Some(gate)
        };
        crate::fixture::reply(m, action, pause)
    });
    let (root, _local, gateway, _) = local_gateway();
    let (pa, epoch) =
        install_script(&root.path().join("history"), gateway, search, stream)
            .await;
    let original = input("Check quasarh2 public bulletin online");
    let receipt = data(
        pa.pa_input_submit(request(&epoch, original.clone()))
            .await
            .unwrap(),
    );

    let mut d = Driver::new(rx);
    let (_, a0) = d.take("a_ready").await;
    let (_, b0) = d.take("b_ready").await;
    assert_eq!(searches.load(Ordering::SeqCst), 0);
    assert_eq!(site.count("/shared"), 0);

    a0.notify_one();
    let (v, a1) = d.take("a_search").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["results"][0]["url"].as_str(), Some(shared_url.as_str()));
    a1.notify_one();
    let (v, a2) = d.take("a_fetch").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["source"]["text"], "public document");
    assert_eq!(site.count("/shared"), 1);
    assert_eq!(searches.load(Ordering::SeqCst), 1);

    // B tries A's discovered URL while A's page body is cached and B never searched.
    b0.notify_one();
    let (v, b1) = d.take("b_pre_fetch").await;
    assert_eq!(v["status"], "error", "B must not read A's candidate: {v}");
    assert_eq!(v["stage"], "page");
    assert_eq!(v["reason"], "forbidden");
    assert!(v.get("source").is_none(), "{v}");
    assert_eq!(site.count("/shared"), 1, "rejected fetch sent page traffic");

    // B's own identical search returns candidates without a second outbound search.
    b1.notify_one();
    let (v, b2) = d.take("b_search").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["results"][0]["url"].as_str(), Some(shared_url.as_str()));
    assert_eq!(
        searches.load(Ordering::SeqCst),
        1,
        "identical query billed twice"
    );

    // B can now read; the equivalent already-read request is deduplicated per input.
    b2.notify_one();
    let (v, b3) = d.take("b_post_fetch").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["source"]["text"], "public document");
    assert_eq!(site.count("/shared"), 1, "equivalent read fetched again");
    assert_eq!(searches.load(Ordering::SeqCst), 1);

    b3.notify_one();
    a2.notify_one();
    let replay =
        data(pa.pa_input_submit(request(&epoch, original)).await.unwrap());
    assert_eq!(replay["messageId"], receipt["messageId"]);
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    assert_eq!(site.count("/shared"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn main_candidates_do_not_flow_to_work_and_explicit_urls_stay_shared() {
    let site = page_site().await;
    let main_url = site.url("/main-found");
    let explicit_url = site.url("/explicit");
    let searches = Arc::new(AtomicUsize::new(0));
    let count = searches.clone();
    let found = main_url.clone();
    let search: SearchService = Arc::new(move |q| {
        count.fetch_add(1, Ordering::SeqCst);
        let hits = if q == "quasarh2" {
            hit(&found)
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(hits) })
    });
    let (tx, rx) = mpsc::unbounded_channel::<Step>();
    let b_target = main_url.clone();
    let explicit_for_main = explicit_url.clone();
    let explicit_for_work = explicit_url.clone();
    let stream = stream_fn(move |m, c, _| {
        let is_work = c.tools.iter().any(|t| t.name == "write");
        let (label, value, action) = if !is_work {
            let (ns, nf) = tool_counts(&c.messages);
            if matches!(c.messages.last(), Some(Message::ToolResult(r)) if r.tool_name == "say")
            {
                ("main_done", Value::Null, Content::text("done"))
            } else if ns == 0 {
                (
                    "main_done",
                    Value::Null,
                    Content::tool_call(
                        "ms",
                        "WebSearch",
                        json!({"query":"quasarh2"}),
                    ),
                )
            } else if ns == 1 && nf == 0 {
                let Some(Message::ToolResult(r)) = c.messages.last() else {
                    unreachable!()
                };
                (
                    "main_search",
                    parse_result(r),
                    Content::tool_call(
                        "mf",
                        "WebFetch",
                        json!({"url":explicit_for_main}),
                    ),
                )
            } else if nf == 1 {
                let has_start = c.messages.iter().any(|msg| {
                    matches!(msg, Message::ToolResult(r) if r.tool_name == "chat_start")
                });
                if has_start {
                    (
                        "main_done",
                        Value::Null,
                        Content::tool_call(
                            "ack",
                            "say",
                            json!({"text":"已交办","kind":"acknowledgement"}),
                        ),
                    )
                } else {
                    let Some(Message::ToolResult(r)) = c.messages.last() else {
                        unreachable!()
                    };
                    (
                        "main_fetch",
                        parse_result(r),
                        Content::tool_call(
                            "task-b",
                            "chat_start",
                            json!({"title":"B","brief":"ROLE_B task"}),
                        ),
                    )
                }
            } else {
                ("main_done", Value::Null, Content::text("done"))
            }
        } else {
            let (ns, nf) = tool_counts(&c.messages);
            match (ns, nf, c.messages.last()) {
                (0, 0, _) => (
                    "b_ready",
                    Value::Null,
                    Content::tool_call(
                        "bf0",
                        "WebFetch",
                        json!({"url":b_target}),
                    ),
                ),
                (0, 1, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "b_main_fetch",
                        parse_result(r),
                        Content::tool_call(
                            "bf1",
                            "WebFetch",
                            json!({"url":explicit_for_work}),
                        ),
                    )
                }
                (0, 2, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "b_explicit",
                        parse_result(r),
                        Content::tool_call(
                            "park-b",
                            "ask_question",
                            json!({"questions":[{"id":"q1","question":"Confirm source","type":"text"}]}),
                        ),
                    )
                }
                _ => ("b_done", Value::Null, Content::text("done")),
            }
        };
        let pause = if label == "main_done" || label == "b_done" {
            None
        } else {
            let gate = Arc::new(Notify::new());
            let _ = tx.send(Step {
                label,
                value,
                gate: gate.clone(),
            });
            Some(gate)
        };
        crate::fixture::reply(m, action, pause)
    });
    let (root, _local, gateway, _) = local_gateway();
    let (pa, epoch) =
        install_script(&root.path().join("history"), gateway, search, stream)
            .await;
    let text = format!("{explicit_url} 查 quasarh2");
    let original = input(&text);
    let receipt = data(
        pa.pa_input_submit(request(&epoch, original.clone()))
            .await
            .unwrap(),
    );

    let mut d = Driver::new(rx);
    let (v, g1) = d.take("main_search").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["results"][0]["url"].as_str(), Some(main_url.as_str()));
    assert_eq!(site.count("/main-found"), 0, "search must not read page");
    g1.notify_one();
    let (v, g2) = d.take("main_fetch").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(site.count("/explicit"), 1);
    g2.notify_one();

    let (_, b0) = d.take("b_ready").await;
    b0.notify_one();
    let (v, b1) = d.take("b_main_fetch").await;
    assert_eq!(v["status"], "error", "Work borrowed Main's URL: {v}");
    assert_eq!(v["stage"], "page");
    assert_eq!(v["reason"], "forbidden");
    assert!(v.get("source").is_none(), "{v}");
    assert_eq!(site.count("/main-found"), 0, "unapproved URL contacted");

    b1.notify_one();
    let (v, b2) = d.take("b_explicit").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["source"]["text"], "public document");
    assert_eq!(
        site.count("/explicit"),
        1,
        "explicit URL from user input must stay readable and deduplicated"
    );
    b2.notify_one();
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    let replay =
        data(pa.pa_input_submit(request(&epoch, original)).await.unwrap());
    assert_eq!(replay["messageId"], receipt["messageId"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn different_sibling_searches_do_not_lend_candidates() {
    let site = page_site().await;
    let url_a = site.url("/from-a");
    let url_b = site.url("/from-b");
    let searches = Arc::new(AtomicUsize::new(0));
    let count = searches.clone();
    let (qa, qb) = (url_a.clone(), url_b.clone());
    let search: SearchService = Arc::new(move |q| {
        count.fetch_add(1, Ordering::SeqCst);
        let hits = match q.as_str() {
            "quasarh2" => hit(&qa),
            "ravenh2" => hit(&qb),
            _ => Vec::new(),
        };
        Box::pin(async move { Ok(hits) })
    });
    let (tx, rx) = mpsc::unbounded_channel::<Step>();
    let (a_cross_url, b_cross_url) = (url_b.clone(), url_a.clone());
    let stream = stream_fn(move |m, c, _| {
        let is_work = c.tools.iter().any(|t| t.name == "write");
        let (label, value, action) = if !is_work {
            (
                "main_done",
                Value::Null,
                delegate_two("quasarh2", "ravenh2", &c.messages),
            )
        } else if first_user_text(&c.messages).contains("ROLE_A") {
            let (ns, nf) = tool_counts(&c.messages);
            match (ns, nf, c.messages.last()) {
                (0, 0, _) => (
                    "a_ready",
                    Value::Null,
                    Content::tool_call(
                        "as",
                        "WebSearch",
                        json!({"query":"quasarh2"}),
                    ),
                ),
                (1, 0, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebSearch" =>
                {
                    let v = parse_result(r);
                    let url = v["results"][0]["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    (
                        "a_search",
                        v,
                        Content::tool_call(
                            "af",
                            "WebFetch",
                            json!({"url":url}),
                        ),
                    )
                }
                (1, 1, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "a_own_fetch",
                        parse_result(r),
                        Content::tool_call(
                            "ac",
                            "WebFetch",
                            json!({"url":a_cross_url}),
                        ),
                    )
                }
                (1, 2, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "a_cross",
                        parse_result(r),
                        Content::tool_call(
                            "park-a",
                            "ask_question",
                            json!({"questions":[{"id":"q1","question":"Confirm source","type":"text"}]}),
                        ),
                    )
                }
                _ => ("a_done", Value::Null, Content::text("done")),
            }
        } else {
            let (ns, nf) = tool_counts(&c.messages);
            match (ns, nf, c.messages.last()) {
                (0, 0, _) => (
                    "b_ready",
                    Value::Null,
                    Content::tool_call(
                        "bs",
                        "WebSearch",
                        json!({"query":"ravenh2"}),
                    ),
                ),
                (1, 0, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebSearch" =>
                {
                    let v = parse_result(r);
                    let url = v["results"][0]["url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    (
                        "b_search",
                        v,
                        Content::tool_call(
                            "bf",
                            "WebFetch",
                            json!({"url":url}),
                        ),
                    )
                }
                (1, 1, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "b_own_fetch",
                        parse_result(r),
                        Content::tool_call(
                            "bc",
                            "WebFetch",
                            json!({"url":b_cross_url}),
                        ),
                    )
                }
                (1, 2, Some(Message::ToolResult(r)))
                    if r.tool_name == "WebFetch" =>
                {
                    (
                        "b_cross",
                        parse_result(r),
                        Content::tool_call(
                            "park-b",
                            "ask_question",
                            json!({"questions":[{"id":"q1","question":"Confirm source","type":"text"}]}),
                        ),
                    )
                }
                _ => ("b_done", Value::Null, Content::text("done")),
            }
        };
        let pause = if label.ends_with("_done") {
            None
        } else {
            let gate = Arc::new(Notify::new());
            let _ = tx.send(Step {
                label,
                value,
                gate: gate.clone(),
            });
            Some(gate)
        };
        crate::fixture::reply(m, action, pause)
    });
    let (root, _local, gateway, _) = local_gateway();
    let (pa, epoch) =
        install_script(&root.path().join("history"), gateway, search, stream)
            .await;
    let _ = pa
        .pa_input_submit(request(
            &epoch,
            input("Check quasarh2 and ravenh2 bulletins online"),
        ))
        .await
        .unwrap();

    let mut d = Driver::new(rx);
    let (_, a0) = d.take("a_ready").await;
    let (_, b0) = d.take("b_ready").await;
    a0.notify_one();
    let (v, a1) = d.take("a_search").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["results"][0]["url"].as_str(), Some(url_a.as_str()));
    a1.notify_one();
    let (v, a2) = d.take("a_own_fetch").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(site.count("/from-a"), 1);

    b0.notify_one();
    let (v, b1) = d.take("b_search").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(v["results"][0]["url"].as_str(), Some(url_b.as_str()));
    b1.notify_one();
    let (v, b2) = d.take("b_own_fetch").await;
    assert_eq!(v["status"], "ok", "{v}");
    assert_eq!(site.count("/from-b"), 1);
    assert_eq!(searches.load(Ordering::SeqCst), 2);

    // Both pages are now cached per input; each sibling still needs its own candidate.
    a2.notify_one();
    b2.notify_one();
    let (va, ga) = d.take("a_cross").await;
    let (vb, gb) = d.take("b_cross").await;
    assert_eq!(va["status"], "error", "A borrowed B's candidate: {va}");
    assert_eq!(va["reason"], "forbidden");
    assert!(va.get("source").is_none(), "{va}");
    assert_eq!(vb["status"], "error", "B borrowed A's candidate: {vb}");
    assert_eq!(vb["reason"], "forbidden");
    assert!(vb.get("source").is_none(), "{vb}");
    assert_eq!(site.count("/from-a"), 1);
    assert_eq!(site.count("/from-b"), 1);
    assert_eq!(searches.load(Ordering::SeqCst), 2);
    ga.notify_one();
    gb.notify_one();
}
