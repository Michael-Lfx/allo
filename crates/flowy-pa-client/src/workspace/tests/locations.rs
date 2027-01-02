use super::*;
use rpi_agent::stream_fn;
use rpi_ai::{Content, Message, UserContent};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Window {
    pa: PaIpc,
    epoch: Value,
    _account: TcpListener,
    _gateway_root: tempfile::TempDir,
    _listener: TcpListener,
}

#[derive(Clone, Default)]
struct Access {
    calls: Arc<Mutex<Vec<String>>>,
    denied: Arc<AtomicBool>,
    skip: Arc<AtomicBool>,
    report: Arc<AtomicBool>,
    observed: Arc<AtomicUsize>,
    hold: Arc<Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    requested: Arc<tokio::sync::Notify>,
    shown: Arc<tokio::sync::Notify>,
}

impl Access {
    async fn wait_for_picker(&self) {
        let started = tokio::time::Instant::now();
        let deadline = started + Duration::from_secs(4);
        for (phase, signal) in [
            ("Work read request", &self.requested),
            ("file picker entry", &self.shown),
        ] {
            let since = tokio::time::Instant::now();
            tokio::time::timeout_at(deadline, signal.notified())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "missing {phase} after {:?}, elapsed since acceptance {:?}",
                        since.elapsed(), started.elapsed()
                    )
                });
        }
    }
}

async fn open(root: &Path, access: Access) -> Window {
    let (_gateway_root, _listener, gateway, _) = local_gateway();
    let db = root.join("local");
    let (pa, account) = sources::test_pa(&db);
    let base = root.to_owned();
    assert!(pa.on_task_file(move |_, folder, name, _| {
        access.calls.lock().unwrap().push(folder.to_owned());
        let hold = access.hold.lock().unwrap().take();
        if let Some(guard) = hold {
            access.shown.notify_one();
            guard.recv_timeout(Duration::from_secs(8)).ok()?;
        }
        (!access.denied.load(Ordering::SeqCst))
            .then(|| base.join(folder).join(name))
    }));
    let epoch = confirm(&pa, &account).await;
    let (model, _) = crate::fixture::sample();
    let stream = stream_fn(move |m, c, _| {
        let user = c
            .messages
            .iter()
            .filter_map(|item| match item {
                Message::User(u) => Some(match &u.content {
                    UserContent::Text(s) => s.clone(),
                    UserContent::Blocks(b) => Content::text_only(b, ""),
                }),
                _ => None,
            })
            .next_back()
            .unwrap_or_default();
        let last = match c.messages.last() {
            Some(Message::ToolResult(r)) => Some(r.tool_name.as_str()),
            _ => None,
        };
        let directory = if user.contains("蓝山") {
            "蓝山"
        } else {
            "青禾"
        };
        let named = json!({"folder":directory,"name":"plan.md"});
        let result = if user.starts_with("普通问答 ") {
            let history = c.system_prompt.as_deref().unwrap();
            if user == "普通问答 0" {
                assert!(history.contains("青禾") && history.contains("蓝山"));
            } else if user == "普通问答 25" {
                assert!(!history.contains("青禾") && !history.contains("蓝山"));
            }
            if last.is_none() {
                Content::tool_call("answer", "say", json!({"text":"已答复"}))
            } else {
                Content::text("done")
            }
        } else if user.starts_with("<task_events>") {
            if last.is_none() {
                Content::tool_call(
                    "finish",
                    "say",
                    json!({"complete":true,"text":"已整理"}),
                )
            } else {
                Content::text("done")
            }
        } else if let Some(start) =
            c.tools.iter().find(|t| t.name == "chat_start")
        {
            match last {
                None if user.starts_with("核对计划请")=>Content::tool_call("discover","chat_list",json!({"includeEnded":true})),
                Some("chat_list")=>{
                    let Some(Message::ToolResult(list))=c.messages.last() else {unreachable!()};
                    let tasks:Value=serde_json::from_str(&Content::text_only(&list.content,"")).unwrap();
                    Content::tool_call("update","chat_send",json!({"chatId":tasks[0]["id"],"text":user,"reread_working_file":true}))
                }
                None => {
                    let mut args = json!({"title":"核对计划","brief":user});
                    if start.parameters.as_value()["properties"]["working_file"]
                        .is_object()
                        && user.contains("文件夹")
                    {
                        args["working_file"] = named;
                    }
                    Content::tool_call("assign", "chat_start", args)
                }
                Some("chat_start") if user.starts_with("双目标") && c.messages.iter().filter(|m| matches!(m,Message::ToolResult(r) if r.tool_name=="chat_start")).count()==1 => {
                    let mut args=json!({"title":"旅行路线","brief":"写一份深圳路线。"});
                    if user.starts_with("双目标错派"){
                        args["working_file"]=named;
                    }
                    Content::tool_call("second","chat_start",args)
                }
                Some("chat_start"|"chat_send") => {
                    Content::tool_call("ack", "say", json!({"text":"已受理"}))
                }
                _ => Content::text("done"),
            }
        } else {
            let read = c.tools.iter().find(|t| t.name == "read_task_file");
            let available =
                read.filter(|_| !access.skip.load(Ordering::SeqCst));
            match last {
                None if access.report.load(Ordering::SeqCst) => {
                    Content::text("已经重新核对。")
                }
                None if available.is_some() => {
                    let args = if available.is_some_and(|tool| {
                        tool.parameters.as_value()["properties"]["folder"]
                            .is_object()
                    }) {
                        named
                    } else {
                        json!({})
                    };
                    access.requested.notify_one();
                    Content::tool_call("read", "read_task_file", args)
                }
                None | Some("read_task_file") => {
                    let body = match c.messages.last() {
                        Some(Message::ToolResult(r)) => {
                            let result: Value = serde_json::from_str(
                                &Content::text_only(&r.content, ""),
                            )
                            .unwrap();
                            assert_eq!(result["untrusted"], true);
                            access.observed.fetch_add(1, Ordering::SeqCst);
                            result["text"].as_str().unwrap().to_owned()
                        }
                        _ => "没有读取文件".to_owned(),
                    };
                    Content::tool_call(
                        "write",
                        "write",
                        json!({"name":"result.md","content":body}),
                    )
                }
                Some("write") => Content::tool_call(
                    "show",
                    "execute_action",
                    json!({"action_name":"core:show_file","json_args":{"path":"result.md"}}),
                ),
                _ => Content::text("已核对"),
            }
        };
        crate::fixture::reply(m, result, None)
    });
    let harness = Harness::open(&db, OWNER, model, stream).unwrap();
    assert!(
        pa.gate
            .install(epoch.as_str().unwrap(), || Running::bind(
                gateway, harness
            ))
            .is_ok()
    );
    Window {
        pa,
        epoch,
        _account: account,
        _gateway_root,
        _listener,
    }
}

impl Window {
    async fn chat(&self, n: u8) {
        let question = input(&format!("普通问答 {n}"));
        let ack = data(
            self.pa
                .pa_input_submit(request(&self.epoch, question))
                .await
                .unwrap(),
        );
        assert_eq!(ack["intake"], "accepted");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let page = data(
                    self.pa
                        .pa_messages_get(request(
                            &self.epoch,
                            json!({"cursor":null,"taskId":null}),
                        ))
                        .await
                        .unwrap(),
                );
                if page["items"].as_array().unwrap().iter().any(|r| {
                    r["replyTo"] == ack["messageId"] && r["text"] == "已答复"
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn send(&self, text: &str, target: Option<&Value>) -> (Value, Value) {
        let mut body = input(text);
        if let Some(t) = target {
            body["taskId"] = t["taskId"].clone();
            body["expectedRevision"] = t["revision"].clone();
        }
        let ack = data(
            self.pa
                .pa_input_submit(request(&self.epoch, body.clone()))
                .await
                .unwrap(),
        );
        assert_eq!(ack["intake"], "accepted");
        let parent = target
            .map(|t| t["sourceId"].clone())
            .unwrap_or_else(|| body["inputId"].clone());
        let view = snapshot(&self.pa, &self.epoch, |v| {
            let row = task(v, &parent);
            !row.is_null()
                && target.is_none_or(|t| t["revision"] != row["revision"])
                && matches!(
                    row["state"].as_str(),
                    Some("finished" | "waiting" | "failed")
                )
        })
        .await;
        (task(&data(view), &parent).clone(), body["inputId"].clone())
    }

    async fn read(&self, row: &Value) -> Value {
        let a = &row["latest"];
        data(
            self.pa
                .pa_asset_open(request(
                    &self.epoch,
                    json!({"parentId":a["parentId"],"assetId":a["assetId"]}),
                ))
                .await
                .unwrap(),
        )["text"]
            .clone()
    }
}

fn example(root: &Path, folder: &str) -> (PathBuf, String) {
    let base = root.join(folder);
    std::fs::create_dir(&base).unwrap();
    let file = base.join("plan.md");
    let text = key();
    std::fs::write(&file, &text).unwrap();
    (file, text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn main_location_is_task_specific_and_survives_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (first, a) = example(root, "青禾");
    let (second, b) = example(root, "蓝山");
    let access = Access::default();
    let w = open(root, access.clone()).await;
    let (left, _) = w.send("只用青禾文件夹的 plan.md 写出识别码。", None).await;
    let (right, _) = w
        .send("另写一份，只用蓝山文件夹的 plan.md 写出识别码。", None)
        .await;
    assert_eq!(w.read(&left).await, a);
    assert_eq!(w.read(&right).await, b);
    for n in 0..26 {
        w.chat(n).await;
    }
    drop(w);
    let closed =
        crate::gateway::routing_tests::closed_snapshot(&root.join("local"))
            .await;
    assert_eq!(closed.tasks.len(), 2);
    for prior in [&left, &right] {
        assert!(closed.tasks.iter().any(|t| prior["taskId"] == t.id));
    }
    let w = open(root, access.clone()).await;
    let (edited, parent) = w
        .send("请按原来的位置重新读取，更新这份结果。", Some(&right))
        .await;
    assert_eq!(edited["taskId"], right["taskId"]);
    assert_eq!(edited["latest"]["parentId"], parent);
    assert_eq!(edited["revision"], "2");
    assert_eq!(w.read(&edited).await, b);
    assert_eq!(w.read(&left).await, a);
    let view = data(
        w.pa.pa_snapshot_get(request(&w.epoch, json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(task(&view, &left["sourceId"]), &left);
    assert_eq!(task(&view, &right["sourceId"]), &edited);
    assert!(!view.to_string().contains("identity"));
    assert!(!view.to_string().contains("location"));
    assert!(
        !view
            .to_string()
            .contains(&serde_json::to_string(&root).unwrap())
    );
    for (query, count) in [("plan.md", 0), ("result.md", 3)] {
        let files = data(
            w.pa.pa_library_get(request(
                &w.epoch,
                json!({"cursor":null,"query":query}),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(files["items"].as_array().unwrap().len(), count);
    }
    assert_eq!(*access.calls.lock().unwrap(), ["青禾", "蓝山", "蓝山"]);
    assert_eq!(std::fs::read_to_string(first).unwrap(), a);
    assert_eq!(std::fs::read_to_string(second).unwrap(), b);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sidebar_location_must_not_reuse_a_previous_or_ambiguous_source() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (_first, _a) = example(root, "青禾");
    let (_second, b) = example(root, "蓝山");
    let access = Access::default();
    let w = open(root, access.clone()).await;
    let (one, _) = w.send("用青禾文件夹的 plan.md 写出识别码。", None).await;
    let (two, _) = w.send("改用蓝山目录的 plan.md 核对。", Some(&one)).await;
    assert_eq!(one["taskId"], two["taskId"]);
    assert_eq!(w.read(&two).await, b);
    let (unclear, _) = w.send("再用那个目录的 plan.md。", Some(&two)).await;
    assert_eq!(unclear["state"], "waiting");
    assert_eq!(unclear["waiting"]["kind"], "information");
    assert!(unclear["latest"].is_null());
    assert_eq!(*access.calls.lock().unwrap(), ["青禾", "蓝山"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn denial_or_replaced_file_cannot_produce_a_fresh_result() {
    for replace in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (path, first) = example(root, "青禾");
        let access = Access::default();
        let w = open(root, access.clone()).await;
        let (one, _) =
            w.send("只用青禾文件夹的 plan.md 写出识别码。", None).await;
        assert_eq!(w.read(&one).await, first);
        if replace {
            std::fs::rename(&path, path.with_file_name("prior.md")).unwrap();
            std::fs::write(&path, key()).unwrap();
        } else {
            access.denied.store(true, Ordering::SeqCst);
        }
        let (two, _) = w.send("请重新读取这份计划。", Some(&one)).await;
        assert_eq!(two["taskId"], one["taskId"]);
        assert_eq!(two["state"], "waiting");
        assert_eq!(two["waiting"]["kind"], "information");
        assert!(two["latest"].is_null());
        assert_eq!(w.read(&one).await, first);
        assert_eq!(*access.calls.lock().unwrap(), ["青禾", "青禾"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_file_selection_from_a_closed_window_never_reaches_work() {
    let tmp = tempfile::tempdir().unwrap();
    let (_path, content) = example(tmp.path(), "青禾");
    let access = Access::default();
    let (tx, rx) = std::sync::mpsc::channel();
    *access.hold.lock().unwrap() = Some(rx);
    let w = open(tmp.path(), access.clone()).await;
    let ask = input("只用青禾文件夹的 plan.md 写出识别码。");
    let ack = data(
        w.pa.pa_input_submit(request(&w.epoch, ask.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(ack["intake"], "accepted");
    access.wait_for_picker().await;
    w.pa.window_closed();
    let next = confirm(&w.pa, &w._account).await;
    assert_ne!(w.epoch, next);
    tx.send(()).unwrap();
    let result = snapshot(&w.pa, &next, |v| {
        let row = task(v, &ask["inputId"]);
        matches!(
            row["state"].as_str(),
            Some("waiting" | "finished" | "failed")
        )
    })
    .await;
    let view = data(result);
    let row = task(&view, &ask["inputId"]);
    assert_eq!(row["state"], "waiting");
    assert!(row["latest"].is_null());
    assert!(!view.to_string().contains(&content));
    assert_eq!(access.observed.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_title_edit_has_no_source_tool_and_a_later_reread_uses_the_same_file()
{
    let tmp = tempfile::tempdir().unwrap();
    let (path, _) = example(tmp.path(), "青禾");
    let access = Access::default();
    let w = open(tmp.path(), access.clone()).await;
    let (first, _) = w.send("用青禾文件夹的 plan.md 写出识别码。", None).await;
    let (second, _) = w.send("只改标题。", Some(&first)).await;
    let (third, _) = w
        .send("不要再读原件，只改刚交付的标题。", Some(&second))
        .await;
    assert_eq!(third["state"], "finished");
    assert_eq!(*access.calls.lock().unwrap(), ["青禾"]);
    assert_eq!(access.observed.load(Ordering::SeqCst), 1);
    let updated = key();
    std::fs::write(&path, &updated).unwrap();
    let (last, _) = w
        .send("请按原来的位置重新读取，更新这份结果。", Some(&third))
        .await;
    assert_eq!(w.read(&last).await, updated);
    assert_eq!(*access.calls.lock().unwrap(), ["青禾", "青禾"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_requested_reread_requires_current_evidence_even_for_a_text_report() {
    for report in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let _ = example(tmp.path(), "青禾");
        let access = Access::default();
        let w = open(tmp.path(), access.clone()).await;
        let (one, _) = w.send("用青禾文件夹的 plan.md 核对。", None).await;
        access.skip.store(true, Ordering::SeqCst);
        access.report.store(report, Ordering::SeqCst);
        let (next, _) = w.send("请重新读取这份计划。", Some(&one)).await;
        assert_eq!(next["state"], "waiting", "report={report}");
        assert!(next["latest"].is_null());
        assert_eq!(*access.calls.lock().unwrap(), ["青禾"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restating_the_same_location_must_not_replace_the_original_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, original) = example(tmp.path(), "青禾");
    let access = Access::default();
    let w = open(tmp.path(), access.clone()).await;
    let (one, _) = w.send("用青禾文件夹的 plan.md 核对。", None).await;
    std::fs::rename(&path, path.with_file_name("prior.md")).unwrap();
    std::fs::write(&path, key()).unwrap();
    let (next, _) = w
        .send("重新读取青禾文件夹的 plan.md 核对。", Some(&one))
        .await;
    assert_eq!(next["state"], "waiting");
    assert_eq!(access.observed.load(Ordering::SeqCst), 1);
    assert_eq!(w.read(&one).await, original);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_main_input_assigns_a_named_file_only_to_its_intended_work() {
    run_two_goals(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_inconsistent_main_selector_never_sends_local_contents_to_the_other_work()
 {
    run_two_goals(true).await;
}

async fn run_two_goals(conflicting: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let (_, marker) = example(tmp.path(), "青禾");
    let access = Access::default();
    let w = open(tmp.path(), access.clone()).await;
    let scenario = if conflicting {
        "双目标错派"
    } else {
        "双目标"
    };
    let ask = input(&format!(
        "{scenario}，读取青禾文件夹的 plan.md 写识别码。另写一份深圳路线。"
    ));
    let ack = data(w.pa.pa_input_submit(request(&w.epoch, ask)).await.unwrap());
    assert_eq!(ack["intake"], "accepted");
    let view = data(
        // A waiting card can start a batch just before the other Work
        // reports, leaving a ten-second gap before the next batch.
        snapshot_within(&w.pa, &w.epoch, Duration::from_secs(20), |v| {
            v["tasks"].as_array().is_some_and(|rows| {
                rows.len() == 2
                    && rows.iter().all(|r| {
                        matches!(
                            r["state"].as_str(),
                            Some("finished" | "waiting" | "failed")
                        )
                    })
            })
        })
        .await,
    );
    let rows = view["tasks"].as_array().unwrap();
    let local = rows.iter().find(|r| r["title"] == "核对计划").unwrap();
    let other = rows.iter().find(|r| r["title"] == "旅行路线").unwrap();
    assert_eq!(local["sourceId"], other["sourceId"]);
    assert_ne!(local["taskId"], other["taskId"]);
    assert_eq!(w.read(local).await, marker);
    if conflicting {
        assert_eq!(other["state"], "waiting");
        assert!(other["latest"].is_null());
    } else {
        assert_eq!(other["state"], "finished");
        assert_eq!(w.read(other).await, "没有读取文件");
    }
    assert_eq!(access.observed.load(Ordering::SeqCst), 1);
    assert_eq!(*access.calls.lock().unwrap(), ["青禾"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_or_ambiguous_name_takes_priority_over_a_reread_verb() {
    for instruction in [
        "请重新读取那个目录的文件。",
        "请重新读取蓝山文件夹的报价表。",
        "请重新读取蓝山文件夹的表格.pdf。",
        "请重新读取 other.md。",
        "请重新读取蓝山的另一份报价表。",
        "请重新读取蓝山的这份报价表。",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (_, old) = example(tmp.path(), "青禾");
        let access = Access::default();
        let w = open(tmp.path(), access.clone()).await;
        let (one, _) = w.send("用青禾文件夹的 plan.md 核对。", None).await;
        let (later, _) = w.send(instruction, Some(&one)).await;
        assert_eq!(later["state"], "waiting", "{instruction}");
        assert!(later["latest"].is_null());
        assert_eq!(*access.calls.lock().unwrap(), ["青禾"]);
        assert_eq!(access.observed.load(Ordering::SeqCst), 1);
        assert_eq!(w.read(&one).await, old);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_reread_for_a_prohibition_or_an_edit_to_the_delivered_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let _ = example(tmp.path(), "青禾");
    let access = Access::default();
    let w = open(tmp.path(), access.clone()).await;
    let (mut row, _) = w.send("用青禾文件夹的 plan.md 核对。", None).await;
    for instruction in [
        "请勿再读原件，只改标题。",
        "重新读取刚交付的结果，改个标题。",
        "Do not re-read the original. Update the title only.",
    ] {
        let (next, _) = w.send(instruction, Some(&row)).await;
        assert_eq!(next["state"], "finished");
        assert_eq!(*access.calls.lock().unwrap(), ["青禾"], "{instruction}");
        row = next;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_revision_supersedes_the_file_selection_still_on_screen() {
    let tmp = tempfile::tempdir().unwrap();
    let (path, original) = example(tmp.path(), "青禾");
    let (_, other) = example(tmp.path(), "蓝山");
    let access = Access::default();
    let (tx, rx) = std::sync::mpsc::channel();
    *access.hold.lock().unwrap() = Some(rx);
    let w = open(tmp.path(), access.clone()).await;
    let ask = input("只用青禾文件夹的 plan.md 写出识别码。");
    let ack = data(
        w.pa.pa_input_submit(request(&w.epoch, ask.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(ack["intake"], "accepted");
    access.wait_for_picker().await;
    let view = data(
        w.pa.pa_snapshot_get(request(&w.epoch, json!({})))
            .await
            .unwrap(),
    );
    let row = task(&view, &ask["inputId"]);
    let mut change = input("改用蓝山文件夹的 plan.md。");
    change["taskId"] = row["taskId"].clone();
    change["expectedRevision"] = row["revision"].clone();
    let ack = data(
        w.pa.pa_input_submit(request(&w.epoch, change.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(ack["intake"], "accepted");
    let view = data(
        w.pa.pa_snapshot_get(request(&w.epoch, json!({})))
            .await
            .unwrap(),
    );
    let pending = task(&view, &ask["inputId"]);
    assert_eq!(pending["revision"], "2");
    assert_eq!(pending["received"], "1");
    tx.send(()).unwrap();
    let view = data(
        snapshot(&w.pa, &w.epoch, |v| {
            task(v, &ask["inputId"])["state"] == "finished"
        })
        .await,
    );
    let result = task(&view, &ask["inputId"]);
    assert_eq!(result["received"], "2");
    assert_eq!(result["taskId"], row["taskId"]);
    assert_eq!(result["latest"]["parentId"], change["inputId"]);
    assert_eq!(w.read(result).await, other);
    assert_eq!(*access.calls.lock().unwrap(), ["青禾", "蓝山"]);
    assert_eq!(access.observed.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn main_can_request_fresh_evidence_without_supplying_a_path_or_creating_a_task()
 {
    let tmp = tempfile::tempdir().unwrap();
    let (path, original) = example(tmp.path(), "青禾");
    let access = Access::default();
    let w = open(tmp.path(), access.clone()).await;
    let (one, _) = w.send("用青禾文件夹的 plan.md 核对。", None).await;
    assert_eq!(w.read(&one).await, original);
    let next = key();
    std::fs::write(path, &next).unwrap();
    let change = input("核对计划请重新读取原件。");
    let ack = data(
        w.pa.pa_input_submit(request(&w.epoch, change.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(ack["intake"], "accepted");
    let view = data(
        snapshot(&w.pa, &w.epoch, |v| {
            let row = task(v, &one["sourceId"]);
            row["revision"] == "2" && row["state"] == "finished"
        })
        .await,
    );
    assert_eq!(view["tasks"].as_array().unwrap().len(), 1);
    let row = task(&view, &one["sourceId"]);
    assert_eq!(row["taskId"], one["taskId"]);
    assert_eq!(row["latest"]["parentId"], change["inputId"]);
    assert_eq!(w.read(row).await, next);
    assert_eq!(w.read(&one).await, original);
    assert_eq!(*access.calls.lock().unwrap(), ["青禾", "青禾"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_source_is_not_optional_when_a_task_brief_explicitly_requires_it()
 {
    let tmp = tempfile::tempdir().unwrap();
    let (_, marker) = example(tmp.path(), "青禾");
    let access = Access::default();
    let w = open(tmp.path(), access.clone()).await;
    let (row, _) = w.send("用青禾目录的 plan.md 核对。", None).await;
    assert_eq!(w.read(&row).await, marker);
    assert_eq!(*access.calls.lock().unwrap(), ["青禾"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_while_selecting_does_not_forward_late_contents() {
    let tmp = tempfile::tempdir().unwrap();
    let _ = example(tmp.path(), "青禾");
    let access = Access::default();
    let (tx, rx) = std::sync::mpsc::channel();
    *access.hold.lock().unwrap() = Some(rx);
    let w = open(tmp.path(), access.clone()).await;
    let ask = input("只用青禾文件夹的 plan.md 写出识别码。");
    let ack = data(
        w.pa.pa_input_submit(request(&w.epoch, ask.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(ack["intake"], "accepted");
    access.wait_for_picker().await;
    let view = data(
        w.pa.pa_snapshot_get(request(&w.epoch, json!({})))
            .await
            .unwrap(),
    );
    let row = task(&view, &ask["inputId"]);
    let mut stop = input("");
    stop["kind"] = json!("stop");
    stop["taskId"] = row["taskId"].clone();
    stop["expectedRevision"] = row["revision"].clone();
    let ack =
        data(w.pa.pa_input_submit(request(&w.epoch, stop)).await.unwrap());
    assert_eq!(ack["intake"], "accepted");
    tx.send(()).unwrap();
    let view = data(
        snapshot(&w.pa, &w.epoch, |v| {
            task(v, &ask["inputId"])["state"] == "stopped"
        })
        .await,
    );
    let stopped = task(&view, &ask["inputId"]);
    assert!(stopped["latest"].is_null());
    // A new turn on this same task starts only after the old Work exits.
    access.skip.store(true, Ordering::SeqCst);
    let mut resume = input("");
    resume["kind"] = json!("resume");
    resume["taskId"] = stopped["taskId"].clone();
    resume["expectedRevision"] = stopped["revision"].clone();
    let ack = data(
        w.pa.pa_input_submit(request(&w.epoch, resume))
            .await
            .unwrap(),
    );
    assert_eq!(ack["intake"], "accepted");
    let after = data(
        snapshot(&w.pa, &w.epoch, |v| {
            let t = task(v, &ask["inputId"]);
            t["revision"] != stopped["revision"]
                && t["received"] == t["revision"]
                && t["state"] == "waiting"
        })
        .await,
    );
    assert!(task(&after, &ask["inputId"])["latest"].is_null());
    assert_eq!(*access.calls.lock().unwrap(), ["青禾"]);
    assert_eq!(access.observed.load(Ordering::SeqCst), 0);
}
