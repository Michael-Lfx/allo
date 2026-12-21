use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::timeout;

use super::*;
use crate::session::SessionOrigin;
use crate::tools::ToolDefinition;
use crate::types::{CancelToken, ToolExecutionResult};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn request(base_url: String) -> TurnRequest {
    TurnRequest {
        prompt: "read one source".into(),
        route: ModelRoute {
            provider: "test".into(),
            model: "read-model".into(),
            max_tokens: 512,
            context_window: 8192,
            base_url,
            ..ModelRoute::default()
        },
        max_turns: Some(2),
        read_only_tools: ["read_section".into()].into(),
        ..TurnRequest::default()
    }
}

async fn check(
    request: TurnRequest,
    permits: Arc<Semaphore>,
    valid: Arc<dyn Fn() -> bool + Send + Sync>,
    meter: Arc<Meter>,
) -> ReadRun {
    let ctx = ToolRunContext {
        signal: CancelToken::new(),
        agent_id: None,
        project_session_id: None,
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Unknown,
        output_root: None,
        artifact_delivery_available: false,
    };
    let registry = ToolRegistry::new();
    registry.register(Arc::new(ToolDefinition::new(
        "read_section", "one read",
        json!({"type":"object","properties":{},"additionalProperties":false}),
        |_, _| Box::pin(async {
            ToolExecutionResult::success_text("scoped text", Value::Null)
        }),
    ).with_read_only(true)));
    run(
        request,
        &registry,
        ctx,
        Some("test".into()),
        permits,
        valid,
        meter,
    )
    .await
}

#[tokio::test]
async fn refuses_unproven_or_excessive_request_before_dispatch() {
    let route = "http://127.0.0.1:1/v1";
    let mut cases: [_; 11] = std::array::from_fn(|_| request(route.into()));
    cases[0].route.context_window = 0;
    cases[1].route.max_tokens = 0;
    cases[2].route.max_tokens = 513;
    cases[3].max_turns = Some(3);
    cases[4].route.base_url = "http://example.invalid/v1".into();
    cases[5].route.base_url.push_str("?private=1");
    cases[6].prompt = "x".repeat(50_000);
    cases[7].route.supports_vision = true;
    cases[8].prompt_images.push(ContentBlock::Image {
        path: "unread.png".into(),
        mime_type: "image/png".into(),
        display_name: "unread".into(),
        byte_len: 1,
        width: None,
        height: None,
        sha256: None,
    });
    cases[9].route.session_id = Some("private".into());
    cases[10].prompt = "\"".repeat(4096);
    for item in cases {
        let result = check(
            item,
            Arc::new(Semaphore::new(1)),
            Arc::new(|| true),
            Arc::default(),
        )
        .await;
        assert!(result.answer.is_none());
        assert_eq!(result.requests, 0);
    }
}

#[tokio::test]
async fn queued_revocation_and_stop_never_dispatch() -> TestResult {
    for stop in [false, true] {
        let req = request("http://127.0.0.1:1/v1".into());
        let signal = req.signal.clone();
        let valid = Arc::new(AtomicBool::new(true));
        let proof = valid.clone();
        let permits = Arc::new(Semaphore::new(0));
        let meter = Arc::<Meter>::default();
        let job = check(
            req,
            permits.clone(),
            Arc::new(move || proof.load(Ordering::Acquire)),
            meter.clone(),
        );
        tokio::pin!(job);
        tokio::select! {
            _ = &mut job => panic!("unexpected early exit"),
            result = timeout(Duration::from_secs(5), async {
                while meter.stats().1 == 0 { tokio::task::yield_now().await; }
            }) => result?,
        }
        assert_eq!(meter.stats(), (0, 1, 0, 0));
        if stop {
            signal.cancel();
        } else {
            valid.store(false, Ordering::Release);
            permits.add_permits(1);
        }
        let result = timeout(Duration::from_secs(5), job).await?;
        assert_eq!(result.requests, 0);
        assert!(result.answer.is_none());
        assert_eq!(permits.available_permits(), usize::from(!stop));
        assert_eq!(meter.stats(), (0, 0, 0, 0));
    }
    Ok(())
}

#[tokio::test]
async fn permit_stays_until_inner_producer_exits_even_after_waiter_abort()
-> TestResult {
    let permits = Arc::new(Semaphore::new(1));
    let (entered, ready) = tokio::sync::oneshot::channel();
    let (release, exit) = std::sync::mpsc::channel::<()>();
    let meter = Arc::<Meter>::default();
    let task = tokio::spawn(isolated(
        permits.clone().acquire_owned().await?,
        meter.clone(),
        async move {
            // Same unjoined-spawn shape as the provider. The request itself has
            // returned, but teardown of the producing runtime must still wait.
            drop(tokio::task::spawn_blocking(move || {
                let _ = entered.send(());
                let _ = exit.recv_timeout(Duration::from_secs(10));
            }));
        },
    ));
    timeout(Duration::from_secs(5), ready).await??;
    assert!(!task.is_finished());
    task.abort();
    assert!(task.await.is_err());
    assert_eq!(permits.available_permits(), 0);
    assert_eq!(meter.stats().0, 1);
    release.send(())?;
    drop(timeout(Duration::from_secs(5), permits.acquire()).await??);
    assert_eq!(permits.available_permits(), 1);
    assert_eq!(meter.stats().0, 0);
    Ok(())
}

fn call(arguments: &str) -> String {
    let message = json!({
        "choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"id":"invoke","type":"function",
            "function":{"name":"read_section","arguments":arguments}
        }]},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":9,"completion_tokens":1}
    });
    format!("data: {message}\n\ndata: [DONE]\n\n")
}

async fn read_payload(
    mut request: BufReader<&mut tokio::net::TcpStream>,
    mut line: String,
) -> TestResult<Value> {
    let mut size = 0;
    loop {
        line.clear();
        if request.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        if let Some(n) =
            line.to_ascii_lowercase().strip_prefix("content-length:")
        {
            size = n.trim().parse()?;
        }
    }
    let mut bytes = vec![0; size];
    request.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn exchange(
    replies: &[(&str, &str)],
    completions: u64,
) -> TestResult<ReadRun> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1", listener.local_addr()?);
    let permits = Arc::new(Semaphore::new(1));
    let meter = Arc::<Meter>::default();
    let job = check(
        request(url.clone()),
        permits.clone(),
        Arc::new(|| true),
        meter.clone(),
    );
    tokio::pin!(job);
    let mut posts = 0;
    let result = loop {
        let (mut stream, _) = tokio::select! {
            result = &mut job => break result,
            accepted = listener.accept() => accepted?,
        };
        let mut request = BufReader::new(&mut stream);
        let mut line = String::new();
        request.read_line(&mut line).await?;
        assert!(line.starts_with("POST /v1/chat/completions "));
        let (status, body) = replies.get(posts).ok_or("unexpected POST")?;
        posts += 1;
        assert_eq!(meter.stats().0, 1);
        let payload = read_payload(request, line).await?;
        assert_eq!(payload["max_tokens"], 512);
        assert_eq!(payload["tools"][0]["function"]["name"], "read_section");
        let returned = payload["messages"]
            .as_array()
            .ok_or("missing messages")?
            .iter()
            .find(|m| m["role"] == "tool");
        if posts == 1 {
            assert!(returned.is_none());
        } else {
            let returned = returned.ok_or("missing result")?;
            assert_eq!(returned["tool_call_id"], "invoke");
            assert_eq!(returned["content"], "scoped text");
        }
        assert!(!payload.to_string().contains("image_url"));
        if !status.is_empty() {
            let reply = format!(
                "HTTP/1.1 {status}\r\nLocation: {url}/again\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await?;
        }
    };
    assert_eq!(posts, replies.len());
    assert_eq!(result.requests as usize, posts);
    assert_eq!(meter.tokens(), (result.input_tokens, result.output_tokens));
    assert_eq!(meter.completions(), completions);
    assert_eq!(
        meter.stats(),
        (
            0,
            0,
            u64::from(result.requests),
            u64::from(result.unknown_usage)
        )
    );
    assert_eq!(permits.available_permits(), 1);
    Ok(result)
}

#[tokio::test]
async fn errors_redirects_and_disconnect_never_retry() -> TestResult {
    for status in ["429 Busy", "503 Unavailable", "307 Redirect", ""] {
        let result = timeout(
            Duration::from_secs(5),
            exchange(&[(status, "private")], 0),
        )
        .await??;
        assert!(result.answer.is_none());
        assert_eq!(result.unknown_usage, 1);
    }
    Ok(())
}

#[tokio::test]
async fn capped_terminal_and_usage_include_cached_tokens() -> TestResult {
    for (reason, output, chars, accepted) in [
        ("stop", 0, 2, true),
        ("stop", 1, 2, true),
        ("stop", 513, 2, false),
        ("stop", 1, 32_768, false),
        ("length", 1, 2, false),
    ] {
        let mut chunk = json!({"choices":[{"index":0,"delta":{"content":"a".repeat(chars)},"finish_reason": reason}]});
        if output > 0 {
            chunk["usage"] = json!({"prompt_tokens":23,"prompt_tokens_details":{"cached_tokens":12},"completion_tokens":output});
        }
        let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
        let result = timeout(
            Duration::from_secs(5),
            exchange(
                &[("200 OK", &call("{}")), ("200 OK", &body)],
                if chars > 16_384 { 1 } else { 2 },
            ),
        )
        .await??;
        assert_eq!(
            result.answer.as_deref(),
            accepted.then_some("aa"),
            "{reason}/{output}/{chars}"
        );
        assert!(!format!("{result:?}").contains("aa"));
        assert_eq!(
            result.unknown_usage,
            u32::from(output == 0 || chars > 16_384)
        );
        assert_eq!(result.input_tokens, if output > 0 { 32 } else { 9 });
        assert_eq!(result.output_tokens, output + 1);
    }
    Ok(())
}

#[tokio::test]
async fn only_complete_empty_object_arguments_may_trigger_read() -> TestResult {
    for args in ["", "{", "{}", r#"{"path":"other"}"#] {
        let first = call(args);
        let mut replies = vec![("200 OK", first.as_str())];
        if args == "{}" {
            // A second tool call in the final turn must fail closed.
            replies.push(("200 OK", first.as_str()));
        }
        let result = timeout(
            Duration::from_secs(5),
            exchange(&replies, replies.len() as u64),
        )
        .await??;
        assert!(result.answer.is_none());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum StopAt {
    BeforeHeaders,
    InDelta,
    AfterDone,
}

async fn hold_cleanup(stage: StopAt) -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let req = request(format!("http://{}/v1", listener.local_addr()?));
    let signal = req.signal.clone();
    let permits = Arc::new(Semaphore::new(1));
    let meter = Arc::<Meter>::default();
    let observer = meter.clone();
    let (release, exit) = std::sync::mpsc::channel::<()>();
    let exit = std::sync::Mutex::new(Some(exit));
    // Register a last blocking resource in the same runtime that owns
    // the real HTTP producer. Inject nothing into the provider or stream.
    let proof = Arc::new(move || {
        if observer.stats().0 == 1
            && let Some(exit) = exit.lock().unwrap().take()
        {
            drop(tokio::task::spawn_blocking(move || {
                let _ = exit.recv_timeout(Duration::from_secs(15));
            }));
        }
        true
    });
    let task = tokio::spawn(check(req, permits.clone(), proof, meter.clone()));
    let (mut stream, _) = listener.accept().await?;
    let payload =
        read_payload(BufReader::new(&mut stream), String::new()).await?;
    assert_eq!(payload["model"], "read-model");
    assert_eq!(meter.stats(), (1, 0, 1, 1));
    match stage {
        StopAt::BeforeHeaders => (),
        StopAt::InDelta => {
            let prefix = call("{");
            let first = prefix.split("data: [DONE]").next().ok_or("delta")?;
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{first}").as_bytes()).await?;
            meter.received_delta.notified().await;
        }
        StopAt::AfterDone => {
            let body = call("{}");
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await?;
            meter.cleaning.notified().await;
        }
    }
    signal.cancel();
    if !matches!(stage, StopAt::AfterDone) {
        meter.cleaning.notified().await;
    }
    assert_eq!(permits.available_permits(), 0);
    assert_eq!(meter.stats().0, 1);
    assert!(!task.is_finished());
    release.send(())?;
    let result = task.await?;
    assert!(result.answer.is_none());
    assert_eq!(result.requests, 1);
    let unknown = u32::from(!matches!(stage, StopAt::AfterDone));
    assert_eq!(result.unknown_usage, unknown);
    assert_eq!(meter.stats(), (0, 0, 1, u64::from(unknown)));
    assert_eq!(meter.tokens(), if unknown == 0 { (9, 1) } else { (0, 0) });
    assert_eq!(
        meter.completions(),
        u64::from(matches!(stage, StopAt::AfterDone))
    );
    assert_eq!(permits.available_permits(), 1);
    Ok(())
}

#[tokio::test]
async fn cancellation_waits_for_last_resource_before_headers_in_delta_and_after_done()
-> TestResult {
    for stage in [StopAt::BeforeHeaders, StopAt::InDelta, StopAt::AfterDone] {
        timeout(Duration::from_secs(8), hold_cleanup(stage)).await??;
    }
    Ok(())
}
