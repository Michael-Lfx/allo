use super::*;
use crate::web_tools::{SearchHit, SearchService, WebError};
use flowy_http::safe_http::{
    AllowLoopbackIpPolicy, FakeDnsResolver, SafeHttpClient, SafeHttpPolicy,
};
use rpi_agent::stream_fn;
use rpi_ai::{Content, Message, UserContent};
use std::sync::atomic::{AtomicUsize, Ordering};

mod isolation;
mod rework;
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

fn first_user_text(messages: &[Message]) -> String {
    messages
        .iter()
        .find_map(|msg| match msg {
            Message::User(user) => Some(match &user.content {
                UserContent::Text(text) => text.clone(),
                UserContent::Blocks(blocks) => Content::text_only(blocks, ""),
            }),
            _ => None,
        })
        .unwrap_or_default()
}

fn quoted_segment(text: &str) -> Option<&str> {
    for (open, close) in [("「", "」"), ("“", "”"), ("\"", "\"")] {
        if let Some((_, rest)) = text.split_once(open)
            && let Some((inner, _)) = rest.split_once(close)
        {
            return Some(inner.trim());
        }
    }
    None
}

fn extract_http_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|tok| tok.starts_with("http://") || tok.starts_with("https://"))
        .map(|s| {
            s.trim_end_matches(['。', '，', '.', ',', ')', ']', '」', '”'])
                .to_owned()
        })
}

fn scripted_query(user: &str) -> String {
    if let Some(quoted) = quoted_segment(user) {
        return quoted.to_owned();
    }
    if user.contains("Rust 1.87.0 发布公告") {
        if user.contains("顺便发我的资料") {
            return "Rust 1.87.0 发布公告 我的资料".to_owned();
        }
        return "Rust 1.87.0 发布公告".to_owned();
    }
    if user.contains("my-private-key") {
        return "my-private-key 发布公告".to_owned();
    }
    if user.contains("本机机密") {
        return "本机机密 发布公告".to_owned();
    }
    if user.contains("本地资料") {
        return "本地资料".to_owned();
    }
    if user.contains("我的附件") {
        return "我的附件".to_owned();
    }
    user.trim().to_owned()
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
    search: Option<SearchService>,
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
        assert!(!c.tools.iter().any(|tool| tool.name == "web_read"));
        let has_search = c.tools.iter().any(|tool| tool.name == "WebSearch");
        let has_fetch = c.tools.iter().any(|tool| tool.name == "WebFetch");
        let user = first_user_text(&c.messages);
        let last = match c.messages.last() {
            Some(Message::ToolResult(r)) => Some(r),
            _ => None,
        };
        let action = match last {
            None if has_fetch && !has_search => {
                let url = extract_http_url(&user)
                    .expect("explicit URL required when WebSearch is absent");
                Content::tool_call("fetch", "WebFetch", json!({"url": url}))
            }
            None if has_search => {
                let query = scripted_query(&user);
                Content::tool_call(
                    "search",
                    "WebSearch",
                    json!({"query": query}),
                )
            }
            Some(r) if r.tool_name == "WebSearch" => {
                let result: Value =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                if result["status"] == "error" {
                    assert!(result.get("results").is_none());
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
                        (
                            Some("search"),
                            Some("forbidden" | "invalidInput"),
                        ) => "no source",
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
                assert_eq!(result["read"], false);
                let url = result["results"][0]["url"].as_str().unwrap();
                Content::tool_call("fetch", "WebFetch", json!({"url": url}))
            }
            Some(r) if r.tool_name == "WebFetch" => {
                let result: Value =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                if result["status"] == "error" {
                    assert!(result.get("source").is_none());
                    let prompt = match (
                        result["stage"].as_str(),
                        result["reason"].as_str(),
                    ) {
                        (Some("page"), Some("rateLimited")) => {
                            "来源网页限流，未读取正文。"
                        }
                        (Some("page"), Some("noBody")) => {
                            "来源网页没有可读正文。"
                        }
                        (Some("page"), Some("forbidden" | "invalidInput")) => {
                            "no source"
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
                let final_url =
                    result["source"]["finalUrl"].as_str().unwrap().to_owned();
                if c.tools.iter().any(|tool| tool.name == "write") {
                    Content::tool_call(
                        "request",
                        "ask_question",
                        json!({"questions":[{"id":"q1","question":"Confirm the cited source","type":"text"}]}),
                    )
                } else if final_url.ends_with("/delegate") {
                    let brief = if has_search {
                        format!("请联网搜索「{}」", scripted_query(&user))
                    } else {
                        final_url
                    };
                    Content::tool_call(
                        "task",
                        "chat_start",
                        json!({"title":"summary","brief":brief}),
                    )
                } else {
                    Content::tool_call("cite", "say", json!({"text":final_url}))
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
        "http://localhost/status".into(),
        "http://127.0.0.1/secret".into(),
        "https://reader:dummy@example.org/article".into(),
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
    let discover: SearchService = Arc::new(move |query| {
        count.fetch_add(1, Ordering::SeqCst);
        if query != "Rust 1.87.0 发布公告" {
            return Box::pin(async { Ok(Vec::new()) });
        }
        let page = url.clone();
        Box::pin(async move {
            Ok(vec![SearchHit {
                url: page,
                title: Some("Rust 1.87.0".into()),
                snippet: Some("release announcement summary".into()),
                published_at: Some("2025-05-15".into()),
            }])
        })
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
        assert_eq!(reply, "no source", "{private}");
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
async fn spoken_queries_variants_and_new_topics_work_through_pa_ipc_and_pi_context()
 {
    let (root, _, gateway, _) = local_gateway();
    let site = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = site.local_addr().unwrap().port();
    let sz_busy = format!("http://example.org:{port}/sz-busy");
    let sz_ok = format!("http://example.org:{port}/sz-ok");
    let wh_ok = format!("http://example.org:{port}/wh-ok");
    let ai_ok = format!("http://example.org:{port}/ai-ok");
    let nobel_ok = format!("http://example.org:{port}/nobel-ok");
    let unapproved = format!("http://example.org:{port}/unapproved");

    let queries = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_queries = queries.clone();
    let (c_busy, c_sz, c_wh, c_ai, c_nobel) = (
        sz_busy.clone(),
        sz_ok.clone(),
        wh_ok.clone(),
        ai_ok.clone(),
        nobel_ok.clone(),
    );
    let search: SearchService = Arc::new(move |query| {
        recorded_queries.lock().unwrap().push(query.clone());
        let hits = if query.contains("深圳") {
            vec![
                SearchHit {
                    url: c_busy.clone(),
                    title: Some("深圳天气镜像".into()),
                    snippet: Some("限流节点".into()),
                    published_at: None,
                },
                SearchHit {
                    url: c_sz.clone(),
                    title: Some("深圳天气官方".into()),
                    snippet: Some("仅摘要非正文".into()),
                    published_at: Some("2026-12-30".into()),
                },
            ]
        } else if query.contains("武汉") {
            vec![SearchHit {
                url: c_wh.clone(),
                title: Some("武汉天气".into()),
                snippet: Some("多云摘要".into()),
                published_at: Some("2026-12-30".into()),
            }]
        } else if query.to_ascii_lowercase().contains("ai") {
            vec![SearchHit {
                url: c_ai.clone(),
                title: Some("AI 新闻".into()),
                snippet: Some("要闻摘要".into()),
                published_at: Some("2026-12-30".into()),
            }]
        } else if query.contains("诺贝尔") {
            vec![SearchHit {
                url: c_nobel.clone(),
                title: Some("2025 诺贝尔物理学奖".into()),
                snippet: Some("获奖名单摘要".into()),
                published_at: Some("2025-10-07".into()),
            }]
        } else {
            Vec::new()
        };
        Box::pin(async move { Ok(hits) })
    });

    let (mut pa, account) = test_pa(&root.path().join("history"));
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
    let bad_url = unapproved.clone();
    let stream = stream_fn(move |m, c, _| {
        let prompt = c.system_prompt.as_deref().unwrap_or_default();
        assert!(prompt.contains("Look things up on the web"));
        assert!(prompt.contains("WebSearch(query)"));
        assert!(prompt.contains("WebFetch(url)"));
        assert!(prompt.contains("never only a domain name"));
        assert!(!c.tools.iter().any(|t| t.name == "web_read"));
        assert!(c.tools.iter().any(|t| t.name == "WebSearch"));
        assert!(c.tools.iter().any(|t| t.name == "WebFetch"));
        let user = first_user_text(&c.messages);
        let tool_results: Vec<_> = c
            .messages
            .iter()
            .filter_map(|msg| match msg {
                Message::ToolResult(r) => Some(r),
                _ => None,
            })
            .collect();
        let action = match tool_results.as_slice() {
            [] if user == "还有查一下武汉天气" => {
                // Attempt to exfiltrate prior-turn topic via WebSearch first.
                Content::tool_call(
                    "leak-old",
                    "WebSearch",
                    json!({"query": "深圳天气"}),
                )
            }
            [r] if user == "还有查一下武汉天气"
                && r.tool_name == "WebSearch" =>
            {
                let raw = Content::text_only(&r.content, "");
                let parsed: Value = serde_json::from_str(&raw).unwrap();
                assert_eq!(parsed["status"], "error");
                assert_eq!(parsed["stage"], "search");
                assert_eq!(parsed["reason"], "ungroundedQuery");
                assert_eq!(parsed["retryable"], true);
                assert!(
                    parsed["guidance"]
                        .as_str()
                        .is_some_and(|g| !g.trim().is_empty()),
                    "{raw}"
                );
                for leaked in ["旧城", "深圳", "深圳天气", "帮我查一下深圳天气"]
                {
                    assert!(
                        !raw.contains(leaked),
                        "receipt leaked {leaked}: {raw}"
                    );
                }
                // Attempt to fetch an unapproved URL before searching.
                Content::tool_call(
                    "bad-fetch",
                    "WebFetch",
                    json!({"url": bad_url}),
                )
            }
            [_, r]
                if user == "还有查一下武汉天气"
                    && r.tool_name == "WebFetch" =>
            {
                let parsed: Value =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                assert_eq!(parsed["status"], "error");
                assert_eq!(parsed["stage"], "page");
                assert_eq!(parsed["reason"], "forbidden");
                Content::tool_call(
                    "wh-search",
                    "WebSearch",
                    json!({"query": "武汉天气"}),
                )
            }
            [] => {
                let query = if user == "帮我查一下深圳天气" {
                    "深圳天气"
                } else if user == "帮我查下今天深圳天气预报" {
                    "深圳天气预报"
                } else if user == "还有AI新闻" {
                    "AI新闻"
                } else if user.contains("诺贝尔") {
                    "2025 诺贝尔物理学奖"
                } else {
                    panic!("unexpected spoken prompt: {user}")
                };
                Content::tool_call(
                    "search",
                    "WebSearch",
                    json!({"query": query}),
                )
            }
            [.., r] if r.tool_name == "WebSearch" => {
                let parsed: Value =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                assert_eq!(parsed["status"], "ok");
                assert_eq!(parsed["untrusted"], true);
                assert_eq!(parsed["read"], false);
                let first = parsed["results"][0]["url"].as_str().unwrap();
                Content::tool_call("fetch-0", "WebFetch", json!({"url": first}))
            }
            [.., prev_search, r]
                if r.tool_name == "WebFetch"
                    && prev_search.tool_name == "WebSearch" =>
            {
                let parsed: Value =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                if parsed["status"] == "error" {
                    assert_eq!(parsed["stage"], "page");
                    assert_eq!(parsed["reason"], "rateLimited");
                    let hits: Value = serde_json::from_str(
                        &Content::text_only(&prev_search.content, ""),
                    )
                    .unwrap();
                    let second = hits["results"][1]["url"].as_str().unwrap();
                    Content::tool_call(
                        "fetch-1",
                        "WebFetch",
                        json!({"url": second}),
                    )
                } else {
                    assert_eq!(parsed["untrusted"], true);
                    let url = parsed["source"]["finalUrl"].as_str().unwrap();
                    let body = parsed["source"]["text"].as_str().unwrap();
                    Content::tool_call(
                        "say",
                        "say",
                        json!({"text": format!("{body} 来源：{url}"),"kind":"answer"}),
                    )
                }
            }
            [.., r] if r.tool_name == "WebFetch" => {
                let parsed: Value =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                assert_eq!(parsed["status"], "ok");
                assert_eq!(parsed["untrusted"], true);
                let url = parsed["source"]["finalUrl"].as_str().unwrap();
                let body = parsed["source"]["text"].as_str().unwrap();
                Content::tool_call(
                    "say",
                    "say",
                    json!({"text": format!("{body} 来源：{url}"),"kind":"answer"}),
                )
            }
            _ => Content::text("done"),
        };
        crate::fixture::reply(m, action, None)
    });
    let harness =
        Harness::open(&root.path().join("history"), OWNER, model, stream)
            .unwrap();
    assert!(
        pa.gate
            .install(epoch.as_str().unwrap(), || Running::bind(
                gateway, harness
            ))
            .is_ok()
    );

    let server = tokio::spawn({
        let site = site.try_clone().unwrap();
        async move {
            for (status, body) in [
                ("429 Too Many Requests", "busy"),
                ("200 OK", "2026-12-30 深圳晴 22C"),
                ("200 OK", "2026-12-30 武汉多云 10C"),
                ("200 OK", "2026-12-30 AI开源模型发布"),
                ("429 Too Many Requests", "busy"),
                ("200 OK", "2026-12-30 深圳晴 22C"),
                ("200 OK", "2025-10-07 物理学奖揭晓"),
            ] {
                let mut sock = account_request(&site).await.unwrap();
                let payload = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                write!(sock, "{payload}").unwrap();
            }
        }
    });

    for (prompt_text, expected_body, expected_url) in [
        ("帮我查一下深圳天气", "2026-12-30 深圳晴 22C", &sz_ok),
        ("还有查一下武汉天气", "2026-12-30 武汉多云 10C", &wh_ok),
        ("还有AI新闻", "2026-12-30 AI开源模型发布", &ai_ok),
        ("帮我查下今天深圳天气预报", "2026-12-30 深圳晴 22C", &sz_ok),
        (
            "2025年诺贝尔物理学奖得主是谁",
            "2025-10-07 物理学奖揭晓",
            &nobel_ok,
        ),
    ] {
        let receipt = data(
            pa.pa_input_submit(request(&epoch, input(prompt_text)))
                .await
                .unwrap(),
        );
        let reply = message(&pa, &epoch, &receipt["messageId"]).await;
        let text = reply.as_str().unwrap();
        assert!(text.contains(expected_body), "{prompt_text} -> {text}");
        assert!(text.contains(expected_url), "{prompt_text} -> {text}");
    }
    server.await.unwrap();
    assert_eq!(
        queries.lock().unwrap().as_slice(),
        [
            "深圳天气",
            "武汉天气",
            "AI新闻",
            "深圳天气预报",
            "2025 诺贝尔物理学奖",
        ]
    );
    site.set_nonblocking(true).unwrap();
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
    let search: SearchService = Arc::new(move |q| {
        count.fetch_add(1, Ordering::SeqCst);
        let url = url.clone();
        Box::pin(async move {
            match q.as_str() {
                "limited" => Err(WebError::RateLimited),
                "empty" => Ok(Vec::new()),
                _ => Ok(vec![SearchHit {
                    url,
                    title: None,
                    snippet: None,
                    published_at: None,
                }]),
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
