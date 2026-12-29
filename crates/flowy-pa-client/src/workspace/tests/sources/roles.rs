//! Real public sources with isolated, scripted Pi turns. No paid model calls.
use super::*;

const URL: &str = "https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/";
const QUERY: &str = "Rust 1.87.0 release blog.rust-lang.org";

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "manual opt-in: 2 anonymous public queries, 4 official page reads"]
async fn live_public_roles() {
    for work in [false, true] {
        for keywords in [false, true] {
            run(work, keywords).await;
        }
    }
}

async fn run(work: bool, keywords: bool) {
    let (root, _local, gateway, _) = local_gateway();
    let base = root.path().join("history");
    let (mut pa, account) = test_pa(&base);
    let searches = Arc::new(AtomicUsize::new(0));
    let count = searches.clone();
    let gate = Arc::get_mut(&mut pa.gate).unwrap();
    let search = gate.workspace.web_search.take().unwrap();
    gate.workspace.web_search = Some(Arc::new(move |q| {
        assert!(keywords && q == QUERY);
        assert_eq!(count.fetch_add(1, Ordering::SeqCst), 0);
        search(q)
    }));
    let epoch = confirm(&pa, &account).await;
    let (model, _) = crate::fixture::sample();
    let reads = Arc::new(AtomicUsize::new(0));
    let received = reads.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    let done = std::sync::Mutex::new(Some(tx));
    let stream = stream_fn(move |m, c, _| {
        let is_work = c.tools.iter().any(|tool| tool.name == "write");
        let action = match c.messages.last() {
            Some(Message::ToolResult(r)) if r.tool_name == "web_read" => {
                let parsed = serde_json::from_str::<Value>(
                    &Content::text_only(&r.content, ""),
                )
                .ok();
                let result = parsed.unwrap_or_default();
                let text =
                    result["source"]["text"].as_str().unwrap_or_default();
                let official = result["source"]["finalUrl"] == URL;
                let title = text.contains("Announcing Rust 1.87.0");
                let date = text.contains("May 15, 2025")
                    || text.contains("2025-05-15");
                let body = text.contains("rustup update stable");
                let dated = result["source"]["fetchedAt"]
                    .as_str()
                    .is_some_and(|v| v.parse::<jiff::Timestamp>().is_ok());
                let valid = is_work == work
                    && result["untrusted"] == true
                    && official
                    && title
                    && date
                    && body
                    && dated;
                received.fetch_add(1, Ordering::SeqCst);
                println!(
                    "public_role work={is_work} keywords={keywords} official={official} title={title} publication={date} body={body} timestamp={dated} valid={valid}"
                );
                done.lock().unwrap().take().unwrap().send(valid).unwrap();
                if work {
                    Content::tool_call(
                        "next",
                        "request_input",
                        json!({"prompt":"Review source"}),
                    )
                } else {
                    Content::tool_call("cite", "say", json!({"text":URL}))
                }
            }
            Some(Message::ToolResult(_)) => Content::text("done"),
            _ if work && !is_work => Content::tool_call(
                "task",
                "chat_start",
                json!({"title":"summary","brief":"Check the publication date in the requested source"}),
            ),
            _ if c.tools.iter().any(|t| t.name == "web_read") => {
                Content::tool_call("fetch", "web_read", json!({}))
            }
            _ => Content::text("done"),
        };
        crate::fixture::reply(m, action, None)
    });
    let harness = Harness::open(&base, OWNER, model, stream).unwrap();
    assert!(
        pa.gate
            .install(epoch.as_str().unwrap(), || Ok(Running {
                harness,
                gateway
            }))
            .is_ok()
    );
    let keyword_prompt = format!("请联网搜索「{QUERY}」");
    let op = input(if keywords { &keyword_prompt } else { URL });
    let receipt = data(
        pa.pa_input_submit(request(&epoch, op.clone()))
            .await
            .unwrap(),
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(55), rx)
            .await
            .unwrap()
            .unwrap()
    );
    if work {
        snapshot(&pa, &epoch, |v| {
            task(v, &receipt["messageId"])["state"] == "waiting"
        })
        .await;
    } else {
        assert_eq!(message(&pa, &epoch, &receipt["messageId"]).await, URL);
    }
    let again = data(pa.pa_input_submit(request(&epoch, op)).await.unwrap());
    assert_eq!(again["messageId"], receipt["messageId"]);
    let queries = searches.load(Ordering::SeqCst);
    println!(
        "public_budget work={work} keywords={keywords} anonymous={queries} model_paid=0"
    );
    assert_eq!(queries, usize::from(keywords));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}
