use super::*;
use flowy_http::safe_http::{
    AllowLoopbackIpPolicy, FakeDnsResolver, SafeHttpClient, SafeHttpPolicy,
};
use rpi_agent::stream_fn;
use rpi_ai::{Content, Message};
use std::sync::atomic::{AtomicUsize, Ordering};

mod roles;

pub(super) fn test_pa(root: &Path) -> (PaIpc, TcpListener) {
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = Config {
        base_url: format!("http://{}", account.local_addr().unwrap()),
        channel: String::new(),
        app: String::new(),
        invite_code: String::new(),
    };
    let mut pa = PaIpc::with_auth(root.to_owned(), AuthClient::new(config));
    let gate = Arc::get_mut(&mut pa.gate).unwrap();
    gate.store
        .save(&Session {
            access_token: "test-auth-key".into(),
            email: "test@example.test".into(),
            user_id: Some(1),
            display_name: "Synthetic".into(),
        })
        .unwrap();
    gate.workspace.catalog = |_, _| {
        flowy_account::parse_available_models(&json!({
            "cloud":[{"id":"AIPC-qwen3.8-flash","minTierLevel":0,"endpoint":format!("{}/v1",flowy_account::DEFAULT_BASE_URL)}],
            "effectiveModelTier":1
        }))
    };
    (pa, account)
}

async fn opened(
    root: &Path,
    gateway: Gateway,
    reads: Arc<AtomicUsize>,
) -> (PaIpc, Value, TcpListener) {
    opened_with_search(root, gateway, reads, None).await
}

async fn opened_with_search(
    root: &Path,
    gateway: Gateway,
    reads: Arc<AtomicUsize>,
    search: Option<crate::web_tools::SearchService>,
) -> (PaIpc, Value, TcpListener) {
    let (mut pa, account) = test_pa(root);
    let gate = Arc::get_mut(&mut pa.gate).unwrap();
    gate.workspace.web_search = search;
    gate.workspace.web_http = SafeHttpClient::with_parts(
        SafeHttpPolicy::default(),
        Arc::new(AllowLoopbackIpPolicy),
        Arc::new(FakeDnsResolver::new(vec![vec![
            "127.0.0.1".parse().unwrap(),
        ]])),
    );
    let epoch = confirm(&pa, &account).await;
    let (model, _) = crate::fixture::sample();
    let stream = stream_fn(move |m, c, _| {
        let active = c.tools.iter().any(|tool| tool.name == "web_read");
        let last = match c.messages.last() {
            Some(Message::ToolResult(r)) => Some(r),
            _ => None,
        };
        let action = match last {
            None if active => {
                Content::tool_call("fetch", "web_read", json!({}))
            }
            Some(r) if r.tool_name == "web_read" => {
                let result: Value =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                if result["status"] == "error" {
                    assert!(result.get("source").is_none());
                    let prompt = match (
                        result["stage"].as_str(),
                        result["reason"].as_str(),
                    ) {
                        (Some("search"), Some("rateLimited")) => {
                            "检索服务限流，未获得来源。"
                        }
                        (Some("search"), Some("emptyResults")) => {
                            "检索没有返回来源。"
                        }
                        (Some("page"), Some("rateLimited")) => {
                            "来源网页限流，未读取正文。"
                        }
                        (Some("page"), Some("noBody")) => {
                            "来源网页没有可读正文。"
                        }
                        _ => "unknown",
                    };
                    return crate::fixture::reply(
                        m,
                        Content::tool_call(
                            "failure",
                            "say",
                            json!({"text":prompt}),
                        ),
                        None,
                    );
                }
                assert_eq!(result["untrusted"], true);
                assert_eq!(result["source"]["text"], "public document");
                assert!(
                    !result["source"]["fetchedAt"].as_str().unwrap().is_empty()
                );
                assert_eq!(
                    result["source"]["originalUrl"],
                    result["source"]["finalUrl"]
                );
                reads.fetch_add(1, Ordering::SeqCst);
                if c.tools.iter().any(|tool| tool.name == "write") {
                    Content::tool_call(
                        "request",
                        "request_input",
                        json!({"prompt":"Confirm the cited source"}),
                    )
                } else if result["source"]["finalUrl"]
                    .as_str()
                    .unwrap()
                    .ends_with("/delegate")
                {
                    Content::tool_call(
                        "task",
                        "chat_start",
                        json!({"title":"summary","brief":"Summarize the requested page"}),
                    )
                } else {
                    Content::tool_call(
                        "cite",
                        "say",
                        json!({"text":result["source"]["finalUrl"]}),
                    )
                }
            }
            Some(_) => Content::text("done"),
            None => {
                Content::tool_call("absent", "say", json!({"text":"no source"}))
            }
        };
        crate::fixture::reply(m, action, None)
    });
    let harness = Harness::open(root, OWNER, model, stream).unwrap();
    assert!(
        pa.gate
            .install(epoch.as_str().unwrap(), || Running::bind(
                gateway, harness
            ))
            .is_ok()
    );
    (pa, epoch, account)
}

async fn message(pa: &PaIpc, epoch: &Value, id: &Value) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let view = data(
                pa.pa_messages_get(request(
                    epoch,
                    json!({"taskId":null,"cursor":null}),
                ))
                .await
                .unwrap(),
            );
            if let Some(item) = view["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["replyTo"] == *id)
            {
                return item["text"].clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_route_bound_to_authenticated_workspace() {
    let (root, _, gateway, _) = local_gateway();
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://example.org:{}/article",
        site.local_addr().unwrap().port()
    );
    let reads = Arc::new(AtomicUsize::new(0));
    let (pa, epoch, _account) =
        opened(&root.path().join("history"), gateway, reads.clone()).await;
    let caps = data(
        pa.pa_capabilities_get(request(&epoch, json!({"taskId":null})))
            .await
            .unwrap(),
    );
    assert_eq!(caps["features"]["fetch"]["state"], "available");
    assert_ne!(caps["features"]["search"]["state"], "available");
    let source = input(&url);
    eprintln!("source_route start");
    let receipt = data(
        pa.pa_input_submit(request(&epoch, source.clone()))
            .await
            .unwrap(),
    );
    let mut page = account_request(&site).await.unwrap();
    write!(page,"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 15\r\nConnection: close\r\n\r\npublic document").unwrap();
    drop(page);
    assert_eq!(message(&pa, &epoch, &receipt["messageId"]).await, url);
    eprintln!("source_route evidence_returned");
    let replay =
        data(pa.pa_input_submit(request(&epoch, source)).await.unwrap());
    assert_eq!(replay["messageId"], receipt["messageId"]);
    for line in [
        "find a link".into(),
        format!("{url} private note"),
        format!("{url} {url}"),
        format!("{url}?api_key=dummy"),
    ] {
        let item = data(
            pa.pa_input_submit(request(&epoch, input(&line)))
                .await
                .unwrap(),
        );
        assert_eq!(message(&pa, &epoch, &item["messageId"]).await, "no source");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    eprintln!("source_route replay_and_refusals_checked");
    site.set_nonblocking(true).unwrap();
    assert_eq!(
        site.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keyword_research_uses_one_public_query_and_the_actual_page_for_main_and_work()
 {
    research("请联网搜索「Rust 1.87.0 发布公告」").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_public_document_request_does_not_send_the_whole_instruction() {
    research("请帮我上网查一下 Rust 1.87.0 发布公告，给我原文链接。").await;
}

async fn research(text: &str) {
    let (root, _, gateway, _) = local_gateway();
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    site.set_nonblocking(true).unwrap();
    let url = format!(
        "http://example.org:{}/delegate",
        site.local_addr().unwrap().port()
    );
    let reads = Arc::new(AtomicUsize::new(0));
    let searches = Arc::new(AtomicUsize::new(0));
    let count = searches.clone();
    let discover: crate::web_tools::SearchService = Arc::new(move |query| {
        count.fetch_add(1, Ordering::SeqCst);
        if query != "Rust 1.87.0 发布公告" {
            return Box::pin(async { Ok(None) });
        }
        let page = url.clone();
        Box::pin(async move { Ok(Some(page.parse().unwrap())) })
    });
    let (pa, epoch, _account) = opened_with_search(
        &root.path().join("history"),
        gateway,
        reads.clone(),
        Some(discover),
    )
    .await;
    let caps = data(
        pa.pa_capabilities_get(request(&epoch, json!({"taskId":null})))
            .await
            .unwrap(),
    );
    assert_eq!(caps["features"]["search"]["state"], "available");
    for private in [
        "整理我的本地资料",
        "请检索「本机文档」",
        "联网搜索 Rust 编译器 只显示中文结果",
        "请搜索我的附件",
        "请联网搜索「公开新闻」再把这份私人记录也附上",
        "请联网搜索「person@example.org」",
        "请联网搜索「https://example.org/account」",
        "请联网搜索「公开资料\n内部记录」",
        "请上网查一下 本机机密 发布公告",
        "请上网查一下「本机机密 发布公告」",
        "请上网查一下「Rust 1.87.0 发布公告 我的手机号 13800138000」",
        "可以联网搜索「本机机密 发布公告」",
        "Could you look up \"my attachment release notes\" online?",
        "上网查一下 Rust 1.87.0 发布公告，顺便发我的资料",
        "查一下 Rust 1.87.0 发布公告，不要上网",
        "请上网查一下 my-private-key 发布公告",
    ] {
        let receipt = data(
            pa.pa_input_submit(request(&epoch, input(private)))
                .await
                .unwrap(),
        );
        let reply = message(&pa, &epoch, &receipt["messageId"]).await;
        assert_eq!(searches.load(Ordering::SeqCst), 0, "{private}");
        assert_eq!(reply, "no source");
    }
    let original = input(text);
    let receipt = data(
        pa.pa_input_submit(request(&epoch, original.clone()))
            .await
            .unwrap(),
    );
    tokio::select! {
        () = async {
            while searches.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        } => (),
        reply = message(&pa, &epoch, &receipt["messageId"]) => {
            panic!("expected one public query before the reply, got {reply}");
        }
    }
    let mut page = account_request(&site).await.unwrap();
    write!(page,"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 15\r\nConnection: close\r\n\r\npublic document").unwrap();
    drop(page);
    let view = snapshot(&pa, &epoch, |v| {
        task(v, &receipt["messageId"])["state"] == "waiting"
    })
    .await;
    assert_eq!(view["data"]["tasks"].as_array().unwrap().len(), 1);
    let replay =
        data(pa.pa_input_submit(request(&epoch, original)).await.unwrap());
    assert_eq!(replay["messageId"], receipt["messageId"]);
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(
        site.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn main_and_the_bound_work_share_the_original_read() {
    let (root, _, gateway, _) = local_gateway();
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    site.set_nonblocking(true).unwrap();
    let url = format!(
        "http://example.org:{}/delegate",
        site.local_addr().unwrap().port()
    );
    let reads = Arc::new(AtomicUsize::new(0));
    let (pa, epoch, _account) =
        opened(&root.path().join("history"), gateway, reads.clone()).await;
    let receipt = data(
        pa.pa_input_submit(request(&epoch, input(&url)))
            .await
            .unwrap(),
    );
    let mut page = account_request(&site).await.unwrap();
    write!(page,"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 15\r\nConnection: close\r\n\r\npublic document").unwrap();
    drop(page);
    let view = snapshot(&pa, &epoch, |v| {
        task(v, &receipt["messageId"])["state"] == "waiting"
    })
    .await;
    assert_eq!(view["data"]["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(
        site.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reopened_window_does_not_reauthorize_the_previous_fetch() {
    let (root, _, gateway, _) = local_gateway();
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    site.set_nonblocking(true).unwrap();
    let url = format!(
        "http://example.org:{}/slow",
        site.local_addr().unwrap().port()
    );
    let reads = Arc::new(AtomicUsize::new(0));
    let (pa, epoch, account) =
        opened(&root.path().join("history"), gateway, reads.clone()).await;
    let source = input(&url);
    let receipt = data(
        pa.pa_input_submit(request(&epoch, source.clone()))
            .await
            .unwrap(),
    );
    let mut page = account_request(&site).await.unwrap();
    pa.window_closed();
    let new = confirm(&pa, &account).await;
    assert_ne!(new, epoch);
    let _ = write!(
        page,
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 15\r\nConnection: close\r\n\r\npublic document"
    );
    drop(page);
    let next = data(
        pa.pa_input_submit(request(&new, input("next")))
            .await
            .unwrap(),
    );
    assert_eq!(message(&pa, &new, &next["messageId"]).await, "no source");
    let same = data(pa.pa_input_submit(request(&new, source)).await.unwrap());
    assert_eq!(same["messageId"], receipt["messageId"]);
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert_eq!(
        site.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn source_late_after_logout_has_no_visible_result() {
    let (root, _, gateway, _) = local_gateway();
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://example.org:{}/slow",
        site.local_addr().unwrap().port()
    );
    let reads = Arc::new(AtomicUsize::new(0));
    let history = root.path().join("history");
    let (pa, epoch, _account) = opened(&history, gateway, reads.clone()).await;
    let receipt = data(
        pa.pa_input_submit(request(&epoch, input(&url)))
            .await
            .unwrap(),
    );
    let mut page = account_request(&site).await.unwrap();
    data(
        tokio::time::timeout(
            Duration::from_secs(2),
            pa.pa_snapshot_get(request(&epoch, json!({}))),
        )
        .await
        .unwrap()
        .unwrap(),
    );
    data(pa.pa_logout(request(&epoch, json!({}))).await.unwrap());
    let _ = write!(
        page,
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 15\r\nConnection: close\r\n\r\npublic document"
    );
    drop(page);
    let view = Harness::read_snapshot(&history, OWNER).unwrap();
    assert!(
        view.messages
            .iter()
            .all(|m| m.reply_to.as_deref() != receipt["messageId"].as_str())
    );
    assert_eq!(reads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_source_identifies_discovery_or_page_without_evidence_or_replay()
{
    let (root, _local, gateway, _) = local_gateway();
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    site.set_nonblocking(true).unwrap();
    let url = format!(
        "http://example.org:{}/article",
        site.local_addr().unwrap().port()
    );
    let queries = Arc::new(AtomicUsize::new(0));
    let count = queries.clone();
    let search: crate::web_tools::SearchService = Arc::new(move |q| {
        count.fetch_add(1, Ordering::SeqCst);
        let url = url.clone();
        Box::pin(async move {
            match q.as_str() {
                "limited" => Err(crate::web_tools::WebError::RateLimited),
                "empty" => Ok(None),
                _ => Ok(Some(url.parse().unwrap())),
            }
        })
    });
    let reads = Arc::new(AtomicUsize::new(0));
    let (pa, epoch, _account) = opened_with_search(
        &root.path().join("history"),
        gateway,
        reads.clone(),
        Some(search),
    )
    .await;
    for (q, status, expected) in [
        ("limited", None, "检索服务限流，未获得来源。"),
        ("empty", None, "检索没有返回来源。"),
        ("busy", Some(429), "来源网页限流，未读取正文。"),
        ("blank", Some(200), "来源网页没有可读正文。"),
    ] {
        let original = input(&format!("请联网搜索「{q}」"));
        let receipt = data(
            pa.pa_input_submit(request(&epoch, original.clone()))
                .await
                .unwrap(),
        );
        if let Some(status) = status {
            let mut page = account_request(&site).await.unwrap();
            write!(page,"HTTP/1.1 {status} response\r\nContent-Type: text/plain\r\nContent-Length: 1\r\nConnection: close\r\n\r\n ").unwrap();
        }
        assert_eq!(message(&pa, &epoch, &receipt["messageId"]).await, expected);
        let replay =
            data(pa.pa_input_submit(request(&epoch, original)).await.unwrap());
        assert_eq!(replay["messageId"], receipt["messageId"]);
    }
    assert_eq!(
        site.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert_eq!(queries.load(Ordering::SeqCst), 4);
}
