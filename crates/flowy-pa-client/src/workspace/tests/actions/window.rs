//! Drive the public application methods and an actual Main turn in the same
//! temporary workspace. Only the account and model streams are controlled.
use super::super::{brief, catalog};
use super::*;
use std::io::BufRead;
use tokio::sync::Notify;

#[derive(Default)]
struct Trace {
    tools: Mutex<Vec<Value>>,
    work: Mutex<Vec<Value>>,
    attempts: Mutex<Vec<Value>>,
    main_attempts: std::sync::atomic::AtomicUsize,
    ready: Notify,
    resume: Arc<Notify>,
}

#[derive(Copy, Clone, PartialEq, Debug)]
enum Mode {
    Single,
    Repeat,
    Withdraw,
    Forge,
    Spoken,
    UnknownTask,
}

fn main_stream(trace: Arc<Trace>, mode: Mode) -> rpi_agent::StreamFn {
    let fallback = crate::fixture::sample().1;
    stream_fn(move |m, c, opts| {
        if !c.tools.iter().any(|t| t.name == "chat_start")
            || !c.tools.iter().any(|t| t.name == "list_actions")
        {
            return fallback(m, c, opts);
        }
        trace
            .main_attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let invoke = |id: &str| {
            let args = if mode == Mode::Forge {
                json!({"actor":"user","inputId":key()})
            } else {
                json!({})
            };
            Content::tool_call(
                id,
                "execute_action",
                json!({"action_name":GENERATE,"json_args":args}),
            )
        };
        let mut held = None;
        let next = if let Some(Message::ToolResult(r)) = c.messages.last() {
            let output = Content::text_only(&r.content, "");
            let value = serde_json::from_str::<Value>(&output)
                .unwrap_or(Value::String(output));
            let mut tools = trace.tools.lock().unwrap();
            tools.push(
                json!({"tool":r.tool_name,"error":r.is_error,"value":value}),
            );
            match r.tool_name.as_str() {
                "say" if mode == Mode::Spoken => invoke("late"),
                "chat_send" if mode == Mode::UnknownTask => {
                    invoke("unresolved")
                }
                "list_actions" => Content::tool_call(
                    "find",
                    "search_actions",
                    json!({"query":"generate"}),
                ),
                "search_actions" => Content::tool_call(
                    "read",
                    "read_action",
                    json!({"action_name":GENERATE}),
                ),
                "read_action" => {
                    if mode == Mode::Withdraw {
                        trace.ready.notify_one();
                        held = Some(trace.resume.clone());
                    }
                    invoke("write")
                }
                "execute_action"
                    if mode == Mode::Repeat
                        && tools
                            .iter()
                            .filter(|t| t["tool"] == "execute_action")
                            .count()
                            == 1 =>
                {
                    invoke("repeat")
                }
                "execute_action" => Content::tool_call(
                    "finish",
                    "say",
                    json!({"text": if r.is_error {"未确认生成。"} else {"正在核实晨报。"}}),
                ),
                _ => Content::text("done"),
            }
        } else {
            match mode {
                Mode::Spoken => Content::tool_call(
                    "ask",
                    "say",
                    json!({"kind":"clarification","text":"请确认是哪一项。"}),
                ),
                Mode::UnknownTask => Content::tool_call(
                    "not_found",
                    "chat_send",
                    json!({"task":key(),"message":"需要核实"}),
                ),
                _ => Content::tool_call("list", "list_actions", json!({})),
            }
        };
        crate::fixture::reply(m, next, held)
    })
}

struct Window {
    pa: Arc<PaIpc>,
    epoch: Value,
    running: Arc<Running>,
    trace: Arc<Trace>,
    account: TcpListener,
    _wire: TcpListener,
    _root: tempfile::TempDir,
}

impl Window {
    async fn open(seed: bool, mode: Mode) -> Self {
        let (root, wire, gateway, _) = local_gateway();
        let path = root.path().join("app-page");
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let (pa, epoch) = catalog::signed_in(&path, &account, true).await;
        let trace = Arc::new(Trace::default());
        let h = Harness::open(
            &path,
            OWNER,
            crate::fixture::sample().0,
            main_stream(trace.clone(), mode),
        )
        .unwrap();
        let source = if seed {
            Some(brief::wait_for_question(&h).await)
        } else {
            None
        };
        let evidence = trace.clone();
        h.register_work_resolver(Arc::new(move |id, revision, _| {
            let task = json!({"taskId":id,"revision":revision.to_string()});
            evidence.work.lock().unwrap().push(task.clone());
            let evidence = evidence.clone();
            let response = json!([source
                .as_ref()
                .expect("work requires a genuine source")])
            .to_string();
            Ok((
                crate::fixture::sample().0,
                stream_fn(move |m, c, _| {
                    assert!(c.tools.is_empty(), "private Work acquired tools");
                    evidence.attempts.lock().unwrap().push(task.clone());
                    crate::fixture::reply(
                        m,
                        Content::text(response.clone()),
                        None,
                    )
                }),
            ))
        }))
        .unwrap();
        let running = pa
            .gate
            .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
            .unwrap_or_else(|_| panic!("controlled window could not bind"));
        Self {
            pa,
            epoch,
            running,
            trace,
            account,
            _wire: wire,
            _root: root,
        }
    }

    fn stats(&self) -> Value {
        let keys = self
            .running
            .harness
            .app_store("morning-brief")
            .unwrap()
            .transaction(|tx| tx.list("op/", None, 100))
            .unwrap()
            .into_iter()
            .map(|(k, _)| k)
            .collect::<Vec<_>>();
        json!({"operations":keys, "tools":*self.trace.tools.lock().unwrap(),
            "privateWork":*self.trace.work.lock().unwrap(),
            "modelAttempts":*self.trace.attempts.lock().unwrap(),
            "mainAttempts":self.trace.main_attempts.load(std::sync::atomic::Ordering::SeqCst),
            "gatewayRequests":self.running.gateway.requests()})
    }

    async fn command(&self, name: &str, body: Value) -> Result<Value, String> {
        let pa = &self.pa;
        match name {
            "pa_brief_settings_get" => pa.pa_brief_settings_get(body).await,
            "pa_brief_settings_save" => pa.pa_brief_settings_save(body).await,
            "pa_brief_history" => pa.pa_brief_history(body).await,
            "pa_brief_generate" => pa.pa_brief_generate(body).await,
            "pa_brief_get" => pa.pa_brief_get(body).await,
            "pa_schedules_get" => pa.pa_schedules_get(body).await,
            "pa_schedule_save" => pa.pa_schedule_save(body).await,
            "pa_snapshot_get" => pa.pa_snapshot_get(body).await,
            "pa_messages_get" => pa.pa_messages_get(body).await,
            "pa_input_submit" => pa.pa_input_submit(body).await,
            _ => Err("unsupported controlled request".into()),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_does_not_preserve_a_withdrawn_grant_or_allow_a_forged_caller()
 {
    for mode in [Mode::Withdraw, Mode::Forge] {
        let w = Window::open(true, mode).await;
        let input = w.running.harness.submit("总结今天还要我处理的事").unwrap();
        if mode == Mode::Withdraw {
            tokio::time::timeout(
                Duration::from_secs(5),
                w.trace.ready.notified(),
            )
            .await
            .unwrap();
            brief::toggle(&w.pa, &w.epoch).await;
            w.trace.resume.notify_one();
        }
        // A rejected tool ends the turn. There is no further model call
        // with the tool result or an opportunity to retry the write.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = w.running.harness.snapshot().unwrap();
                let message =
                    snapshot.messages.iter().find(|m| m.id == input).unwrap();
                if message.status == "interrupted" {
                    let stats = w.stats();
                    assert_eq!(stats["mainAttempts"], 4, "{stats}");
                    assert_eq!(stats["tools"][2]["value"]["name"], GENERATE);
                    assert_eq!(stats["privateWork"], json!([]));
                    assert_eq!(stats["modelAttempts"], json!([]));
                    assert_eq!(stats["operations"], json!([]));
                    assert!(
                        !snapshot.messages.iter().any(|m| m.origin == "notice")
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "mode={mode:?} stats={} messages={:?}",
                w.stats(),
                w.running
                    .harness
                    .snapshot()
                    .unwrap()
                    .messages
                    .iter()
                    .map(|m| (&m.status, &m.text))
                    .collect::<Vec<_>>()
            )
        });
        w.account.set_nonblocking(true).unwrap();
        assert_eq!(
            w.account.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_main_tool_calls_share_the_user_key_and_private_work() {
    let w = Window::open(true, Mode::Repeat).await;
    let id = w.running.harness.submit("总结今天还要我处理的事").unwrap();
    let held = account_request(&w.account).await.unwrap();
    let page = w
        .command(
            "pa_brief_history",
            request(&w.epoch, json!({"cursor":null})),
        )
        .await
        .unwrap();
    assert_eq!(data(page)["items"], json!([]));
    catalog::catalog_reply(held, Some(1));
    tokio::time::timeout(Duration::from_secs(7), async {
        loop {
            let snapshot = w.running.harness.snapshot().unwrap();
            let input = snapshot.messages.iter().find(|m| m.id == id).unwrap();
            assert_ne!(input.status, "interrupted");
            if input.status == "done" {
                let receipt = data(
                    w.command(
                        "pa_brief_get",
                        request(&w.epoch, json!({"inputId":id})),
                    )
                    .await
                    .unwrap(),
                );
                if receipt["state"] == "published" {
                    // Publication can precede Main's final tool result.
                    let stats = w.stats();
                    let tools = stats["tools"].as_array().unwrap();
                    assert_eq!(
                        tools
                            .iter()
                            .map(|r| r["tool"].as_str().unwrap())
                            .collect::<Vec<_>>(),
                        [
                            "list_actions",
                            "search_actions",
                            "read_action",
                            "execute_action",
                            "execute_action",
                            "say"
                        ],
                        "{stats}"
                    );
                    assert_eq!(stats["mainAttempts"], 7);
                    assert!(
                        tools.iter().all(|v| v["error"] == false),
                        "{stats}"
                    );
                    for result in &tools[3..5] {
                        assert_eq!(result["value"]["inputId"], id);
                    }
                    let replies = snapshot
                        .messages
                        .iter()
                        .filter(|m| {
                            m.origin == "main"
                                && m.reply_to.as_deref() == Some(id.as_str())
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(replies.len(), 1);
                    assert_eq!(tools[5]["value"]["posted"], replies[0].id);
                    assert_eq!(
                        stats["operations"],
                        json!([format!("op/manual/{id}")])
                    );
                    assert_eq!(
                        stats["privateWork"].as_array().unwrap().len(),
                        1
                    );
                    assert_eq!(stats["modelAttempts"], stats["privateWork"]);
                    let page = data(
                        w.command(
                            "pa_brief_history",
                            request(&w.epoch, json!({"cursor":null})),
                        )
                        .await
                        .unwrap(),
                    );
                    assert_eq!(page["items"], json!([receipt["brief"]]));
                    println!("app_repeated_main={stats}");
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closing_the_window_keeps_an_accepted_main_action_but_logout_does_not()
{
    for at in ["logout", "discovery", "catalog"] {
        let before = at != "catalog";
        let w = Window::open(
            true,
            if before { Mode::Withdraw } else { Mode::Single },
        )
        .await;
        let input = w.running.harness.submit("总结今天还要我处理的事").unwrap();
        if before {
            tokio::time::timeout(
                Duration::from_secs(5),
                w.trace.ready.notified(),
            )
            .await
            .unwrap();
            if at == "logout" {
                w.pa.gate
                    .logout(w.epoch.as_str().unwrap())
                    .unwrap_or_else(|_| panic!("logout failed"));
            } else {
                w.pa.window_closed();
            }
            w.trace.resume.notify_one();
        }
        let original = || {
            w.running
                .harness
                .snapshot()
                .unwrap()
                .messages
                .into_iter()
                .find(|m| m.id == input)
                .unwrap()
                .status
        };
        if at == "logout" {
            tokio::time::timeout(Duration::from_secs(4), async {
                while matches!(original().as_str(), "running" | "queued") {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            let stats = w.stats();
            assert_eq!(stats["operations"], json!([]));
            assert_eq!(stats["privateWork"], json!([]));
            w.account.set_nonblocking(true).unwrap();
            assert_eq!(
                w.account.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
            continue;
        }
        let held = account_request(&w.account);
        let socket=tokio::time::timeout(Duration::from_secs(5),async{
            let mut held=held;
            loop{
                tokio::select!{
                    socket=&mut held=>break socket.unwrap(),
                    _=tokio::time::sleep(Duration::from_millis(35))=>{
                        assert_ne!(original(),"interrupted","{at} before dispatch");
                    }
                }
            }
        }).await.unwrap();
        if !before {
            w.pa.window_closed();
        }
        catalog::catalog_reply(socket, Some(1));
        let notice = format!("morning-brief/manual/{input}");
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let status = original();
                assert_ne!(status, "interrupted", "{at} after dispatch");
                if status == "done"
                    && w.running.harness.notice_get(&notice).unwrap().is_some()
                {
                    let stats = w.stats();
                    assert_eq!(
                        stats["operations"],
                        json!([format!("op/manual/{input}")])
                    );
                    assert_eq!(
                        stats["modelAttempts"].as_array().unwrap().len(),
                        1
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clarification_cannot_be_followed_by_a_new_application_write() {
    no_late_write(Mode::Spoken).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unresolved_task_cannot_be_replaced_by_an_application_write() {
    no_late_write(Mode::UnknownTask).await;
}

async fn no_late_write(mode: Mode) {
    let w = Window::open(true, mode).await;
    w.account.set_nonblocking(true).unwrap();
    let input = w.running.harness.submit("我说的是哪一项？").unwrap();
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            assert_eq!(
                w.account.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock,
                "{mode:?}"
            );
            let snapshot = w.running.harness.snapshot().unwrap();
            let current =
                snapshot.messages.iter().find(|m| m.id == input).unwrap();
            if !matches!(current.status.as_str(), "queued" | "running") {
                let stats = w.stats();
                assert_eq!(stats["mainAttempts"], 2);
                assert_eq!(
                    stats["tools"][0]["tool"],
                    if mode == Mode::Spoken {
                        "say"
                    } else {
                        "chat_send"
                    }
                );
                assert_eq!(stats["privateWork"], json!([]));
                assert_eq!(stats["operations"], json!([]));
                assert!(
                    !snapshot.messages.iter().any(|m| m.origin == "notice")
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(18)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "isolated application component driver, requires a line-oriented test host"]
async fn application_window() {
    let seed = match std::env::var("FLOWY_APP_TEST_MODE").as_deref() {
        Ok("empty") => false,
        Ok("source") => true,
        _ => panic!("choose an isolated scenario"),
    };
    let w = Window::open(seed, Mode::Single).await;
    let emit = |body: Value| {
        println!("\napp_frame={body}");
        std::io::stdout().flush().unwrap();
    };
    let server = w.account.try_clone().unwrap();
    server.set_nonblocking(true).unwrap();
    let serving = tokio::spawn(async move {
        loop {
            match server.accept() {
                Ok((socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(4)))
                        .unwrap();
                    flowy_http::test_support::drain_request(&socket).unwrap();
                    catalog::catalog_reply(socket, Some(1));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(e) => panic!("controlled account {e}"),
            }
        }
    });
    emit(json!({"epoch":w.epoch,"stats":w.stats()}));
    for line in std::io::stdin().lock().lines() {
        let query: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let command = query["command"].as_str().unwrap();
        let response = match command {
            "finish" => break,
            "stats" => w.stats(),
            _ => w.command(command, query["request"].clone()).await.unwrap(),
        };
        emit(response);
    }
    serving.abort();
    assert_eq!(w.running.gateway.requests(), 0);
}
