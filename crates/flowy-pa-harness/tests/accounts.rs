#![cfg(test)]
//! Public account and lifetime boundary. Only the model stream is controlled.
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use flowy_pa_harness::{Harness, Snapshot};
use rpi_agent::{StreamFn, stream_fn};
use rpi_ai::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason, Message,
    Model,
    event_stream::{
        AssistantMessageEventStream, create_assistant_message_event_stream,
    },
};
use serde_json::json;
use tokio::{sync::Notify, time::timeout};

const LIMIT: Duration = Duration::from_secs(15);
const FIRST: &str = "account-a";
const SECOND: &str = "account-b";

fn directory() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("accounts-");
    let dir = if let Some(path) = std::env::var_os("FLOWY_PA_EVIDENCE") {
        flowy_platform::fs::create_dir_all(&path).unwrap();
        builder.disable_cleanup(true).tempdir_in(path)
    } else {
        builder.tempdir()
    }
    .unwrap();
    eprintln!("Account evidence: {}", dir.path().display());
    dir
}

fn open(root: &Path, owner: &str, stream: StreamFn) -> Result<Harness, String> {
    let mut model = Model::new(
        "controlled",
        "Controlled",
        Api::Other("local".into()),
        "local",
        "",
    );
    model.context_window = 64_000;
    model.max_tokens = 4096;
    Harness::open(root, owner, model, stream)
}

#[derive(Default)]
struct Gate {
    entered: Notify,
    release: Notify,
    emitted: Notify,
}

impl Gate {
    async fn wait(&self) {
        timeout(LIMIT, self.entered.notified())
            .await
            .expect("stream reached latch");
    }

    async fn finish(&self) {
        self.release.notify_one();
        timeout(LIMIT, self.emitted.notified())
            .await
            .expect("late response emitted");
    }
}

fn reply(
    model: &Model,
    content: Content,
    gate: Option<Arc<Gate>>,
) -> AssistantMessageEventStream {
    let mut message = AssistantMessage::empty(
        model.api.clone(),
        model.provider.clone(),
        model.id.clone(),
        0,
    );
    let reason = if matches!(content, Content::ToolCall(_)) {
        DoneReason::ToolUse
    } else {
        DoneReason::Stop
    };
    message.stop_reason = reason.into();
    message.content.push(content);
    let (mut producer, stream) = create_assistant_message_event_stream();
    tokio::spawn(async move {
        if let Some(gate) = &gate {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        producer
            .push(AssistantMessageEvent::Start {
                partial: Arc::new(message.clone()),
            })
            .await;
        producer
            .push(AssistantMessageEvent::Done { reason, message })
            .await;
        if let Some(gate) = gate {
            gate.emitted.notify_one();
        }
    });
    stream
}

fn document(body: &'static str, report: Option<Arc<Gate>>) -> StreamFn {
    stream_fn(move |model, context, _| {
        let main = context.tools.iter().any(|tool| tool.name == "chat_start");
        let last = match context.messages.last().unwrap() {
            Message::User(_) => None,
            Message::ToolResult(r) if !r.is_error => Some(r.tool_name.as_str()),
            step => panic!("unexpected model input: {step:?}"),
        };
        if !main && context.tools.iter().any(|tool| tool.name == "say") {
            let content = match last {
                None => Content::tool_call(
                    "report",
                    "say",
                    json!({"text":"已完成","complete":true}),
                ),
                Some("say") => Content::text("已回报"),
                step => panic!("unexpected report step {step:?}"),
            };
            return reply(model, content, None);
        }
        let content = match (main, last) {
            (true, None) => Content::tool_call(
                "create",
                "chat_start",
                json!({"title":"通知","brief":body}),
            ),
            (true, Some("chat_start")) => Content::text("已受理"),
            (false, None) => Content::tool_call(
                "save",
                "write",
                json!({"name":"通知.md","content":body}),
            ),
            (false, Some("write")) => Content::tool_call(
                "show",
                "execute_action",
                json!({"action_name":"core:show_file","json_args":{"path":"通知.md"}}),
            ),
            (false, Some("execute_action")) => {
                return reply(model, Content::text("已完成"), report.clone());
            }
            step => panic!("unexpected step {step:?}"),
        };
        reply(model, content, None)
    })
}

async fn observe(
    h: &Harness,
    ready: impl Fn(&Snapshot) -> bool + Send + Sync,
) -> Snapshot {
    timeout(LIMIT, async {
        loop {
            let snapshot = h.snapshot().unwrap();
            if ready(&snapshot) {
                eprintln!("{}", json!(snapshot));
                return snapshot;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("observable state transition")
}

fn count_requests(calls: &Arc<AtomicUsize>) -> StreamFn {
    let calls = Arc::clone(calls);
    stream_fn(move |model, context, _| {
        let call = calls.fetch_add(1, Ordering::SeqCst);
        let Message::User(user) = &context.messages[0] else {
            panic!("missing fresh input")
        };
        assert!(
            matches!(&user.content, rpi_ai::UserContent::Text(s) if s=="新一轮普通问答")
        );
        if call == 0 {
            assert_eq!(context.messages.len(), 1);
        } else {
            assert_eq!(call, 1);
            assert_eq!(context.tools.len(), 1);
            assert_eq!(context.tools[0].name, "say");
            assert!(
                matches!(context.messages.as_slice(), [_, Message::Assistant(_), Message::User(u)] if matches!(&u.content, rpi_ai::UserContent::Text(s) if s.starts_with("<reminder>")))
            );
        }
        reply(model, Content::text("新轮次"), None)
    })
}

// Exercise the reopened inbox before checking for replay. A provider panic in
// a detached task would not reliably fail the test.
async fn probe(h: &Harness, calls: &AtomicUsize) -> Snapshot {
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let id = h.submit("新一轮普通问答").unwrap();
    let snapshot = observe(h, |s| {
        // count_requests emits only private text. This proves the inbox was
        // polled without classifying that private text as a public reply.
        s.messages
            .iter()
            .any(|m| m.id == id && m.status == "interrupted")
    })
    .await;
    // One fresh input plus its single speak-only reminder. No old turn may replay.
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    snapshot
}

#[tokio::test]
async fn same_root_separates_accounts_and_excludes_duplicate_owners() {
    let dir = directory();
    let root = dir.path();
    let calls = Arc::new(AtomicUsize::new(0));
    let left = open(root, FIRST, document("青禾", None)).unwrap();
    let a = left.submit("整理青禾通知").unwrap();
    assert!(open(root, FIRST, count_requests(&calls)).is_err());
    assert_eq!(left.snapshot().unwrap().messages[0].status, "queued");
    let right = open(root, SECOND, document("星岚", None)).unwrap();
    assert!(right.snapshot().unwrap().messages.is_empty());
    let b = right.submit("整理星岚通知").unwrap();
    let mut ids = Vec::new();
    for (h, source, body) in [(&left, &a, "青禾"), (&right, &b, "星岚")] {
        let state =
            observe(h, |s| s.tasks.iter().any(|t| t.status == "done")).await;
        assert_eq!(state.tasks.len(), 1);
        assert_eq!(&state.tasks[0].source, source);
        assert_eq!(state.messages.len(), 2);
        assert_eq!(state.messages[1].reply_to.as_ref(), Some(source));
        let [asset] = state.messages[1].assets.as_slice() else {
            panic!("one attachment")
        };
        assert_eq!(asset.task, state.tasks[0].id);
        assert_eq!(h.open_asset(source, &asset.id).unwrap(), body.as_bytes());
        ids.push(asset.id.clone());
    }
    assert_ne!(ids[0], ids[1]);
    assert!(left.open_asset(&b, &ids[1]).is_err());
    assert!(right.open_asset(&a, &ids[0]).is_err());
    assert!(left.open_asset(&a, &ids[1]).is_err());
    assert!(right.open_asset(&b, &ids[0]).is_err());
    drop(left);
    let reopened = open(root, FIRST, count_requests(&calls)).unwrap();
    assert!(open(root, SECOND, count_requests(&calls)).is_err());
    assert_eq!(reopened.open_asset(&a, &ids[0]).unwrap(), "青禾".as_bytes());
    assert!(reopened.open_asset(&b, &ids[1]).is_err());
    assert_eq!(right.open_asset(&b, &ids[1]).unwrap(), "星岚".as_bytes());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn drop_before_consumption_allows_immediate_reopen_without_replay() {
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let old = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let id = old.submit("还未消费的消息").unwrap();
    // The current-thread runtime cannot poll the inbox before the first await.
    assert_eq!(old.snapshot().unwrap().messages[0].status, "queued");
    drop(old);
    let current = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let saved = current.snapshot().unwrap();
    assert_eq!(saved.messages.len(), 1);
    assert_eq!(saved.messages[0].id, id);
    assert_eq!(saved.messages[0].status, "interrupted");
    let after = probe(&current, &calls).await;
    assert_eq!(after.messages[0].status, "interrupted");
    assert!(after.tasks.is_empty());
}

#[tokio::test]
async fn late_main_reply_cannot_settle_old_or_queued_inputs() {
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Gate::default());
    let latch = Arc::clone(&gate);
    let stream = stream_fn(move |model, _, _| {
        reply(
            model,
            Content::tool_call("late", "say", json!({"text":"过期答复"})),
            Some(Arc::clone(&latch)),
        )
    });
    let old = open(dir.path(), FIRST, stream).unwrap();
    let first = old.submit("在途问题").unwrap();
    gate.wait().await;
    let second = old.submit("等待中的问题").unwrap();
    let pending = old.snapshot().unwrap();
    assert_eq!(pending.messages[0].status, "running");
    assert_eq!(pending.messages[1].status, "queued");
    drop(old);
    let current = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let saved = current.snapshot().unwrap();
    assert_eq!(saved.messages.len(), 2);
    assert_eq!(saved.messages[0].id, first);
    assert_eq!(saved.messages[1].id, second);
    assert!(saved.messages.iter().all(|m| m.status == "interrupted"));
    gate.finish().await;
    let after = probe(&current, &calls).await;
    assert_eq!(after.messages.len(), 3);
    assert_eq!(json!(&after.messages[..2]), json!(saved.messages));
    assert!(after.tasks.is_empty());
}

#[tokio::test]
async fn late_work_report_cannot_deliver_after_account_drop() {
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Gate::default());
    let old = open(
        dir.path(),
        FIRST,
        document("旧任务", Some(Arc::clone(&gate))),
    )
    .unwrap();
    let source = old.submit("整理通知").unwrap();
    gate.wait().await;
    let pending = old.snapshot().unwrap();
    assert_eq!(pending.tasks[0].status, "running");
    let [asset] = pending.tasks[0].staged.as_slice() else {
        panic!("copy prepared before interruption")
    };
    assert!(old.open_asset(&source, &asset.id).is_err());
    drop(old);
    let current = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let saved = current.snapshot().unwrap();
    assert_eq!(saved.tasks.len(), 1);
    assert_eq!(saved.tasks[0].id, pending.tasks[0].id);
    assert_eq!(saved.tasks[0].status, "interrupted");
    assert!(saved.tasks[0].report.is_none());
    gate.finish().await;
    let after = probe(&current, &calls).await;
    assert_eq!(json!(after.tasks), json!(saved.tasks));
    assert_eq!(after.messages.len(), 2);
    assert!(after.messages.iter().all(|m| m.assets.is_empty()));
    assert!(current.open_asset(&source, &asset.id).is_err());
}

#[tokio::test]
async fn pending_report_reopens_only_on_request_without_a_second_writer() {
    let dir = directory();
    let gate = Arc::new(Gate::default());
    let held = gate.clone();
    let normal = document("会议通知", None);
    let stream = stream_fn(move |m, c, o| {
        if c.tools.iter().any(|t| t.name == "say")
            && !c.tools.iter().any(|t| t.name == "chat_start")
        {
            return reply(
                m,
                Content::tool_call(
                    "old",
                    "say",
                    json!({"text":"迟到答复","complete":true}),
                ),
                Some(held.clone()),
            );
        }
        normal(m, c, o)
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    let origin = h.submit("整理会议通知").unwrap();
    gate.wait().await;
    let old = h.snapshot().unwrap();
    let [t] = old.tasks.as_slice() else {
        panic!("expected one task")
    };
    assert_eq!(t.status, "pending_report");
    let copy = t.staged[0].clone();
    drop(h);
    let stream = stream_fn(move |m, c, _| {
        let step = match c.messages.last().unwrap() {
            Message::User(_) => None,
            Message::ToolResult(r) if !r.is_error => Some(r),
            _ => panic!("unexpected input"),
        };
        let main = c.tools.iter().any(|t| t.name == "chat_list");
        assert!(
            c.tools.iter().all(|t| t.name != "write"),
            "must not repeat the writer"
        );
        let content = match (main, step.map(|r| r.tool_name.as_str())) {
            (true, None) => Content::tool_call("find", "chat_list", json!({})),
            (true, Some("chat_list")) => {
                let tasks: serde_json::Value = serde_json::from_str(
                    &Content::text_only(&step.unwrap().content, ""),
                )
                .unwrap();
                assert_eq!(tasks[0]["status"], "interrupted");
                Content::tool_call(
                    "resume",
                    "chat_resume",
                    json!({"task":tasks[0]["id"]}),
                )
            }
            (true, Some("chat_resume")) => Content::text("已请求补报"),
            (false, None) => Content::tool_call(
                "new",
                "say",
                json!({"text":"原稿已补发","complete":true}),
            ),
            (false, Some("say")) => Content::text("已答复"),
            _ => panic!("unplanned action"),
        };
        reply(m, content, None)
    });
    let current = open(dir.path(), FIRST, stream).unwrap();
    gate.finish().await;
    assert_eq!(current.snapshot().unwrap().tasks[0].status, "interrupted");
    assert!(current.open_asset(&origin, &copy.id).is_err());
    current
        .submit("继续上一份通知，把已经写好的发给我")
        .unwrap();
    let after = observe(&current, |s| s.tasks[0].status == "done").await;
    assert_eq!(after.tasks.len(), 1);
    assert_eq!(after.tasks[0].revision, 1);
    assert_eq!(after.tasks[0].id, t.id);
    let replies: Vec<_> = after
        .messages
        .iter()
        .filter(|m| m.reply_to.is_some())
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].text, "原稿已补发");
    assert_eq!(replies[0].assets.as_slice(), std::slice::from_ref(&copy));
    assert_eq!(
        current.open_asset(&origin, &copy.id).unwrap(),
        "会议通知".as_bytes()
    );
}

#[tokio::test]
async fn only_the_selected_copy_reaches_each_work_chat() {
    use flowy_pa_harness::{Input, UploadBinding};
    use sha2::{Digest, Sha256};
    let dir = directory();
    let docs = ["高山编号561", "海湾编号782"].map(|text| UploadBinding {
        name: "计划.md".to_owned(),
        text: text.to_owned(),
        upload_id: uuid::Uuid::now_v7().to_string(),
        sha256: format!("{:x}", Sha256::digest(text)),
    });
    let order = "各用指定资料写一份计划";
    let input: Input = serde_json::from_value(json!({
        "inputId":uuid::Uuid::now_v7().to_string(),"taskId":null,
        "expectedRevision":null,"text":order,"kind":"message",
        "uploadIds":[docs[0].upload_id,docs[1].upload_id],"waitId":null
    }))
    .unwrap();
    let ids = input.upload_ids.clone();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let out = Arc::clone(&seen);
    let stream = stream_fn(move |model, context, _| {
        let has = |name: &str| context.tools.iter().any(|t| t.name == name);
        let content = if has("chat_start") {
            let system = context.system_prompt.as_deref().unwrap();
            assert!(ids.iter().all(|id| system.contains(id)));
            assert!(
                !system.contains("高山编号561")
                    && !system.contains("海湾编号782")
            );
            let n = context
                .messages
                .iter()
                .filter(|m| matches!(m, Message::ToolResult(_)))
                .count();
            if n < 2 {
                let label = ["目标甲", "目标乙"][n];
                Content::tool_call(
                    format!("start-{n}"),
                    "chat_start",
                    json!({"title":label,"brief":label,"upload_ids":[ids[n]]}),
                )
            } else {
                Content::text("done")
            }
        } else {
            if has("write") {
                let data = context
                    .messages
                    .iter()
                    .filter_map(|m| match m {
                        Message::User(u) => Some(match &u.content {
                            rpi_ai::UserContent::Text(t) => t.clone(),
                            rpi_ai::UserContent::Blocks(b) => {
                                Content::text_only(b, "")
                            }
                        }),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                out.lock().unwrap().push(data);
            }
            Content::text("done")
        };
        reply(model, content, None)
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    h.input_submit_with_uploads(input, &docs).unwrap();
    let snapshot = observe(&h, |s| {
        matches!(s.messages[0].status.as_str(), "interrupted" | "done")
            && (s.tasks.len() != 2 || seen.lock().unwrap().len() == 2)
    })
    .await;
    assert_eq!(snapshot.tasks.len(), 2);
    let records = seen.lock().unwrap();
    for (n, label) in ["目标甲", "目标乙"].iter().enumerate() {
        let data = records.iter().find(|line| line.contains(label)).unwrap();
        assert!(data.contains(&docs[n].text));
        assert!(!data.contains(&docs[1 - n].text));
        assert!(!json!(snapshot).to_string().contains(&docs[n].text));
    }
}

#[tokio::test]
async fn a_different_inputs_upload_cannot_be_assigned_to_work() {
    let dir = directory();
    let forged = uuid::Uuid::now_v7().to_string();
    let stream = stream_fn(move |model, _, _| {
        reply(
            model,
            Content::tool_call(
                "start",
                "chat_start",
                json!({"title":"选择计划","brief":"选取甲","upload_ids":[forged]}),
            ),
            None,
        )
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    h.submit("整理计划").unwrap();
    let state = observe(&h, |s| s.messages[0].status == "interrupted").await;
    assert!(state.tasks.is_empty());
}

#[tokio::test]
async fn meal_edits_use_intake_order_without_losing_the_other_day_or_task() {
    const A: &str = "A 的研究说明";
    const B: &str = "B 的深圳行程";
    const EARLY: &str = "第二天增加博物馆，第三天晚餐改吃海鲜粥";
    const LATE: &str = "第三天晚餐改吃火锅";
    const V1: &str = "第一天公园，第二天海边，第三天晚餐米饭";
    let stream = stream_fn(|model, context, _| {
        let has = |name: &str| context.tools.iter().any(|t| t.name == name);
        let user = context
            .messages
            .iter()
            .rev()
            .find_map(|m| {
                if let Message::User(u) = m
                    && let rpi_ai::UserContent::Text(s) = &u.content
                {
                    Some(s.as_str())
                } else {
                    None
                }
            })
            .unwrap();
        let tool = |name: &str, args| Content::tool_call(name, name, args);
        let content = match context.messages.last().unwrap() {
            Message::User(_) if has("chat_start") => match user {
                A | B => tool("chat_start", json!({"title":user,"brief":user})),
                EARLY => tool("chat_list", json!({"includeEnded": true})),
                _ => panic!("sidebar must not reach Main"),
            },
            Message::ToolResult(r) if r.tool_name == "chat_list" => {
                let tasks: Vec<serde_json::Value> =
                    serde_json::from_str(&Content::text_only(&r.content, ""))
                        .unwrap();
                let b = tasks.iter().find(|t| t["title"] == B).unwrap();
                tool("chat_send", json!({"chatId":b["id"],"text":user}))
            }
            Message::User(_) if has("write") => {
                let mut body = if user == A { A } else { V1 }.to_owned();
                for requirement in user.lines() {
                    if requirement == EARLY {
                        body = body.replace("海边", "海边与博物馆");
                        body.truncate(body.find("晚餐").unwrap());
                        body.push_str("晚餐海鲜粥");
                    } else if requirement == LATE {
                        body.truncate(body.find("晚餐").unwrap());
                        body.push_str("晚餐火锅");
                    }
                }
                tool("write", json!({"name":"计划.md","content":body}))
            }
            Message::ToolResult(r) if r.tool_name == "write" => tool(
                "execute_action",
                json!({"action_name":"core:show_file","json_args":{"path":"计划.md"}}),
            ),
            Message::User(_) if has("say") => {
                tool("say", json!({"text":"已完成","complete":true}))
            }
            _ => Content::text("done"),
        };
        reply(model, content, None)
    });
    for (main_first, wait_for_main, expected) in [
        (
            true,
            false,
            "第一天公园，第二天海边与博物馆，第三天晚餐火锅",
        ),
        (true, true, "第一天公园，第二天海边与博物馆，第三天晚餐火锅"),
        (
            false,
            false,
            "第一天公园，第二天海边与博物馆，第三天晚餐海鲜粥",
        ),
    ] {
        let dir = directory();
        let h = open(dir.path(), FIRST, stream.clone()).unwrap();
        let a = h.submit(A).unwrap();
        let b = h.submit(B).unwrap();
        let first = observe(&h, |s| {
            s.tasks.len() == 2 && s.tasks.iter().all(|t| t.status == "done")
        })
        .await;
        let task = &first.tasks[1];
        let old = first
            .messages
            .iter()
            .find(|m| m.reply_to.as_ref() == Some(&b))
            .unwrap();
        let v1 = &old.assets[0].id;
        assert_eq!(h.open_asset(&b, v1).unwrap(), V1.as_bytes());
        let main = if main_first {
            Some(h.submit(EARLY).unwrap())
        } else {
            None
        };
        if wait_for_main {
            observe(&h, |s| {
                s.tasks[1].revision == 2 && s.tasks[1].status == "done"
            })
            .await;
        }
        let side_id = uuid::Uuid::now_v7().to_string();
        h.input_submit(serde_json::from_value(json!({
            "inputId":side_id,"taskId":task.id,"expectedRevision":if wait_for_main {"2"} else {"1"},
            "kind":"message","text":LATE,"uploadIds":[],"waitId":null
        })).unwrap()).unwrap();
        let main_id = main.unwrap_or_else(|| h.submit(EARLY).unwrap());
        let last = if main_first { &side_id } else { &main_id };
        let result = observe(&h, |s| {
            s.tasks[1].revision == 3 && s.tasks[1].status == "done"
        })
        .await;
        assert_eq!(result.tasks.len(), 2);
        assert_eq!(json!(result.tasks[0]), json!(first.tasks[0]));
        assert_eq!(result.tasks[0].source, a);
        assert_eq!(result.tasks[1].source, b);
        assert_eq!(result.tasks[1].received, 3);
        assert_eq!(h.open_asset(&b, v1).unwrap(), V1.as_bytes());
        let replies = result
            .messages
            .iter()
            .filter(|m| {
                m.assets
                    .iter()
                    .any(|f| f.task == task.id && f.revision == 3)
            })
            .collect::<Vec<_>>();
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0].reply_to.as_ref(), Some(last));
        assert_eq!(
            h.open_asset(last, &replies[0].assets[0].id).unwrap(),
            expected.as_bytes()
        );
    }
}

#[tokio::test]
async fn later_main_cannot_reuse_a_previous_messages_real_upload() {
    use flowy_pa_harness::UploadBinding;
    use sha2::{Digest, Sha256};
    let dir = directory();
    let private = "光帆编号19";
    let upload = UploadBinding {
        upload_id: uuid::Uuid::now_v7().to_string(),
        sha256: format!("{:x}", Sha256::digest(private)),
        name: "计划.md".into(),
        text: private.into(),
    };
    let previous = upload.upload_id.clone();
    let task = Arc::new(std::sync::OnceLock::<String>::new());
    let target = task.clone();
    let blocked = Arc::new(AtomicUsize::new(0));
    let calls = blocked.clone();
    let stream = stream_fn(move |model, context, _| {
        let main = context.tools.iter().any(|tool| tool.name == "chat_start");
        let content = match context.messages.last().unwrap() {
            Message::User(u) if main => {
                let rpi_ai::UserContent::Text(text) = &u.content else {
                    panic!("text required")
                };
                assert!(
                    !context
                        .system_prompt
                        .as_deref()
                        .unwrap()
                        .contains(private)
                );
                if text == "记录甲" {
                    Content::tool_call(
                        "new",
                        "chat_start",
                        json!({"title":"甲","brief":"记录甲","upload_ids":[previous]}),
                    )
                } else {
                    calls.fetch_add(1, Ordering::SeqCst);
                    if text == "整理乙" {
                        Content::tool_call(
                            "other",
                            "chat_start",
                            json!({"title":"乙","brief":"整理乙","upload_ids":[previous]}),
                        )
                    } else {
                        Content::tool_call(
                            "edit",
                            "chat_send",
                            json!({"chatId":target.get().unwrap(),"text":"改稿","upload_ids":[previous]}),
                        )
                    }
                }
            }
            _ => Content::text("done"),
        };
        reply(model, content, None)
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    let input = serde_json::from_value(json!({
        "inputId":uuid::Uuid::now_v7().to_string(),"taskId":null,"expectedRevision":null,
        "kind":"message","text":"记录甲","uploadIds":[upload.upload_id],"waitId":null
    })).unwrap();
    h.input_submit_with_uploads(input, &[upload]).unwrap();
    let first =
        observe(&h, |s| s.messages[0].status == "done" && s.tasks.len() == 1)
            .await;
    task.set(first.tasks[0].id.clone()).unwrap();
    for text in ["整理乙", "改稿"] {
        let key = h.submit(text).unwrap();
        let s = observe(&h, |s| {
            s.messages.iter().any(|m| {
                m.id == key
                    && matches!(m.status.as_str(), "interrupted" | "done")
            })
        })
        .await;
        assert_eq!(s.tasks.len(), 1);
        assert_eq!(s.tasks[0].revision, 1);
        assert_eq!(s.tasks[0].requests.len(), 1);
        assert!(h.input_get(&key).unwrap().links.is_empty());
    }
    assert_eq!(blocked.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn main_turn_is_assigned_only_at_dispatch_and_persists_with_its_reply() {
    let dir = directory();
    let gate = Arc::new(Gate::default());
    let held = gate.clone();
    let stream = stream_fn(move |model, ctx, _| {
        let (answer, pause) = match ctx.messages.last().unwrap() {
            Message::User(user) => match &user.content {
                rpi_ai::UserContent::Text(s) if s == "第一问" => {
                    ("第一答", Some(held.clone()))
                }
                rpi_ai::UserContent::Text(s) if s == "第二问" => {
                    ("第二答", None)
                }
                _ => panic!("unexpected question"),
            },
            Message::ToolResult(r) if r.tool_name == "say" && !r.is_error => {
                return reply(model, Content::text("已回答"), None);
            }
            _ => panic!("unexpected step"),
        };
        reply(
            model,
            Content::tool_call("say-once", "say", json!({"text":answer})),
            pause,
        )
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    let first = h.submit("第一问").unwrap();
    gate.wait().await;
    let second = h.submit("第二问").unwrap();
    let running = h.input_get(&first).unwrap();
    let queued = h.input_get(&second).unwrap();
    eprintln!("main-turn-held {}", json!([running, queued]));
    assert_eq!(running.disposition, Some("started"));
    assert_eq!(queued.disposition, Some("queued"));
    assert!(queued.turn_id.is_none());
    let first_turn = running.turn_id.as_deref().expect("running Main turn");
    assert!(!first_turn.is_empty());
    assert_ne!(first_turn, first);
    gate.finish().await;
    let settled = observe(&h, |s| {
        s.messages
            .iter()
            .any(|m| m.id == second && m.status == "done")
    })
    .await;
    let next = h.input_get(&second).unwrap();
    let second_turn = next.turn_id.as_deref().expect("second Main turn");
    assert!(!second_turn.is_empty());
    assert_ne!(second_turn, second);
    assert_ne!(first_turn, second_turn);
    assert_eq!(h.input_get(&first).unwrap(), running);
    assert_eq!(settled.messages.len(), 4);
    for (input, turn, text) in [
        (&first, first_turn, "第一答"),
        (&second, second_turn, "第二答"),
    ] {
        let original =
            settled.messages.iter().find(|m| &m.id == input).unwrap();
        let answer = settled
            .messages
            .iter()
            .find(|m| m.reply_to.as_ref() == Some(input))
            .unwrap();
        assert_eq!(original.status, "done");
        assert_eq!(original.turn_id.as_deref(), Some(turn));
        assert_eq!(answer.turn_id, original.turn_id);
        assert_eq!(answer.text, text);
        assert_eq!(answer.origin, "main");
    }
    drop(h);
    let calls = Arc::new(AtomicUsize::new(0));
    let reopened = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    assert_eq!(reopened.input_get(&first).unwrap(), running);
    assert_eq!(reopened.input_get(&second).unwrap(), next);
    assert_eq!(
        json!(reopened.snapshot().unwrap().messages),
        json!(settled.messages)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_private_attempt_survives_settlement_without_refreshing_the_view() {
    use flowy_pa_harness::AttemptRef;
    let dir = directory();
    let gate = Arc::new(Gate::default());
    let held = gate.clone();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, _, _| {
            reply(model, Content::text("done"), Some(held.clone()))
        }),
    )
    .unwrap();
    let input = h.submit("登记测试").unwrap();
    gate.wait().await;
    let turn = h.input_get(&input).unwrap().turn_id;
    let record = h.attempt_recorder();
    let read = h.attempt_lookup();
    let reference = AttemptRef {
        owner: "opaque-owner".into(),
        turn_id: uuid::Uuid::now_v7().to_string(),
        inference: uuid::Uuid::now_v7().to_string(),
        session: format!("chat/{input}"),
        route: "test-route".into(),
        reserved_at_ms: 1700000000000,
    };
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    record(reference.clone()).unwrap();
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    assert_eq!(
        read("opaque-owner", &input).unwrap(),
        std::slice::from_ref(&reference)
    );
    gate.finish().await;
    let state = observe(&h, |s| s.messages[0].status == "interrupted").await;
    assert!(!json!(state).to_string().contains(&reference.turn_id));
    eprintln!(
        "main-turn-interrupted {}",
        json!(h.input_get(&input).unwrap())
    );
    let original = turn.as_deref().expect("Main turn before interruption");
    assert_ne!(original, input);
    assert_ne!(original, reference.turn_id);
    assert_ne!(original, reference.inference);
    assert_eq!(state.messages[0].turn_id, turn);
    assert_eq!(h.input_get(&input).unwrap().turn_id, turn);
    drop(h);
    assert!(read("opaque-owner", &input).is_err());
    let calls = Arc::new(AtomicUsize::new(0));
    let reopened = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    assert_eq!(
        reopened.attempt_lookup()("opaque-owner", &input).unwrap(),
        [reference]
    );
    assert_eq!(reopened.input_get(&input).unwrap().turn_id, turn);
    assert_eq!(reopened.snapshot().unwrap().messages[0].turn_id, turn);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[derive(Default)]
struct Load {
    held: [Notify; 9],
    starts: [AtomicUsize; 9],
    rejected: AtomicUsize,
    live: std::sync::Mutex<Vec<(usize, tokio_util::sync::CancellationToken)>>,
    peak: AtomicUsize,
}

fn load_stream(load: Arc<Load>) -> StreamFn {
    stream_fn(move |model, context, options| {
        let has = |name: &str| context.tools.iter().any(|t| t.name == name);
        let input = context
            .messages
            .iter()
            .rev()
            .find_map(|m| {
                if let Message::User(u) = m
                    && let rpi_ai::UserContent::Text(s) = &u.content
                {
                    Some(s.as_str())
                } else {
                    None
                }
            })
            .unwrap();
        let tool = |name: &str, args| Content::tool_call(name, name, args);
        if has("write") {
            // The worker index belongs to the initial brief. The latest user
            // message may be a distinct answer to the task's question.
            let Some(Message::User(first)) = context.messages.first() else {
                panic!("missing original brief")
            };
            let rpi_ai::UserContent::Text(brief) = &first.content else {
                panic!("missing worker index")
            };
            if input == "周五" {
                assert_eq!(brief, "0");
                assert!(
                    matches!(context.messages.get(1),Some(Message::Assistant(m)) if Content::text_only(&m.content,"")=="请告知时间")
                );
            }
            let index = brief.lines().next().unwrap().parse::<usize>().unwrap();
            load.starts[index].fetch_add(1, Ordering::SeqCst);
            let mut live = load.live.lock().unwrap();
            live.retain(|(_, signal)| !signal.is_cancelled());
            assert!(live.iter().all(|(i, _)| *i != index));
            live.push((index, options.signal.clone()));
            load.peak.fetch_max(live.len(), Ordering::SeqCst);
            drop(live);
            let release = load.clone();
            let (mut send, stream) = create_assistant_message_event_stream();
            let mut result = AssistantMessage::empty(
                model.api.clone(),
                model.provider.clone(),
                model.id.clone(),
                0,
            );
            result.content.push(Content::text("done"));
            result.stop_reason = DoneReason::Stop.into();
            let signal = options.signal.clone();
            tokio::spawn(async move {
                if signal
                    .run_until_cancelled(release.held[index].notified())
                    .await
                    .is_none()
                {
                    return;
                }
                send.push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message: result,
                })
                .await;
            });
            return stream;
        }
        let reply_content = if has("chat_start") {
            let count = context
                .messages
                .iter()
                .filter(|m| matches!(m, Message::ToolResult(_)))
                .count();
            let create = |label: &str| {
                tool("chat_start", json!({"title":"同名","brief":label}))
            };
            if let Some(Message::ToolResult(r)) = context.messages.last()
                && Content::text_only(&r.content, "").contains("task_limit")
            {
                load.rejected.fetch_add(1, Ordering::SeqCst);
                tool("say", json!({"text":"第五项未创建"}))
            } else {
                match (input, count) {
                    ("一轮五件", n) if n < 5 => create(&n.to_string()),
                    ("再交办四件", n) if n < 4 => {
                        create(&(n + 4).to_string())
                    }
                    ("闰年二月和进度", 0) => {
                        tool("chat_list", json!({}))
                    }
                    ("闰年二月和进度", 1) => {
                        let Some(Message::ToolResult(r)) =
                            context.messages.last()
                        else {
                            panic!("missing tasks")
                        };
                        let tasks: serde_json::Value = serde_json::from_str(
                            &Content::text_only(&r.content, ""),
                        )
                        .unwrap();
                        tool(
                            "say",
                            json!({"text":format!("29天，末项{}",tasks.as_array().unwrap().last().unwrap()["status"].as_str().unwrap()), "kind":"answer"}),
                        )
                    }
                    (_, 0) => create(input),
                    _ => Content::text("done"),
                }
            }
        } else {
            Content::text("done")
        };
        reply(model, reply_content, None)
    })
}

#[tokio::test]
async fn one_main_input_can_start_at_most_four_distinct_tasks() {
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load.clone())).unwrap();
    let key = h.submit("一轮五件").unwrap();
    let s = observe(&h, |s| s.messages[0].status == "done").await;
    assert_eq!(s.tasks.len(), 4);
    assert_eq!(load.rejected.load(Ordering::SeqCst), 1);
    let notices: Vec<_> = s
        .messages
        .iter()
        .filter(|m| m.reply_to.as_ref() == Some(&key))
        .collect();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.contains("第五项未创建"));
    assert!(notices[0].text.contains("没有排队"));
    assert_eq!(h.submit_once(&key, "一轮五件").unwrap(), key);
    assert_eq!(h.input_get(&key).unwrap().links.len(), 4);
    assert_eq!(load.starts[4].load(Ordering::SeqCst), 0);
    h.submit("4").unwrap();
    observe(&h, |s| s.tasks.len() == 5).await;
}

async fn hold_separate_tasks(
    h: &Harness,
    load: &Load,
    count: usize,
) -> Snapshot {
    for n in 0..count {
        h.submit(&n.to_string()).unwrap();
    }
    observe(h, |s| {
        s.tasks.len() == count
            && s.tasks
                .iter()
                .all(|t| t.status == "running" && t.received == 1)
            && load.starts[..count]
                .iter()
                .all(|n| n.load(Ordering::SeqCst) == 1)
    })
    .await
}

#[tokio::test]
async fn independent_turns_do_not_share_a_start_budget_or_block_main() {
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load.clone())).unwrap();
    let mut count = 0;
    for (text, expected) in [("一轮五件", 4), ("再交办四件", 4), ("8", 1)]
    {
        let input = h.submit(text).unwrap();
        count += expected;
        let view = observe(&h, |s| {
            s.tasks.len() == count
                && s.tasks
                    .iter()
                    .all(|t| t.received == 1 && t.status == "running")
                && load.starts[..count]
                    .iter()
                    .all(|n| n.load(Ordering::SeqCst) == 1)
        })
        .await;
        assert_eq!(h.input_get(&input).unwrap().links.len(), expected);
        assert_eq!(
            view.tasks.iter().filter(|t| t.source == input).count(),
            expected
        );
    }
    let start = std::time::Instant::now();
    let progress = h.submit("闰年二月和进度").unwrap();
    let s = observe(&h, |s| {
        s.messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&progress))
    })
    .await;
    let response = start.elapsed();
    assert!(
        s.messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&progress)
                && m.text == "29天，末项running")
    );
    assert_eq!(load.rejected.load(Ordering::SeqCst), 1);
    let peak = load.peak.load(Ordering::SeqCst);
    println!(
        "work-load {}",
        json!({"peak":peak,"mainResponseUs":response.as_micros()})
    );
    assert_eq!(peak, count);
    assert!(load.starts.iter().all(|n| n.load(Ordering::SeqCst) == 1));
}

#[tokio::test]
async fn a_persisted_queue_survives_reopen_without_resend() {
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load.clone())).unwrap();
    let initial = hold_separate_tasks(&h, &load, 1).await;
    let task = &initial.tasks[0];
    h.input_submit(control(task, "pause")).unwrap();
    let paused = h.snapshot().unwrap();
    let resume = control(&paused.tasks[0], "resume");
    // The current-thread runtime cannot poll the resumed turn until we yield.
    let saved = h.input_submit(resume.clone()).unwrap();
    assert_eq!(saved.disposition, Some("queued"));
    let queued = h.snapshot().unwrap();
    assert_eq!(queued.tasks[0].status, "queued");
    assert_eq!(queued.tasks[0].received, 1);
    assert_eq!(queued.tasks[0].revision, 2);
    drop(h);
    let calls = Arc::new(AtomicUsize::new(0));
    let h = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let receipt = h.input_get(&resume.input_id).unwrap();
    assert_eq!(receipt.links[0].task_id, task.id);
    assert_eq!(receipt.links[0].received, "1");
    assert_eq!(receipt.links[0].revision, "2");
    assert_eq!(h.input_submit(resume).unwrap(), receipt);
    let s = h.snapshot().unwrap();
    assert_eq!(s.tasks.len(), 1);
    assert_eq!(s.tasks[0].id, task.id);
    assert_eq!(s.tasks[0].status, "interrupted");
    tokio::task::yield_now().await;
    assert_eq!(load.starts[0].load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn notice_is_a_publication_and_never_an_input() {
    use flowy_pa_harness::{Input, InputError};
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let start = || open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let h = start();
    let key = "schedule/opaque-marker/2026-12-29";
    let text = "会议提醒·只用于主聊展示";
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    assert!(h.notice_get(key).unwrap().is_none());
    assert!(h.publish_notice("", text).is_err());
    assert!(h.publish_notice("a\0b", text).is_err());
    assert!(h.publish_notice(key, " \n").is_err());
    assert!(h.publish_notice(key, "x\0y").is_err());
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    let id = h.publish_notice(key, text).unwrap();
    assert_ne!(key, id);
    let saved = h.snapshot_since(&mut cursor).unwrap().unwrap();
    assert_eq!(saved.messages.len(), 1);
    assert!(saved.tasks.is_empty());
    let row = h.notice_get(key).unwrap().unwrap();
    assert_eq!(row.id, id);
    assert_eq!(row.origin, "notice");
    assert_eq!(row.text, text);
    assert!(row.created_at.is_some());
    assert!(row.reply_to.is_none());
    assert!(!serde_json::to_string(&saved).unwrap().contains(key));
    assert_eq!(h.publish_notice(key, text).unwrap(), id);
    assert!(h.publish_notice(key, "changed").is_err());
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    let same:Input=serde_json::from_value(json!({"inputId":id,"taskId":null,
        "expectedRevision":null,"kind":"message","text":text,"uploadIds":[],"waitId":null})).unwrap();
    assert_eq!(h.input_get(&id).unwrap().intake, "unknown");
    assert_eq!(h.input_submit(same.clone()), Err(InputError::InvalidInput));
    drop(h);
    let cold = Harness::read_snapshot(dir.path(), FIRST).unwrap();
    assert_eq!(cold.input_get(&id).unwrap().intake, "unknown");
    assert_eq!(cold.replay(&same), Err(InputError::InvalidInput));
    let h = start();
    assert_eq!(h.publish_notice(key, text).unwrap(), id);
    assert_eq!(
        h.notice_get(key).unwrap().unwrap().created_at,
        row.created_at
    );
    let other = open(dir.path(), SECOND, count_requests(&calls)).unwrap();
    assert!(other.notice_get(key).unwrap().is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn app_storage_scope_rollback_and_cursor_survive_restart() {
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let start = || open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let h = start();
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    assert!(h.app_store("").is_err());
    assert!(h.app_store("other\0app").is_err());
    let app = h.app_store("morning-brief").unwrap();
    let schedule = h.app_store("schedule").unwrap();
    app.transaction(|tx| {
        for k in ["public/1", "public/3", "public/2", "%_", "ab"] {
            tx.put(k, k)?;
        }
        tx.put("public/1", "updated")?;
        assert_eq!(tx.get("public/1")?.as_deref(), Some("updated"));
        let page = tx.list("public/", None, 2)?;
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].0, "public/3");
        assert_eq!(page[1].0, "public/2");
        assert_eq!(
            tx.list("public/", Some(&page[1].0), 2)?,
            [("public/1".into(), "updated".into())]
        );
        assert_eq!(tx.list("%_", None, 5)?.len(), 1);
        assert!(tx.list("", None, 0).is_err());
        assert!(tx.list("", None, usize::MAX).is_err());
        Ok(())
    })
    .unwrap();
    assert!(
        schedule
            .transaction(|tx| tx.list("", None, 21))
            .unwrap()
            .is_empty()
    );
    let rejected: Result<(), String> = app.transaction(|tx| {
        tx.put("schema", "next")?;
        tx.put("public/1", "uncommitted")?;
        Err("migration interrupted".into())
    });
    assert!(rejected.is_err());
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    drop(h);
    assert!(app.transaction(|tx| tx.get("schema")).is_err());
    let h = start();
    let app = h.app_store("morning-brief").unwrap();
    assert!(app.transaction(|tx| tx.get("schema")).unwrap().is_none());
    assert_eq!(
        app.transaction(|tx| tx.get("public/1")).unwrap().as_deref(),
        Some("updated")
    );
    assert!(h.snapshot().unwrap().messages.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn application_work_stays_private_and_starts_once_while_other_tasks_run()
{
    use flowy_pa_harness::{AppWorkRequest, AppWorkState};
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load.clone())).unwrap();
    hold_separate_tasks(&h, &load, 4).await;
    let gate = Arc::new(Gate::default());
    let calls = Arc::new(AtomicUsize::new(0));
    h.register_work_resolver(Arc::new({
        let gate = gate.clone();
        let calls = calls.clone();
        move |_, _, _| {
            let gate = gate.clone();
            let calls = calls.clone();
            Ok((
                Model::new(
                    "local",
                    "Local",
                    Api::Other("local".into()),
                    "local",
                    "",
                ),
                stream_fn(move |m, ctx, _| {
                    assert!(ctx.tools.is_empty());
                    calls.fetch_add(1, Ordering::SeqCst);
                    reply(m, Content::text("ignored"), Some(gate.clone()))
                }),
            ))
        }
    }))
    .unwrap();
    let job = AppWorkRequest {
        completion: None,
        operation: "manual/one".into(),
        owner: "owner".into(),
        generation: "one".into(),
        instruction: "Order the supplied ids".into(),
        input: "[1]".into(),
    };
    let store = h.app_store("morning-brief").unwrap();
    let saved = store.start_work(&job).unwrap();
    for _ in 0..5 {
        tokio::task::yield_now().await;
        assert_eq!(store.start_work(&job).unwrap(), saved);
    }
    gate.wait().await;
    let snapshot = h.snapshot().unwrap();
    assert_eq!(snapshot.tasks.len(), 4);
    assert!(snapshot.tasks.iter().all(|t| t.status == "running"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(store.lookup_work(&job).unwrap(), Some(saved));
    drop(h);
    gate.finish().await;
    assert!(store.lookup_work(&job).is_err());
    let h = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let store = h.app_store("morning-brief").unwrap();
    let found = store.lookup_work(&job).unwrap().unwrap();
    assert_eq!(found.state, AppWorkState::Pending);
    assert_eq!(store.start_work(&job).unwrap(), found);
    assert_eq!(h.snapshot().unwrap().tasks.len(), 4);
    tokio::task::yield_now().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn application_work_is_private_bounded_and_recoverable() {
    use flowy_pa_harness::{AppWorkRequest, AppWorkState, Input, InputError};
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let h = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let store = h.app_store("morning-brief").unwrap();
    let job = AppWorkRequest {
        completion: None,
        operation: "daily/plan/2026-12-29".into(),
        owner: "test-owner".into(),
        generation: "grant-a".into(),
        instruction: "return ordered ids".into(),
        input: "[\"a\"]".into(),
    };
    assert!(store.start_work(&job).is_err());
    assert!(store.lookup_work(&job).unwrap().is_none());
    let gate = Arc::new(Gate::default());
    let seen = Arc::new(AtomicUsize::new(0));
    h.register_work_resolver(Arc::new({
        let gate = gate.clone();
        let seen = seen.clone();
        move |task_id, revision, _| {
            let key = format!("work/{task_id}/{revision}");
            let gate = gate.clone();
            let seen = seen.clone();
            Ok((
                Model::new(
                    "local",
                    "Local",
                    Api::Other("local".into()),
                    "local",
                    "",
                ),
                stream_fn(move |model, ctx, opts| {
                    assert_eq!(opts.session_id.as_deref(), Some(key.as_str()));
                    assert!(ctx.tools.is_empty());
                    seen.fetch_add(1, Ordering::SeqCst);
                    reply(model, Content::text("[\"a\"]"), Some(gate.clone()))
                }),
            ))
        }
    }))
    .unwrap();
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap();
    let original = store.start_work(&job).unwrap();
    assert_eq!(original.state, AppWorkState::Pending);
    gate.wait().await;
    assert_eq!(store.lookup_work(&job).unwrap().unwrap(), original);
    assert_eq!(store.start_work(&job).unwrap(), original);
    assert!(h.snapshot().unwrap().tasks.is_empty());
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    let stop: Input = serde_json::from_value(
        json!({"inputId":uuid::Uuid::now_v7().to_string(),
        "expectedRevision":"1","taskId":original.task_id,"kind":"stop",
        "text":"","uploadIds":[],"waitId":null}),
    )
    .unwrap();
    assert_eq!(h.input_submit(stop), Err(InputError::NotFound));
    for changed in [
        AppWorkRequest {
            owner: "other".into(),
            ..job.clone()
        },
        AppWorkRequest {
            generation: "grant-b".into(),
            ..job.clone()
        },
        AppWorkRequest {
            input: "changed".into(),
            ..job.clone()
        },
    ] {
        assert!(store.start_work(&changed).is_err());
        assert!(store.lookup_work(&changed).is_err());
    }
    gate.finish().await;
    let done = timeout(LIMIT, async {
        loop {
            let current = store.lookup_work(&job).unwrap().unwrap();
            if current.state != AppWorkState::Pending {
                break current;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(done.task_id, original.task_id);
    assert_eq!(done.state, AppWorkState::Complete("[\"a\"]".into()));
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    drop(h);
    tokio::task::yield_now().await;
    let h = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let store = h.app_store("morning-brief").unwrap();
    assert_eq!(store.lookup_work(&job).unwrap().unwrap(), done);
    assert_eq!(store.start_work(&job).unwrap(), done);
    assert!(h.snapshot().unwrap().tasks.is_empty());
    assert!(h.snapshot().unwrap().messages.is_empty());
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

fn control(
    task: &flowy_pa_harness::Task,
    kind: &str,
) -> flowy_pa_harness::Input {
    serde_json::from_value(json!({"inputId":uuid::Uuid::now_v7().to_string(),
        "taskId":task.id,"expectedRevision":task.revision.to_string(),
        "kind":kind,"text":"","uploadIds":[],"waitId":null}))
    .unwrap()
}

#[tokio::test]
async fn pause_and_resume_only_restart_the_selected_task() {
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load.clone())).unwrap();
    let initial = hold_separate_tasks(&h, &load, 5).await;
    let pause = control(&initial.tasks[0], "pause");
    h.input_submit(pause.clone()).unwrap();
    let state = observe(&h, |s| {
        s.tasks[0].status == "paused" && s.tasks[4].received == 1
    })
    .await;
    h.input_submit(pause).unwrap();
    h.input_submit(control(&state.tasks[0], "resume")).unwrap();
    assert_eq!(h.snapshot().unwrap().tasks[0].status, "queued");
    assert_eq!(load.starts[0].load(Ordering::SeqCst), 1);
    observe(&h, |s| {
        s.tasks[0].status == "running"
            && load.starts[0].load(Ordering::SeqCst) == 2
    })
    .await;
    assert!(
        load.starts[1..5]
            .iter()
            .all(|n| n.load(Ordering::SeqCst) == 1)
    );
}

fn question_stream(name: &'static str) -> StreamFn {
    stream_fn(move |model, context, _| {
        let has =
            |name: &str| context.tools.iter().any(|tool| tool.name == name);
        let content = if !matches!(
            context.messages.last(),
            Some(Message::User(_))
        ) {
            Content::text("done")
        } else if has("chat_start") {
            Content::tool_call(
                "start",
                "chat_start",
                json!({"title":"通知","brief":"发出通知"}),
            )
        } else if has("write") && name == "ask_question" {
            Content::tool_call(
                "ask",
                "ask_question",
                json!({"questions":[{"id":"q1","question":"请提供通知地点","type":"text"}]}),
            )
        } else if has("write") {
            Content::tool_call(
                "request",
                "execute_action",
                json!({
                "action_name":name, "json_args":{"target":"指定一组","content":"会议改为周四","fee":"0.00"}}),
            )
        } else {
            Content::text("done")
        };
        reply(model, content, None)
    })
}

async fn settled_task(h: &Harness) -> Snapshot {
    observe(h, |s| {
        s.tasks.first().is_some_and(|t| {
            !matches!(
                t.status.as_str(),
                "running" | "queued" | "pending_report"
            )
        })
    })
    .await
}

fn travel_questions() -> StreamFn {
    stream_fn(|model, ctx, _| {
        let has = |name: &str| ctx.tools.iter().any(|t| t.name == name);
        let content = if has("chat_start") {
            match ctx
                .messages
                .iter()
                .filter(|m| matches!(m, Message::ToolResult(_)))
                .count()
            {
                0 => Content::tool_call(
                    "a",
                    "chat_start",
                    json!({"title":"预订","brief":"甲组出差"}),
                ),
                1 => Content::tool_call(
                    "b",
                    "chat_start",
                    json!({"title":"预订","brief":"乙组出差"}),
                ),
                _ => Content::text("done"),
            }
        } else if has("ask_question") {
            let first=ctx.messages.iter().any(|m|matches!(m,Message::User(u) if matches!(&u.content,rpi_ai::UserContent::Text(s) if s=="甲组出差")));
            let prompt = if first {
                "上午还是下午？"
            } else {
                "高铁还是飞机？"
            };
            Content::tool_call(
                "ask",
                "ask_question",
                json!({"questions":[{"id":"q1","question":prompt,"type":"text"}]}),
            )
        } else {
            Content::text("done")
        };
        reply(model, content, None)
    })
}

#[tokio::test]
async fn same_title_information_wait_preserves_only_its_question_and_answer_after_restart()
 {
    let dir = directory();
    let h = open(dir.path(), FIRST, travel_questions()).unwrap();
    h.submit("给两组分别安排出差").unwrap();
    let s = observe(&h, |s| {
        s.tasks.len() == 2
            && s.tasks.iter().all(|t| t.status == "waiting")
            && s.messages[0].status == "done"
    })
    .await;
    let [a, b] = s.tasks.as_slice() else { panic!() };
    assert_eq!(a.title, b.title);
    assert_ne!(a.id, b.id);
    assert_eq!(a.waiting.as_ref().unwrap().prompt, "上午还是下午？");
    assert_eq!(b.waiting.as_ref().unwrap().prompt, "高铁还是飞机？");
    drop(h);
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = calls.clone();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, ctx, opts| {
            if ctx.tools.iter().any(|t| t.name == "write") {
                let dialogue = ctx
                    .messages
                    .iter()
                    .filter_map(|m| match m {
                        Message::User(u) => match &u.content {
                            rpi_ai::UserContent::Text(s) => {
                                Some(("user", s.clone()))
                            }
                            _ => None,
                        },
                        Message::Assistant(a) => Some((
                            "assistant",
                            Content::text_only(&a.content, ""),
                        )),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                log.lock()
                    .unwrap()
                    .push((opts.session_id.clone(), dialogue));
            }
            reply(model, Content::text("done"), None)
        }),
    )
    .unwrap();
    let mut answer = control(b, "message");
    answer.text = "第二个".into();
    answer.wait_id = Some(a.waiting.as_ref().unwrap().wait_id.clone());
    assert_eq!(
        h.input_submit(answer.clone()),
        Err(flowy_pa_harness::InputError::StaleWait)
    );
    assert!(calls.lock().unwrap().is_empty());
    answer.wait_id = Some(b.waiting.as_ref().unwrap().wait_id.clone());
    let input_id = answer.input_id.clone();
    h.input_submit(answer.clone()).unwrap();
    let s = observe(&h, |s| {
        s.tasks[1].received == 2 && !calls.lock().unwrap().is_empty()
    })
    .await;
    let receipt = h.input_submit(answer).unwrap();
    assert_eq!(receipt.links[0].task_id, b.id);
    assert_eq!(receipt.disposition, Some("started"));
    assert!(receipt.turn_id.is_some());
    assert_eq!(s.tasks[0].status, "waiting");
    assert_eq!(s.tasks[0].revision, 1);
    assert_eq!(
        *calls.lock().unwrap(),
        vec![(
            Some(format!("work/{}/2", b.id)),
            vec![
                ("user", "乙组出差".to_owned()),
                ("assistant", "高铁还是飞机？".to_owned()),
                ("user", "第二个".to_owned()),
            ]
        )]
    );
    drop(h);
    let cold = Harness::read_snapshot(dir.path(), FIRST).unwrap();
    assert_eq!(cold.input_get(&input_id).unwrap(), receipt);
    let history = cold
        .messages
        .iter()
        .filter(|m| m.task_id.as_deref() == Some(b.id.as_str()))
        .map(|m| (m.origin.as_str(), m.text.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(history, [("work", "高铁还是飞机？"), ("user", "第二个")]);
}

#[tokio::test]
async fn information_wait_is_bound_to_the_original_task_after_restart() {
    let dir = directory();
    let h = open(dir.path(), FIRST, question_stream("ask_question")).unwrap();
    h.submit("缺少材料时先向我问清楚").unwrap();
    let state = settled_task(&h).await;
    let t = &state.tasks[0];
    assert_eq!(t.status, "waiting");
    let wait = &json!(t)["waiting"];
    assert_eq!(wait["kind"], "information");
    assert_eq!(wait["prompt"], "请提供通知地点");
    drop(h);
    let calls = Arc::new(AtomicUsize::new(0));
    let h = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    let s = h.snapshot().unwrap();
    assert_eq!(json!(s.tasks[0])["waiting"], *wait);
    let mut answer = control(t, "message");
    answer.text = "博物馆".into();
    answer.wait_id = Some(uuid::Uuid::now_v7().to_string());
    let stale = h.input_submit(answer.clone()).unwrap_err();
    println!("work-oldWait {}", json!(stale.code()));
    assert_eq!(stale, flowy_pa_harness::InputError::StaleWait);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    answer.wait_id = Some(wait["wait_id"].as_str().unwrap().to_owned());
    h.input_submit(answer.clone()).unwrap();
    assert_eq!(h.snapshot().unwrap().tasks[0].revision, t.revision + 1);
    answer.input_id = uuid::Uuid::now_v7().to_string();
    let stale = h.input_submit(answer).unwrap_err();
    println!("work-stale {}", json!(stale.code()));
    assert_eq!(stale, flowy_pa_harness::InputError::StaleRevision(2));
}

#[tokio::test]
async fn unregistered_action_is_not_a_request_for_approval() {
    let dir = directory();
    let h = open(dir.path(), FIRST, question_stream("example:notify")).unwrap();
    h.submit("发出通知").unwrap();
    let state = settled_task(&h).await;
    assert_eq!(state.tasks[0].status, "interrupted");
    assert!(json!(state.tasks[0])["waiting"].is_null());
}

#[tokio::test]
async fn stopping_is_scoped_and_never_closes_the_main_chat() {
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load.clone())).unwrap();
    let s = hold_separate_tasks(&h, &load, 5).await;
    let stop = control(&s.tasks[0], "stop");
    let receipt = h.input_submit(stop.clone()).unwrap();
    assert_eq!(receipt.disposition, None);
    assert_eq!(receipt.links[0].task_id, s.tasks[0].id);
    observe(&h, |s| s.tasks[4].received == 1).await;
    assert_eq!(h.input_submit(stop).unwrap(), receipt);
    let s = h.snapshot().unwrap();
    assert_eq!(s.tasks[0].status, "stopped");
    assert_eq!(s.tasks[1].status, "running");
    h.submit("5").unwrap();
    observe(&h, |s| s.tasks.len() == 6).await;
}

#[tokio::test]
async fn an_approval_without_a_pending_question_is_stale() {
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load)).unwrap();
    h.submit("0").unwrap();
    let s = observe(&h, |s| !s.tasks.is_empty()).await;
    for kind in ["approve", "decline"] {
        let mut action = control(&s.tasks[0], kind);
        for wait in [Some(uuid::Uuid::now_v7().to_string()), None] {
            action.wait_id = wait;
            assert_eq!(
                h.input_submit(action.clone()),
                Err(flowy_pa_harness::InputError::StaleWait)
            );
        }
    }
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
}
#[tokio::test]
async fn an_authorized_action_needs_the_exact_approval_and_has_one_effect() {
    use flowy_pa_harness::ApprovedAction;
    let dir = directory();
    let h = open(dir.path(), FIRST, question_stream("example:notify")).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    h.register_action(ApprovedAction {
        name: "example:notify".into(),
        scope: "owner-a/generation-1".into(),
        authorize: Arc::new(|op| {
            op.target == "指定一组"
                && op.content == "会议改为周四"
                && op.fee == "0.00"
        }),
        execute: Arc::new(move |op| {
            assert_eq!(op.target, "指定一组");
            assert_eq!(op.content, "会议改为周四");
            assert_eq!(op.fee, "0.00");
            observed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    })
    .unwrap();
    h.submit("请求受控通知").unwrap();
    let s = settled_task(&h).await;
    let task = &s.tasks[0];
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(task.status, "waiting");
    let wait = &json!(task)["waiting"];
    assert_eq!(wait["kind"], "approval");
    for expected in ["指定一组", "会议改为周四", "0.00"] {
        assert!(wait["prompt"].as_str().unwrap().contains(expected));
    }
    let mut approve = control(task, "approve");
    approve.wait_id = Some(wait["wait_id"].as_str().unwrap().to_owned());
    h.input_submit(approve.clone()).unwrap();
    observe(&h, |s| s.tasks[0].status == "done").await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    h.input_submit(approve.clone()).unwrap();
    approve.input_id = uuid::Uuid::now_v7().to_string();
    assert_eq!(
        h.input_submit(approve),
        Err(flowy_pa_harness::InputError::StaleWait)
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn only_the_authorized_input_can_read_one_web_source() {
    use flowy_pa_harness::{WebCapabilities, WebOperation, WebResolver};
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, context, _| {
            let content = if let Some(Message::ToolResult(r)) =
                context.messages.last()
            {
                if r.tool_name == "WebFetch" {
                    assert!(
                        Content::text_only(&r.content, "").contains("控制页")
                    );
                    Content::tool_call("say", "say", json!({"text":"已核验"}))
                } else {
                    Content::text("done")
                }
            } else if context.tools.iter().any(|t| t.name == "WebFetch") {
                assert!(!context.tools.iter().any(|t| t.name == "WebSearch"));
                Content::tool_call(
                    "get",
                    "WebFetch",
                    json!({"url":"https://example.org/control"}),
                )
            } else {
                Content::tool_call("denied", "say", json!({"text":"不可用"}))
            };
            reply(model, content, None)
        }),
    )
    .unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let authorized = key.clone();
    let resolver: WebResolver = Arc::new(move |input, task| {
        if input != authorized || task.is_some() {
            return None;
        }
        let observed = observed.clone();
        let fetch: WebOperation = Arc::new(move |url, signal| {
            assert_eq!(url, "https://example.org/control");
            assert!(!signal.is_cancelled());
            observed.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(json!({"status":"ok","untrusted":true,"source":{"finalUrl":"https://example.org/control","text":"控制页"}}).to_string())
            })
        });
        Some(WebCapabilities {
            search: None,
            fetch: Some(fetch),
        })
    });
    h.register_web(resolver).unwrap();
    h.submit("未授权").unwrap();
    observe(&h, |s| s.messages.iter().any(|m| m.text == "不可用")).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    h.submit_once(&key, "读取已授权页面").unwrap();
    let s = observe(&h, |s| {
        s.messages.iter().any(|m| m.reply_to.as_ref() == Some(&key))
    })
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(s.messages.iter().any(|m| m.text == "已核验"));
}

#[tokio::test]
async fn main_web_tools_coexist_with_applications_and_reminders() {
    use flowy_pa_harness::{
        ApplicationAction, Applications, Reminders, WebCapabilities,
    };
    let dir = directory();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let record = seen.clone();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, context, _| {
            if matches!(context.messages.last(), Some(Message::User(_))) {
                *record.lock().unwrap() =
                    context.tools.iter().map(|t| t.name.clone()).collect();
                return reply(
                    model,
                    Content::tool_call("say", "say", json!({"text":"已确认"})),
                    None,
                );
            }
            reply(model, Content::text("done"), None)
        }),
    )
    .unwrap();
    h.register_web(Arc::new(|_, task| {
        task.is_none().then(|| WebCapabilities {
            search: Some(Arc::new(|_, _| Box::pin(async { Ok("{}".into()) }))),
            fetch: Some(Arc::new(|_, _| Box::pin(async { Ok("{}".into()) }))),
        })
    }))
    .unwrap();
    h.register_applications(Arc::new(|_| {
        Some(Applications {
            revision: 1,
            actions: vec![ApplicationAction {
                name: "demo:read",
                description: "Read demo state",
                writes: false,
                optional_strings: &[],
            }],
            current: Arc::new(|| true),
            execute: Arc::new(|_, _, _| Box::pin(async { Ok(json!({})) })),
        })
    }))
    .unwrap();
    h.register_reminders(Arc::new(|_| {
        Some(Reminders {
            clock: "Now is 2026-12-30T10:00 Asia/Shanghai.".into(),
            execute: Box::new(|_| Ok(json!({"applied":true}))),
        })
    }))
    .unwrap();
    h.submit("帮我查一下深圳天气").unwrap();
    observe(&h, |s| s.messages.iter().any(|m| m.text == "已确认")).await;
    let names = seen.lock().unwrap();
    for expected in [
        "WebSearch",
        "WebFetch",
        "execute_action",
        "defer",
        "chat_start",
        "say",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing {expected} in {names:?}"
        );
    }
    assert!(!names.iter().any(|name| name == "web_read"));
}
#[tokio::test]
async fn concurrent_same_key_neither_spends_more_places_nor_loses_an_accepted_task()
 {
    let dir = directory();
    let load = Arc::new(Load::default());
    let h = open(dir.path(), FIRST, load_stream(load.clone())).unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    assert!(h.submit_once(&key, " ").is_err());
    assert!(h.snapshot().unwrap().messages.is_empty());
    let barrier = std::sync::Barrier::new(6);
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                barrier.wait();
                assert_eq!(h.submit_once(&key, "一轮五件").unwrap(), key);
            });
        }
    });
    let s = observe(&h, |s| s.messages[0].status == "done").await;
    assert_eq!(s.tasks.len(), 4);
    assert_eq!(
        s.messages.iter().filter(|m| m.reply_to.is_none()).count(),
        1
    );
    assert_eq!(load.rejected.load(Ordering::SeqCst), 1);
    assert_eq!(h.input_get(&key).unwrap().links.len(), 4);
}

#[tokio::test]
async fn main_supplies_only_a_depth_hint_to_each_target() {
    let dir = directory();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(|model, context, _| {
            let content =
                if context.tools.iter().any(|t| t.name == "chat_start") {
                    match context
                        .messages
                        .iter()
                        .filter(|m| matches!(m, Message::ToolResult(_)))
                        .count()
                    {
                        0 => Content::tool_call(
                            "a",
                            "chat_start",
                            json!({"title":"同名","brief":"A","depth":"quick"}),
                        ),
                        1 => Content::tool_call(
                            "b",
                            "chat_start",
                            json!({"title":"同名","brief":"B","depth":"deep"}),
                        ),
                        2 => Content::tool_call(
                            "c",
                            "chat_start",
                            json!({"title":"同名","brief":"C"}),
                        ),
                        _ => Content::text("done"),
                    }
                } else {
                    Content::text("done")
                };
            reply(model, content, None)
        }),
    )
    .unwrap();
    let key = h.submit("速读 A，深入 B，整理 C").unwrap();
    let s = observe(&h, |s| {
        s.messages[0].id == key
            && matches!(s.messages[0].status.as_str(), "done" | "interrupted")
    })
    .await;
    assert_eq!(s.tasks.len(), 3);
    for (t, depth) in s.tasks.iter().zip(["quick", "deep", "standard"]) {
        assert_eq!(json!(t)["depth"], depth);
    }
}

#[tokio::test]
async fn two_safe_steering_inputs_share_one_turn_and_keep_separate_receipts() {
    let dir = directory();
    let gates = [Arc::new(Gate::default()), Arc::new(Gate::default())];
    let held = gates.clone();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let spy = seen.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let has = |name: &str| ctx.tools.iter().any(|t| t.name == name);
        if has("chat_start")
            && matches!(ctx.messages.last(), Some(Message::User(_)))
        {
            return reply(
                model,
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"会议","brief":"周三会议"}),
                ),
                None,
            );
        }
        if has("write") {
            let read=ctx.messages.iter().any(|m|matches!(m,Message::ToolResult(t) if t.tool_name=="list_actions"));
            if !read {
                return reply(
                    model,
                    Content::tool_call("read", "list_actions", json!({})),
                    None,
                );
            }
            let prompts = ctx
                .messages
                .iter()
                .filter_map(|m| match m {
                    Message::User(u) => match &u.content {
                        rpi_ai::UserContent::Text(s) => Some(s.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect::<Vec<_>>();
            let mut log = spy.lock().unwrap();
            let gate = held.get(log.len()).cloned();
            log.push((opts.session_id.clone(), prompts));
            return reply(model, Content::text("draft"), gate);
        }
        reply(model, Content::text("ok"), None)
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    let main = h.submit("周三会议").unwrap();
    let mut keys = vec![];
    for (gate, text) in gates.iter().zip(["改到周五", "再改到周六"]) {
        gate.wait().await;
        let s = h.snapshot().unwrap();
        let mut msg = control(&s.tasks[0], "message");
        msg.text = text.into();
        let receipt = h.input_submit(msg.clone()).unwrap();
        assert_eq!(receipt.disposition, Some("queued"));
        assert!(receipt.turn_id.is_none());
        keys.push(msg);
        gate.finish().await;
    }
    let s = observe(&h, |s| {
        s.tasks[0].received == 3 && seen.lock().unwrap().len() >= 3
    })
    .await;
    let id = &s.tasks[0].id;
    let receipts = keys
        .iter()
        .map(|m| h.input_get(&m.input_id).unwrap())
        .collect::<Vec<_>>();
    for (i, r) in receipts.iter().enumerate() {
        assert_eq!(r.disposition, Some("steering"));
        assert_eq!(r.links[0].revision, (i + 2).to_string());
        assert!(r.turn_id.is_some());
        assert_eq!(&h.input_submit(keys[i].clone()).unwrap(), r);
    }
    assert_eq!(receipts[0].turn_id, receipts[1].turn_id);
    assert_ne!(h.input_get(&main).unwrap().disposition, Some("steering"));
    let final_prompts = seen.lock().unwrap().clone();
    assert_eq!(final_prompts.len(), 3);
    for (i, (session, prompts)) in final_prompts.iter().enumerate() {
        assert_eq!(
            session.as_deref(),
            Some(format!("work/{id}/{}", i + 1).as_str())
        );
        assert_eq!(prompts.len(), i + 1);
        assert_eq!(&prompts[1..], &["改到周五", "再改到周六"][..i]);
    }
    drop(h);
    let cold = Harness::read_snapshot(dir.path(), FIRST).unwrap();
    for (m, r) in keys.iter().zip(&receipts) {
        assert_eq!(&cold.input_get(&m.input_id).unwrap(), r);
    }
}

#[tokio::test]
async fn safe_steering_keeps_the_prior_read_in_the_same_pi_turn() {
    let dir = directory();
    let gate = Arc::new(Gate::default());
    let held = gate.clone();
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let evidence = log.clone();
    let stream = stream_fn(move |model, context, options| {
        let tools = |name: &str| context.tools.iter().any(|t| t.name == name);
        if tools("chat_start")
            && matches!(context.messages.last(), Some(Message::User(_)))
        {
            return reply(
                model,
                Content::tool_call(
                    "a",
                    "chat_start",
                    json!({"title":"通知","brief":"周三会议"}),
                ),
                None,
            );
        }
        if tools("write") {
            let has_read=context.messages.iter().any(|m|matches!(m,Message::ToolResult(r) if r.tool_name=="list_actions"));
            let update=context.messages.iter().filter(|m| matches!(m,Message::User(u) if matches!(&u.content,rpi_ai::UserContent::Text(text) if text.contains("周五")))).count();
            if update > 0 {
                evidence.lock().unwrap().push((
                    options.session_id.clone(),
                    has_read,
                    update,
                ));
            } else if has_read {
                return reply(
                    model,
                    Content::text("旧答案"),
                    Some(held.clone()),
                );
            } else {
                return reply(
                    model,
                    Content::tool_call("read", "list_actions", json!({})),
                    None,
                );
            }
        }
        reply(model, Content::text("done"), None)
    });
    let h = open(dir.path(), FIRST, stream.clone()).unwrap();
    let bound = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = bound.clone();
    h.register_work_resolver(Arc::new(move |id, revision, _| {
        seen.lock().unwrap().push((id.to_owned(), revision));
        let expected = format!("work/{id}/{revision}");
        let call = stream.clone();
        Ok((
            Model::new(
                "controlled",
                "Controlled",
                Api::Other("local".into()),
                "local",
                "",
            ),
            stream_fn(move |model, ctx, opts| {
                assert_eq!(opts.session_id.as_ref(), Some(&expected));
                call(model, ctx, opts)
            }),
        ))
    }))
    .unwrap();
    h.submit("周三会议").unwrap();
    gate.wait().await;
    let t = &h.snapshot().unwrap().tasks[0];
    let mut msg = control(t, "message");
    msg.text = "改到周五".into();
    let receipt = h.input_submit(msg.clone()).unwrap();
    assert_eq!(receipt.disposition, Some("queued"));
    assert_eq!(receipt.links[0].received, "1");
    assert_eq!(receipt.links[0].revision, "2");
    gate.finish().await;
    observe(&h, |s| {
        s.tasks[0].received == 2 && !log.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [(Some(format!("work/{}/2", t.id)), true, 1)]
    );
    assert_eq!(
        bound.lock().unwrap().as_slice(),
        [(t.id.clone(), 1), (t.id.clone(), 2)]
    );
    let steered = h.input_get(&msg.input_id).unwrap();
    assert_eq!(steered.disposition, Some("steering"));
    assert_eq!(steered.links[0].received, "2");
    assert_eq!(h.input_submit(msg.clone()).unwrap(), steered);
    assert_eq!(
        h.snapshot().unwrap().input_get(&msg.input_id).unwrap(),
        steered
    );
    assert_ne!(
        h.input_get(&t.source).unwrap().disposition,
        Some("steering")
    );
    drop(h);
    let calls = Arc::new(AtomicUsize::new(0));
    let h = open(dir.path(), FIRST, count_requests(&calls)).unwrap();
    assert_eq!(h.input_get(&msg.input_id).unwrap(), steered);
    assert_eq!(h.input_submit(msg.clone()).unwrap(), steered);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let mut later = control(&h.snapshot().unwrap().tasks[0], "message");
    later.text = msg.text.clone();
    let next = h.input_submit(later).unwrap();
    assert_ne!(next.disposition, Some("steering"));
    assert_eq!(
        h.input_get(&msg.input_id).unwrap().disposition,
        Some("steering")
    );
}
#[tokio::test]
async fn web_permission_is_bound_to_one_work_revision_and_is_not_carried_into_revisions()
 {
    use flowy_pa_harness::WebCapabilities;
    let dir = directory();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, bool)>::new()));
    let log = seen.clone();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, ctx, opts| {
            let has = |name: &str| ctx.tools.iter().any(|t| t.name == name);
            let content = if has("chat_start")
                && matches!(ctx.messages.last(), Some(Message::User(_)))
            {
                assert!(!has("WebFetch") && !has("WebSearch"));
                Content::tool_call(
                    "assign",
                    "chat_start",
                    json!({"title":"核对","brief":"受控页面"}),
                )
            } else if has("write") {
                if matches!(ctx.messages.last(), Some(Message::User(_))) {
                    log.lock().unwrap().push((
                        opts.session_id.clone().unwrap(),
                        has("WebFetch"),
                    ));
                }
                if has("WebFetch") {
                    let n = ctx
                        .messages
                        .iter()
                        .filter(|m| matches!(m, Message::ToolResult(_)))
                        .count();
                    if n == 0 {
                        Content::tool_call(
                            "read-0",
                            "WebFetch",
                            json!({"url":"https://example.org/ref"}),
                        )
                    } else {
                        Content::text("已核对")
                    }
                } else {
                    Content::text("无网修订")
                }
            } else if has("say") && !has("chat_start") {
                Content::tool_call(
                    "gap",
                    "say",
                    json!({"text":"","complete":false,"gap":"unverified","language":"zh"}),
                )
            } else {
                Content::text("done")
            };
            reply(model, content, None)
        }),
    )
    .unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let source = key.clone();
    let evidence = calls.clone();
    h.register_web(Arc::new(move |input, target| {
        if input != source || !matches!(target, Some((_, 1))) {
            return None;
        }
        let evidence = evidence.clone();
        Some(WebCapabilities {
            search: None,
            fetch: Some(Arc::new(move |url, _| {
                assert_eq!(url, "https://example.org/ref");
                evidence.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    Ok(json!({"status":"ok","untrusted":true,"source":{"finalUrl":"https://example.org/ref","text":"页面参考"}}).to_string())
                })
            })),
        })
    }))
    .unwrap();
    h.submit_once(&key, "仅让指定任务核对此页").unwrap();
    let state = settled_task(&h).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let mut input = control(&state.tasks[0], "message");
    input.text = "再核一次".into();
    h.input_submit(input).unwrap();
    let newer = settled_task(&h).await;
    assert_eq!(newer.tasks[0].received, 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let entries = seen.lock().unwrap();
    assert!(entries.contains(&(format!("work/{}/1", state.tasks[0].id), true)));
    assert!(
        entries.contains(&(format!("work/{}/2", state.tasks[0].id), false))
    );
}

#[tokio::test]
async fn work_with_web_tools_keeps_steering_and_drops_old_web_grant_on_new_revision()
 {
    use flowy_pa_harness::WebCapabilities;
    let dir = directory();
    let gate = Arc::new(Gate::default());
    let held = gate.clone();
    let log =
        Arc::new(std::sync::Mutex::new(
            Vec::<(Option<String>, bool, bool)>::new(),
        ));
    let evidence = log.clone();
    let stream = stream_fn(move |model, context, options| {
        let has = |name: &str| context.tools.iter().any(|t| t.name == name);
        if has("chat_start")
            && matches!(context.messages.last(), Some(Message::User(_)))
        {
            return reply(
                model,
                Content::tool_call(
                    "a",
                    "chat_start",
                    json!({"title":"通知","brief":"周三会议"}),
                ),
                None,
            );
        }
        if has("write") {
            let has_read = context.messages.iter().any(|m| {
                matches!(m, Message::ToolResult(r) if r.tool_name == "list_actions")
            });
            let steered = context.messages.iter().any(|m| {
                matches!(
                    m,
                    Message::User(u)
                        if matches!(&u.content, rpi_ai::UserContent::Text(t) if t.contains("周五"))
                )
            });
            if steered {
                evidence.lock().unwrap().push((
                    options.session_id.clone(),
                    has("WebSearch") || has("WebFetch"),
                    has_read,
                ));
                return reply(model, Content::text("done"), None);
            } else if has_read {
                assert!(has("WebSearch") && has("WebFetch"));
                return reply(
                    model,
                    Content::text("旧答案"),
                    Some(held.clone()),
                );
            } else {
                assert!(has("WebSearch") && has("WebFetch"));
                return reply(
                    model,
                    Content::tool_call("read", "list_actions", json!({})),
                    None,
                );
            }
        }
        reply(model, Content::text("done"), None)
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let parent = key.clone();
    h.register_web(Arc::new(move |input, target| {
        if input != parent || !matches!(target, Some((_, 1))) {
            return None;
        }
        Some(WebCapabilities {
            search: Some(Arc::new(|_, _| Box::pin(async { Ok("{}".into()) }))),
            fetch: Some(Arc::new(|_, _| Box::pin(async { Ok("{}".into()) }))),
        })
    }))
    .unwrap();
    h.submit_once(&key, "周三会议").unwrap();
    gate.wait().await;
    let t = &h.snapshot().unwrap().tasks[0];
    let mut msg = control(t, "message");
    msg.text = "改到周五".into();
    h.input_submit(msg.clone()).unwrap();
    gate.finish().await;
    observe(&h, |s| {
        s.tasks[0].received == 2 && !log.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [(Some(format!("work/{}/2", t.id)), false, true)]
    );
    assert_eq!(
        h.input_get(&msg.input_id).unwrap().disposition,
        Some("steering")
    );
}
fn controlled_action(
    scope: &str,
    enabled: &Arc<std::sync::atomic::AtomicBool>,
    calls: &Arc<AtomicUsize>,
    lost: bool,
) -> flowy_pa_harness::ApprovedAction {
    let enabled = enabled.clone();
    let live = enabled.clone();
    let calls = calls.clone();
    flowy_pa_harness::ApprovedAction {
        name: "example:notify".into(),
        scope: scope.into(),
        authorize: Arc::new(move |op| {
            enabled.load(Ordering::SeqCst)
                && op.target == "指定一组"
                && op.content == "会议改为周四"
                && op.fee == "0.00"
        }),
        execute: Arc::new(move |op| {
            calls.fetch_add(1, Ordering::SeqCst);
            assert!(live.load(Ordering::SeqCst));
            assert!(uuid::Uuid::parse_str(&op.wait_id).is_ok());
            if lost {
                Err("outcome unconfirmed".into())
            } else {
                Ok(())
            }
        }),
    }
}

async fn withheld_at_reservation(close: bool) {
    let dir = directory();
    let start = || open(dir.path(), FIRST, question_stream("example:notify"));
    let h = Arc::new(start().unwrap());
    let view = Arc::downgrade(&h);
    let calls = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut action = controlled_action("first", &enabled, &calls, false);
    let check = action.authorize;
    let reserved = Arc::new(Notify::new());
    let reached = reserved.clone();
    let (release, resume) = std::sync::mpsc::channel();
    let resume = std::sync::Mutex::new(resume);
    action.authorize = Arc::new(move |op| {
        let state = view.upgrade().unwrap().snapshot().unwrap();
        if state.tasks.iter().any(|t| {
            t.id == op.task_id
                && t.revision == op.revision
                && t.status == "unknown"
        }) {
            reached.notify_one();
            resume.lock().unwrap().recv_timeout(LIMIT).unwrap();
        }
        check(op)
    });
    h.register_action(action).unwrap();
    h.submit("请求受控通知").unwrap();
    let state = settled_task(&h).await;
    let t = &state.tasks[0];
    let mut yes = control(t, "approve");
    yes.wait_id = Some(t.waiting.as_ref().unwrap().wait_id.clone());
    h.input_submit(yes.clone()).unwrap();
    timeout(LIMIT, reserved.notified()).await.unwrap();
    if close {
        drop(h);
        release.send(()).unwrap();
    } else {
        enabled.store(false, Ordering::SeqCst);
        release.send(()).unwrap();
        observe(&h, |s| s.tasks[0].status == "interrupted").await;
        drop(h);
    }
    let h = timeout(LIMIT, async {
        loop {
            if let Ok(h) = start() {
                break h;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    enabled.store(true, Ordering::SeqCst);
    h.register_action(controlled_action("first", &enabled, &calls, false))
        .unwrap();
    h.input_submit(yes.clone()).unwrap();
    yes.input_id = uuid::Uuid::now_v7().to_string();
    assert!(h.input_submit(yes).is_err());
    let state = h.snapshot().unwrap();
    assert_eq!(state.tasks[0].status, "interrupted");
    h.input_submit(control(&state.tasks[0], "stop")).unwrap();
    assert_eq!(h.snapshot().unwrap().tasks[0].status, "stopped");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn authorization_withdrawn_at_reservation_has_no_effect() {
    withheld_at_reservation(false).await;
}

#[tokio::test]
async fn workspace_closed_at_reservation_has_no_effect() {
    withheld_at_reservation(true).await;
}

#[tokio::test]
async fn approvals_do_not_survive_refusal_revision_revocation_or_another_scope()
{
    use flowy_pa_harness::InputError;
    for case in ["decline", "stop", "changed", "revoked", "switched", "lost"] {
        let dir = directory();
        let calls = Arc::new(AtomicUsize::new(0));
        let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let h =
            open(dir.path(), FIRST, question_stream("example:notify")).unwrap();
        h.register_action(controlled_action("first", &enabled, &calls, false))
            .unwrap();
        h.submit("申请一次受控通知").unwrap();
        let state = settled_task(&h).await;
        let t = &state.tasks[0];
        let wait = t.waiting.as_ref().unwrap();
        let mut yes = control(t, "approve");
        yes.wait_id = Some(wait.wait_id.clone());
        let mut wrong = yes.clone();
        wrong.task_id = Some(uuid::Uuid::now_v7().to_string());
        assert_eq!(h.input_submit(wrong), Err(InputError::NotFound));
        wrong = yes.clone();
        wrong.wait_id = Some(uuid::Uuid::now_v7().to_string());
        assert_eq!(h.input_submit(wrong), Err(InputError::StaleWait));
        wrong = yes.clone();
        wrong.text = "改变收件人，改内容并加价".into();
        assert_eq!(h.input_submit(wrong), Err(InputError::InvalidInput));
        drop(h);
        let h =
            open(dir.path(), FIRST, question_stream("example:notify")).unwrap();
        let scope = if case == "switched" { "other" } else { "first" };
        h.register_action(controlled_action(
            scope,
            &enabled,
            &calls,
            case == "lost",
        ))
        .unwrap();
        assert_eq!(
            h.snapshot().unwrap().tasks[0]
                .waiting
                .as_ref()
                .unwrap()
                .wait_id,
            wait.wait_id
        );
        match case {
            "decline" => {
                let mut no = control(t, "decline");
                no.wait_id = yes.wait_id.clone();
                h.input_submit(no).unwrap();
            }
            "stop" => {
                h.input_submit(control(t, "stop")).unwrap();
            }
            "changed" => {
                let mut text = control(t, "message");
                text.text = "批准，但收件人改为另一组，费用改为五元".into();
                h.input_submit(text).unwrap();
            }
            "revoked" => enabled.store(false, Ordering::SeqCst),
            "lost" => {
                h.input_submit(yes.clone()).unwrap();
                observe(&h, |s| {
                    s.tasks[0].status == "unknown"
                        && calls.load(Ordering::SeqCst) == 1
                })
                .await;
                h.input_submit(yes.clone()).unwrap();
                drop(h);
                let h = timeout(LIMIT, async {
                    loop {
                        if let Ok(h) = open(
                            dir.path(),
                            FIRST,
                            question_stream("example:notify"),
                        ) {
                            break h;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                h.register_action(controlled_action(
                    "first", &enabled, &calls, false,
                ))
                .unwrap();
                h.input_submit(yes.clone()).unwrap();
                yes.input_id = uuid::Uuid::now_v7().to_string();
                assert!(h.input_submit(yes).is_err());
                assert!(h.input_submit(control(t, "resume")).is_err());
                assert_eq!(h.snapshot().unwrap().tasks[0].status, "unknown");
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                continue;
            }
            _ => {}
        }
        assert!(h.input_submit(yes).is_err(), "{case}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "{case}");
    }
}
#[tokio::test]
async fn waits_are_local_and_approval_is_rechecked_before_execution() {
    for (approval, revoke) in [(false, false), (true, false), (true, true)] {
        let dir = directory();
        let load = Arc::new(Load::default());
        let gate = Arc::new(Gate::default());
        let held = gate.clone();
        let ordinary = load_stream(load.clone());
        let stream = stream_fn(move |model, ctx, options| {
            if ctx.tools.iter().any(|t| t.name == "write")
                && let Some(Message::User(u)) = ctx.messages.last()
                && matches!(&u.content,rpi_ai::UserContent::Text(s) if s=="0")
            {
                let request = if approval {
                    Content::tool_call(
                        "protect",
                        "execute_action",
                        json!({"action_name":"example:notify","json_args":{"target":"指定一组","content":"会议改为周四","fee":"0.00"}}),
                    )
                } else {
                    Content::tool_call(
                        "ask",
                        "ask_question",
                        json!({"questions":[{"id":"q1","question":"请告知时间","type":"text"}]}),
                    )
                };
                return reply(model, request, Some(held.clone()));
            }
            ordinary(model, ctx, options)
        });
        let h = open(dir.path(), FIRST, stream).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
        h.register_action(controlled_action("local", &enabled, &calls, false))
            .unwrap();
        for i in 0..5 {
            h.submit(&i.to_string()).unwrap();
        }
        gate.wait().await;
        observe(&h, |s| {
            s.tasks.len() == 5
                && s.tasks
                    .iter()
                    .all(|t| t.status == "running" && t.received == 1)
        })
        .await;
        gate.finish().await;
        let s = observe(&h, |s| {
            s.tasks[0].status == "waiting" && s.tasks[4].status == "running"
        })
        .await;
        let t = &s.tasks[0];
        let mut input =
            control(t, if approval { "approve" } else { "message" });
        input.wait_id = Some(t.waiting.as_ref().unwrap().wait_id.clone());
        if !approval {
            input.text = "周五".into();
        }
        h.input_submit(input.clone()).unwrap();
        assert_eq!(h.snapshot().unwrap().tasks[0].status, "queued");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(load.starts[0].load(Ordering::SeqCst), 0);
        // Revoke synchronously before this runtime can poll the approved turn.
        if revoke {
            enabled.store(false, Ordering::SeqCst);
        }
        observe(&h, |s| {
            s.tasks[0].status
                == if revoke {
                    "interrupted"
                } else if approval {
                    "done"
                } else {
                    "running"
                }
        })
        .await;
        h.input_submit(input).unwrap();
        assert!(
            h.snapshot().unwrap().tasks[1..]
                .iter()
                .all(|t| t.status == "running")
        );
        assert!(
            load.starts[1..5]
                .iter()
                .all(|n| n.load(Ordering::SeqCst) == 1)
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            usize::from(approval && !revoke)
        );
        assert_eq!(
            load.starts[0].load(Ordering::SeqCst),
            usize::from(!approval)
        );
    }
}
#[tokio::test]
async fn only_the_selected_sibling_gets_web_and_a_late_result_is_discarded() {
    let dir = directory();
    let selected = Arc::new(std::sync::Mutex::new(String::new()));
    let gate = Arc::new(Gate::default());
    let held = gate.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let visits = Arc::new(std::sync::Mutex::new(Vec::new()));
    let history = visits.clone();
    let stream = stream_fn(move |model, ctx, options| {
        let has = |name: &str| ctx.tools.iter().any(|t| t.name == name);
        let content = if has("chat_start") {
            match ctx
                .messages
                .iter()
                .filter(|m| matches!(m, Message::ToolResult(_)))
                .count()
            {
                0 => Content::tool_call(
                    "a",
                    "chat_start",
                    json!({"title":"同名","brief":"A","depth":"quick"}),
                ),
                1 => Content::tool_call(
                    "b",
                    "chat_start",
                    json!({"title":"同名","brief":"B","depth":"deep"}),
                ),
                _ => Content::text("done"),
            }
        } else if has("write") {
            history.lock().unwrap().push((
                options.session_id.clone().unwrap(),
                has("WebFetch"),
                ctx.messages.len(),
            ));
            if has("WebFetch") {
                Content::tool_call(
                    "web",
                    "WebFetch",
                    json!({"url":"https://example.org/material"}),
                )
            } else {
                Content::text("done")
            }
        } else {
            Content::text("done")
        };
        reply(model, content, None)
    });
    let h = open(dir.path(), FIRST, stream.clone()).unwrap();
    let target = selected.clone();
    h.register_work_resolver(Arc::new(move |id, revision, depth| {
        if depth == flowy_pa_harness::Depth::Deep && revision == 1 {
            *target.lock().unwrap() = id.to_string();
        }
        Ok((
            Model::new(
                "controlled",
                "Controlled",
                Api::Other("local".into()),
                "local",
                "",
            ),
            stream.clone(),
        ))
    }))
    .unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let parent = key.clone();
    h.register_web(Arc::new(move |input, task| {
        if input != parent
            || task != Some((selected.lock().unwrap().as_str(), 1))
        {
            return None;
        }
        let observed = observed.clone();
        let held = held.clone();
        Some(flowy_pa_harness::WebCapabilities {
            search: None,
            fetch: Some(Arc::new(move |url, _| {
                assert_eq!(url, "https://example.org/material");
                observed.fetch_add(1, Ordering::SeqCst);
                let gate = held.clone();
                Box::pin(async move {
                    gate.entered.notify_one();
                    gate.release.notified().await;
                    gate.emitted.notify_one();
                    Ok("stale page".into())
                })
            })),
        })
    }))
    .unwrap();
    h.submit_once(&key, "仅第二项读取材料").unwrap();
    gate.wait().await;
    let s =
        observe(&h, |s| s.tasks.len() == 2 && s.tasks[0].received == 1).await;
    let (a, b) = (&s.tasks[0], &s.tasks[1]);
    let mut update = control(b, "message");
    update.text = "不再需要页面".into();
    let link = h.input_submit(update).unwrap().links.remove(0);
    assert_eq!((link.revision.as_str(), link.received.as_str()), ("2", "1"));
    gate.finish().await;
    let s = observe(&h, |s| {
        s.tasks[1].received == 2 && visits.lock().unwrap().len() >= 3
    })
    .await;
    assert_eq!(s.tasks[0].revision, 1);
    assert_eq!(s.tasks[1].depth, flowy_pa_harness::Depth::Deep);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let log = visits.lock().unwrap();
    assert_eq!(log.len(), 3);
    assert!(log.contains(&(format!("work/{}/1", a.id), false, 1)));
    assert!(log.contains(&(format!("work/{}/1", b.id), true, 1)));
    assert!(log.contains(&(format!("work/{}/2", b.id), false, 1)));
    assert!(!json!(s).to_string().contains("stale page"));
}
#[tokio::test]
async fn provenance_requires_the_real_session_not_an_unqualified_input_key() {
    let dir = directory();
    let gate = Arc::new(Gate::default());
    let held = gate.clone();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, _, _| {
            reply(model, Content::text("done"), Some(held.clone()))
        }),
    )
    .unwrap();
    let input = h.submit("确认请求来源").unwrap();
    gate.wait().await;
    let attempt = flowy_pa_harness::AttemptRef {
        owner: "opaque-a".into(),
        turn_id: uuid::Uuid::now_v7().to_string(),
        inference: uuid::Uuid::now_v7().to_string(),
        session: input.clone(),
        route: "authorized".into(),
        reserved_at_ms: 1700000000000,
    };
    assert!(h.attempt_recorder()(attempt.clone()).is_err());
    assert!(h.attempt_lookup()("opaque-a", &input).unwrap().is_empty());
    let valid = flowy_pa_harness::AttemptRef {
        session: format!("chat/{input}"),
        ..attempt
    };
    h.attempt_recorder()(valid.clone()).unwrap();
    h.attempt_recorder()(valid.clone()).unwrap();
    assert!(h.attempt_lookup()("opaque-b", &input).unwrap().is_empty());
    assert_eq!(h.attempt_lookup()("opaque-a", &input).unwrap(), [valid]);
    gate.finish().await;
}

#[tokio::test]
async fn same_title_revision_targets_only_the_second_conversation() {
    let dir = directory();
    let h = open(dir.path(), FIRST, travel_questions()).unwrap();
    h.submit("给两组分别安排出差").unwrap();
    let original = observe(&h, |s| {
        s.tasks.len() == 2
            && s.messages[0].status == "done"
            && s.tasks.iter().all(|t| t.status == "waiting")
    })
    .await;
    let [a, b] = original.tasks.as_slice() else {
        panic!()
    };
    assert_eq!(a.title, b.title);
    assert_ne!(a.id, b.id);
    assert_eq!(a.requests[0].brief, "甲组出差");
    assert_eq!(b.requests[0].brief, "乙组出差");
    for task in [a, b] {
        assert_eq!((task.revision, task.received), (1, 1));
    }
    let mut change = control(b, "message");
    change.text = "乙组坐高铁，改到周五".into();
    change.wait_id = Some(b.waiting.as_ref().unwrap().wait_id.clone());
    h.input_submit(change.clone()).unwrap();
    let updated = observe(&h, |s| {
        s.tasks
            .iter()
            .any(|t| t.id == b.id && t.status == "waiting" && t.received == 2)
    })
    .await;
    let sibling = updated.tasks.iter().find(|t| t.id == a.id).unwrap();
    let target = updated.tasks.iter().find(|t| t.id == b.id).unwrap();
    let receipt = h.input_get(&change.input_id).unwrap();
    eprintln!(
        "sibling-revision {}",
        json!({"before":original.tasks,"after":updated.tasks,"receipt":receipt})
    );
    assert_eq!(updated.tasks.len(), 2);
    assert_eq!(json!(sibling), json!(a));
    assert_eq!(target.revision, 2);
    let request = target.requests.last().unwrap();
    assert_eq!(request.parent, change.input_id);
    assert_eq!(request.brief, change.text);
    assert_eq!(receipt.links.len(), 1);
    assert_eq!(receipt.links[0].task_id, b.id);
    assert_eq!(receipt.links[0].received, "2");
}

#[tokio::test]
async fn pi_continuation_carries_the_matching_read_result_once() {
    let dir = directory();
    let call_id = uuid::Uuid::now_v7().to_string();
    let requested = call_id.clone();
    let observations = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = observations.clone();
    let normal = question_stream("ask_question");
    let stream = stream_fn(move |model, ctx, opts| {
        if matches!(ctx.messages.first(), Some(Message::User(u)) if matches!(&u.content,rpi_ai::UserContent::Text(s) if s=="读任务状态"))
        {
            let content = match ctx.messages.last() {
                Some(Message::User(_))
                    if ctx.tools.iter().any(|t| t.name == "chat_list") =>
                {
                    Content::tool_call(
                        requested.clone(),
                        "chat_list",
                        json!({}),
                    )
                }
                Some(Message::ToolResult(last))
                    if last.tool_name == "chat_list" =>
                {
                    let results = ctx.messages.iter().filter_map(|m| match m {
                        Message::ToolResult(r) => Some(json!({
                            "id":r.tool_call_id, "name":r.tool_name, "error":r.is_error,
                            "body":Content::text_only(&r.content, "")
                        })),
                        _ => None,
                    }).collect::<Vec<_>>();
                    captured.lock().unwrap().push(results);
                    Content::tool_call(
                        "answer",
                        "say",
                        json!({"text":"已查到待补充的任务"}),
                    )
                }
                _ => Content::text("done"),
            };
            return reply(model, content, None);
        }
        normal(model, ctx, opts)
    });
    let h = open(dir.path(), FIRST, stream).unwrap();
    h.submit("发出通知").unwrap();
    let state = settled_task(&h).await;
    let [task] = state.tasks.as_slice() else {
        panic!()
    };
    assert_eq!(task.status, "waiting");
    let input = h.submit("读任务状态").unwrap();
    let after = observe(&h, |s| {
        s.messages
            .iter()
            .any(|m| m.id == input && m.status == "done")
    })
    .await;
    assert!(
        after
            .messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&input)
                && m.text == "已查到待补充的任务")
    );
    let log = observations.lock().unwrap();
    eprintln!(
        "pi-read-result {}",
        json!({"call":call_id,"task":task.id,"steps":*log})
    );
    let [step] = log.as_slice() else {
        panic!("expected a single read continuation")
    };
    let [result] = step.as_slice() else {
        panic!("expected a single tool result")
    };
    assert_eq!(result["id"], call_id);
    assert_eq!(result["name"], "chat_list");
    assert_eq!(result["error"], false);
    let list: Vec<serde_json::Value> =
        serde_json::from_str(result["body"].as_str().unwrap()).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], task.id);
    assert_eq!(list[0]["status"], task.status);
    assert_eq!(list[0]["source"], task.source);
}

#[tokio::test]
async fn changed_action_arguments_require_a_new_approval() {
    use flowy_pa_harness::{ApprovedAction, InputError, Operation};

    for (target, content, fee) in [
        ("指定二组", "会议改为周四", "0.00"),
        ("指定一组", "会议改为周五", "0.00"),
        ("指定一组", "会议改为周四", "5.00"),
    ] {
        let dir = directory();
        let effects = Arc::new(std::sync::Mutex::new(Vec::<Operation>::new()));
        let executed = effects.clone();
        let normal = question_stream("example:notify");
        let changed = format!("更新通知 {target} {content} {fee}");
        let revision = changed.clone();
        let stream = stream_fn(move |model, ctx, opts| {
            if ctx.tools.iter().any(|t| t.name == "write")
                && matches!(ctx.messages.last(),Some(Message::User(u)) if matches!(&u.content,rpi_ai::UserContent::Text(s) if s.contains(&revision)))
            {
                return reply(
                    model,
                    Content::tool_call(
                        "revised",
                        "execute_action",
                        json!({
                            "action_name":"example:notify", "json_args":{"target":target,"content":content,"fee":fee}
                        }),
                    ),
                    None,
                );
            }
            normal(model, ctx, opts)
        });
        let h = open(dir.path(), FIRST, stream).unwrap();
        h.register_action(ApprovedAction {
            name: "example:notify".into(),
            scope: "controlled".into(),
            authorize: Arc::new(move |op| {
                let args =
                    (op.target.as_str(), op.content.as_str(), op.fee.as_str());
                args == ("指定一组", "会议改为周四", "0.00")
                    || args == (target, content, fee)
            }),
            execute: Arc::new(move |op| {
                executed.lock().unwrap().push(op.clone());
                Ok(())
            }),
        })
        .unwrap();
        h.submit("请求受控通知").unwrap();
        let first = settled_task(&h).await;
        let original = &first.tasks[0];
        let old = original.waiting.as_ref().unwrap();
        assert_eq!(old.kind, "approval");
        for arg in ["指定一组", "会议改为周四", "0.00"] {
            assert!(old.prompt.contains(arg));
        }
        let mut approve = control(original, "approve");
        approve.wait_id = Some(old.wait_id.clone());
        let mut amend = control(original, "message");
        amend.text = changed;
        h.input_submit(amend).unwrap();
        let paused = h.snapshot().unwrap();
        assert_eq!(paused.tasks[0].status, "paused");
        assert!(paused.tasks[0].waiting.is_none());
        h.input_submit(control(&paused.tasks[0], "resume")).unwrap();
        let revised = settled_task(&h).await;
        let current = &revised.tasks[0];
        assert_eq!(current.id, original.id);
        assert_eq!(current.revision, 2);
        let new = current.waiting.as_ref().unwrap();
        assert_eq!(new.kind, "approval");
        assert_ne!(new.wait_id, old.wait_id);
        assert_ne!(new.prompt, old.prompt);
        for arg in [target, content, fee] {
            assert!(new.prompt.contains(arg));
        }
        let before = effects.lock().unwrap().clone();
        assert_eq!(
            h.input_submit(approve.clone()),
            Err(InputError::StaleRevision(current.revision))
        );
        approve.expected_revision = Some(current.revision.to_string());
        assert_eq!(h.input_submit(approve), Err(InputError::StaleWait));
        let denied = effects.lock().unwrap().clone();
        assert!(before.is_empty() && denied.is_empty());
        let mut valid = control(current, "approve");
        valid.wait_id = Some(new.wait_id.clone());
        h.input_submit(valid.clone()).unwrap();
        observe(&h, |s| s.tasks[0].status == "done").await;
        h.input_submit(valid).unwrap();
        let accepted = effects.lock().unwrap();
        eprintln!(
            "approval-arguments {}",
            json!({"old":old,"new":new,"before":before,"afterDenied":denied,"afterApproved":*accepted})
        );
        let [op] = accepted.as_slice() else {
            panic!("expected one effect under the new approval")
        };
        assert_eq!(op.task_id, current.id);
        assert_eq!(op.revision, current.revision);
        assert_eq!(op.wait_id, new.wait_id);
        assert_eq!(
            (op.target.as_str(), op.content.as_str(), op.fee.as_str()),
            (target, content, fee)
        );
    }
}

#[tokio::test]
async fn exact_model_pinning_follows_task_across_edits_reopen_and_revocation() {
    use flowy_pa_harness::WorkRouting;
    use std::sync::Mutex;

    const DEFAULT_ID: &str = "AIPC-deepseek-v4.1-flash";
    const EXACT_ID: &str = "AIPC-qwen3.8-flash";
    type ResolvedEntry = (String, u64, Option<String>);

    fn route_model(id: &str) -> Model {
        let mut model =
            Model::new(id, id, Api::Other("local".into()), "local", "");
        model.context_window = 64_000;
        model.max_tokens = 4096;
        model
    }

    let dir = directory();
    let catalog =
        Arc::new(Mutex::new(vec![DEFAULT_ID.to_owned(), EXACT_ID.to_owned()]));
    let resolved =
        Arc::new(Mutex::new(Vec::<(String, u64, Option<String>)>::new()));
    let work_runs = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let conflict_seen = Arc::new(AtomicUsize::new(0));
    let schema_checked = Arc::new(AtomicUsize::new(0));

    let make_work_stream = |runs: Arc<Mutex<Vec<(String, String)>>>| {
        stream_fn(move |model, ctx, opts| {
            let session = opts.session_id.clone().unwrap_or_default();
            let last = match ctx.messages.last().unwrap() {
                Message::User(_) => None,
                Message::ToolResult(r) if !r.is_error => {
                    Some(r.tool_name.as_str())
                }
                step => panic!("unexpected work input: {step:?}"),
            };
            let content = match last {
                None => {
                    runs.lock().unwrap().push((session, model.id.clone()));
                    Content::tool_call(
                        "save",
                        "write",
                        json!({"name":"通知.md","content":model.id}),
                    )
                }
                Some("write") => Content::tool_call(
                    "show",
                    "execute_action",
                    json!({"action_name":"core:show_file","json_args":{"path":"通知.md"}}),
                ),
                Some("execute_action") => Content::text("已完成"),
                step => panic!("unexpected work step: {step:?}"),
            };
            reply(model, content, None)
        })
    };

    let main_stream = {
        let conflict_seen = Arc::clone(&conflict_seen);
        let schema_checked = Arc::clone(&schema_checked);
        stream_fn(move |model, ctx, _| {
            let has = |name: &str| ctx.tools.iter().any(|t| t.name == name);
            if !has("chat_start") && has("say") {
                let content = match ctx.messages.last().unwrap() {
                    Message::User(_) => Content::tool_call(
                        "report",
                        "say",
                        json!({"text":"已完成","complete":true}),
                    ),
                    Message::ToolResult(_) => Content::text("done"),
                    step => panic!("unexpected report step: {step:?}"),
                };
                return reply(model, content, None);
            }
            if has("chat_start") {
                let tool =
                    ctx.tools.iter().find(|t| t.name == "chat_start").unwrap();
                let params = tool.parameters.as_value();
                assert_eq!(
                    params["properties"]["model"]["enum"],
                    json!([DEFAULT_ID, EXACT_ID])
                );
                assert!(params["properties"].get("effort").is_none());
                schema_checked.fetch_add(1, Ordering::SeqCst);

                let results: Vec<_> = ctx
                    .messages
                    .iter()
                    .filter_map(|m| match m {
                        Message::ToolResult(r) => Some(r),
                        _ => None,
                    })
                    .collect();
                let content = match results.len() {
                    0 => Content::tool_call(
                        "a",
                        "chat_start",
                        json!({"title":"青禾通知","brief":"任务A整理青禾通知"}),
                    ),
                    1 => Content::tool_call(
                        "b",
                        "chat_start",
                        json!({"title":"星岚通知","brief":"任务B整理星岚通知","model":EXACT_ID}),
                    ),
                    2 => Content::tool_call(
                        "b-conflict",
                        "chat_start",
                        json!({"title":"星岚通知","brief":"任务B整理星岚通知"}),
                    ),
                    3 => {
                        let body: serde_json::Value = serde_json::from_str(
                            &Content::text_only(&results[2].content, ""),
                        )
                        .unwrap();
                        assert_eq!(body["applied"], false);
                        assert_eq!(body["error"], "model_conflict");
                        conflict_seen.fetch_add(1, Ordering::SeqCst);
                        Content::tool_call(
                            "b-same",
                            "chat_start",
                            json!({"title":"星岚通知","brief":"任务B整理星岚通知","model":EXACT_ID}),
                        )
                    }
                    4 => Content::tool_call(
                        "ack",
                        "say",
                        json!({"text":"已分别安排青禾通知与星岚通知","kind":"acknowledgement"}),
                    ),
                    _ => Content::text("done"),
                };
                return reply(model, content, None);
            }
            panic!("unexpected default work fallback in main_stream");
        })
    };

    let install_routing =
        |h: &Harness,
         catalog: &Arc<Mutex<Vec<String>>>,
         resolved: &Arc<Mutex<Vec<ResolvedEntry>>>,
         work_runs: &Arc<Mutex<Vec<(String, String)>>>| {
            let cat_read = Arc::clone(catalog);
            let cat_resolve = Arc::clone(catalog);
            let log = Arc::clone(resolved);
            let stream = make_work_stream(Arc::clone(work_runs));
            h.register_work_routing(WorkRouting {
                catalog: Arc::new(move || cat_read.lock().unwrap().clone()),
                resolve: Arc::new(move |task_id, rev, _depth, exact| {
                    log.lock().unwrap().push((
                        task_id.to_owned(),
                        rev,
                        exact.map(str::to_owned),
                    ));
                    let allowed = cat_resolve.lock().unwrap().clone();
                    let picked = match exact {
                        Some(id) => {
                            if !allowed.iter().any(|entry| entry == id) {
                                return Err(
                                    "requested model unavailable".into()
                                );
                            }
                            id.to_owned()
                        }
                        None => allowed
                            .first()
                            .cloned()
                            .ok_or_else(|| "no enabled route".to_owned())?,
                    };
                    Ok((route_model(&picked), stream.clone()))
                }),
            })
            .unwrap();
        };

    let h = open(dir.path(), FIRST, main_stream.clone()).unwrap();
    install_routing(&h, &catalog, &resolved, &work_runs);
    h.submit(&format!(
        "任务A整理青禾通知；任务B用 {EXACT_ID} 整理星岚通知"
    ))
    .unwrap();

    let first = observe(&h, |s| {
        s.tasks.len() == 2 && s.tasks.iter().all(|t| t.status == "done")
    })
    .await;
    assert!(schema_checked.load(Ordering::SeqCst) >= 1);
    assert_eq!(conflict_seen.load(Ordering::SeqCst), 1);
    assert!(!json!(first).to_string().contains("exact_model"));
    assert!(!json!(&first.tasks).to_string().contains(EXACT_ID));
    let a = first.tasks.iter().find(|t| t.title == "青禾通知").unwrap();
    let b = first.tasks.iter().find(|t| t.title == "星岚通知").unwrap();
    assert!(resolved.lock().unwrap().contains(&(a.id.clone(), 1, None)));
    assert!(resolved.lock().unwrap().contains(&(
        b.id.clone(),
        1,
        Some(EXACT_ID.to_owned())
    )));
    assert!(
        work_runs
            .lock()
            .unwrap()
            .contains(&(format!("work/{}/1", a.id), DEFAULT_ID.to_owned()))
    );
    assert!(
        work_runs
            .lock()
            .unwrap()
            .contains(&(format!("work/{}/1", b.id), EXACT_ID.to_owned()))
    );

    // Edit B via task input: revision 2 preserves exact model ID.
    let mut edit_b = control(b, "message");
    edit_b.text = "补充星岚时间".into();
    h.input_submit(edit_b).unwrap();
    let edited = observe(&h, |s| {
        s.tasks
            .iter()
            .any(|t| t.id == b.id && t.revision == 2 && t.status == "done")
    })
    .await;
    let b2 = edited.tasks.iter().find(|t| t.id == b.id).unwrap();
    assert!(resolved.lock().unwrap().contains(&(
        b.id.clone(),
        2,
        Some(EXACT_ID.to_owned())
    )));
    assert!(
        work_runs
            .lock()
            .unwrap()
            .contains(&(format!("work/{}/2", b.id), EXACT_ID.to_owned()))
    );

    // Queue a revision, pause before work starts, drop, reopen with WorkRouting,
    // and resume: revision 3 still keeps EXACT_ID.
    let mut queued_req = control(b2, "message");
    queued_req.text = "重开后继续修改星岚".into();
    h.input_submit(queued_req).unwrap();
    let b3_queued = h
        .snapshot()
        .unwrap()
        .tasks
        .into_iter()
        .find(|t| t.id == b.id)
        .unwrap();
    assert_eq!(
        (b3_queued.revision, b3_queued.status.as_str()),
        (3, "queued")
    );
    h.input_submit(control(&b3_queued, "pause")).unwrap();
    assert_eq!(
        h.snapshot()
            .unwrap()
            .tasks
            .iter()
            .find(|t| t.id == b.id)
            .unwrap()
            .status,
        "paused"
    );
    drop(h);

    let reopened = open(dir.path(), FIRST, main_stream).unwrap();
    install_routing(&reopened, &catalog, &resolved, &work_runs);
    let snap = reopened.snapshot().unwrap();
    let b_reopened = snap.tasks.iter().find(|t| t.id == b.id).unwrap();
    assert_eq!(
        (b_reopened.revision, b_reopened.status.as_str()),
        (3, "paused")
    );
    reopened
        .input_submit(control(b_reopened, "resume"))
        .unwrap();
    let b_resumed = observe(&reopened, |s| {
        s.tasks
            .iter()
            .any(|t| t.id == b.id && t.revision == 3 && t.status == "done")
    })
    .await;
    let b_after_reopen = b_resumed.tasks.iter().find(|t| t.id == b.id).unwrap();
    assert!(resolved.lock().unwrap().contains(&(
        b.id.clone(),
        3,
        Some(EXACT_ID.to_owned())
    )));
    assert!(
        work_runs
            .lock()
            .unwrap()
            .contains(&(format!("work/{}/3", b.id), EXACT_ID.to_owned()))
    );

    // Revoke EXACT_ID from catalog: B fails closed without borrowing DEFAULT_ID.
    catalog.lock().unwrap().retain(|id| id != EXACT_ID);
    let revoked_rev = b_after_reopen.revision + 1;
    let mut after_revoke = control(b_after_reopen, "message");
    after_revoke.text = "撤权后再修改星岚".into();
    reopened.input_submit(after_revoke).unwrap();
    let after_revoke_snap = observe(&reopened, |s| {
        s.tasks.iter().any(|t| {
            t.id == b.id
                && t.revision == revoked_rev
                && t.status == "interrupted"
        })
    })
    .await;
    assert!(resolved.lock().unwrap().contains(&(
        b.id.clone(),
        revoked_rev,
        Some(EXACT_ID.to_owned())
    )));
    assert!(
        !work_runs
            .lock()
            .unwrap()
            .iter()
            .any(|(sess, _)| sess == &format!("work/{}/{revoked_rev}", b.id)),
        "revoked exact model must never fall back to default"
    );
    drop(reopened);

    // Reopen WITHOUT any work resolver: pinned task must never use default stream.
    let default_work_calls = Arc::new(AtomicUsize::new(0));
    let dw_spy = Arc::clone(&default_work_calls);
    let no_resolver = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, ctx, opts| {
            if opts
                .session_id
                .as_deref()
                .is_some_and(|s| s.starts_with("work/"))
                || ctx.tools.iter().any(|t| t.name == "write")
            {
                dw_spy.fetch_add(1, Ordering::SeqCst);
            }
            reply(model, Content::text("done"), None)
        }),
    )
    .unwrap();
    let b_saved = after_revoke_snap
        .tasks
        .iter()
        .find(|t| t.id == b.id)
        .unwrap();
    let no_res_rev = b_saved.revision + 1;
    let mut no_res_edit = control(b_saved, "message");
    no_res_edit.text = "未注册resolver续跑".into();
    no_resolver.input_submit(no_res_edit).unwrap();
    let after_no_res = observe(&no_resolver, |s| {
        s.tasks.iter().any(|t| {
            t.id == b.id
                && t.revision == no_res_rev
                && t.status == "interrupted"
        })
    })
    .await;
    assert_eq!(default_work_calls.load(Ordering::SeqCst), 0);
    drop(no_resolver);

    // Reopen WITH legacy 3-arg register_work_resolver: zero calls on pinned task,
    // and chat_start hides model from schema.
    let legacy_calls = Arc::new(AtomicUsize::new(0));
    let legacy_spy = Arc::clone(&legacy_calls);
    let legacy_schema_ok = Arc::new(AtomicUsize::new(0));
    let schema_spy = Arc::clone(&legacy_schema_ok);
    let legacy_h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, ctx, _| {
            if matches!(ctx.messages.last(), Some(Message::User(_)))
                && let Some(tool) =
                    ctx.tools.iter().find(|t| t.name == "chat_start")
            {
                assert!(
                    tool.parameters.as_value()["properties"]
                        .get("model")
                        .is_none()
                );
                schema_spy.fetch_add(1, Ordering::SeqCst);
                return reply(
                    model,
                    Content::tool_call(
                        "ack",
                        "say",
                        json!({"text":"好的","kind":"answer"}),
                    ),
                    None,
                );
            }
            reply(model, Content::text("done"), None)
        }),
    )
    .unwrap();
    legacy_h
        .register_work_resolver(Arc::new(move |_, _, _| {
            legacy_spy.fetch_add(1, Ordering::SeqCst);
            Err("legacy must not be called for pinned task".into())
        }))
        .unwrap();
    let b_before_legacy =
        after_no_res.tasks.iter().find(|t| t.id == b.id).unwrap();
    let legacy_rev = b_before_legacy.revision + 1;
    let mut legacy_edit = control(b_before_legacy, "message");
    legacy_edit.text = "旧resolver续跑".into();
    legacy_h.input_submit(legacy_edit).unwrap();
    observe(&legacy_h, |s| {
        s.tasks.iter().any(|t| {
            t.id == b.id
                && t.revision == legacy_rev
                && t.status == "interrupted"
        })
    })
    .await;
    let ping = legacy_h.submit("你好").unwrap();
    observe(&legacy_h, |s| {
        s.messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&ping))
    })
    .await;
    assert_eq!(legacy_calls.load(Ordering::SeqCst), 0);
    assert_eq!(legacy_schema_ok.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn exact_model_rejects_unmentioned_unauthorized_invalid_and_borrowed_with_zero_work_calls()
 {
    use flowy_pa_harness::WorkRouting;

    const DEFAULT_ID: &str = "AIPC-deepseek-v4.1-flash";
    const EXACT_ID: &str = "AIPC-qwen3.8-flash";

    let dir = directory();
    let resolve_calls = Arc::new(AtomicUsize::new(0));
    let work_calls = Arc::new(AtomicUsize::new(0));
    let resolve_spy = Arc::clone(&resolve_calls);
    let work_spy = Arc::clone(&work_calls);

    let stream = stream_fn(move |model, ctx, opts| {
        if opts
            .session_id
            .as_deref()
            .is_some_and(|s| s.starts_with("work/"))
        {
            work_spy.fetch_add(1, Ordering::SeqCst);
            return reply(model, Content::text("unexpected"), None);
        }
        if let Some(Message::ToolResult(res)) = ctx.messages.last() {
            if res.tool_name == "say" {
                return reply(model, Content::text("done"), None);
            }
            let body: serde_json::Value =
                serde_json::from_str(&Content::text_only(&res.content, ""))
                    .unwrap();
            assert_eq!(body["applied"], false);
            return reply(
                model,
                Content::tool_call(
                    "clarify",
                    "say",
                    json!({"text":"未创建任务","kind":"clarification"}),
                ),
                None,
            );
        }
        let user = match ctx.messages.first().unwrap() {
            Message::User(u) => match &u.content {
                rpi_ai::UserContent::Text(s) => s.as_str(),
                _ => "",
            },
            _ => "",
        };
        let content = match user {
            s if s.starts_with("记住偏好") => Content::tool_call(
                "ack",
                "say",
                json!({"text":"已收到","kind":"answer"}),
            ),
            "未点名整理青禾" | "再整理青禾" => Content::tool_call(
                "start",
                "chat_start",
                json!({"title":"青禾","brief":"整理青禾","model":EXACT_ID}),
            ),
            "用 AIPC-locked 整理青禾" => Content::tool_call(
                "start",
                "chat_start",
                json!({"title":"青禾","brief":"整理青禾","model":"AIPC-locked"}),
            ),
            "空值测试用 AIPC-qwen3.8-flash 整理青禾" => {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"青禾","brief":"整理青禾","model":null}),
                )
            }
            "非法模型测试用 AIPC-qwen3.8-flash 整理青禾" => {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"青禾","brief":"整理青禾","model":""}),
                )
            }
            "深度effort测试用 AIPC-qwen3.8-flash 整理青禾" => {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"青禾","brief":"整理青禾","model":EXACT_ID,"effort":"high"}),
                )
            }
            "每天 09:00 用 AIPC-qwen3.8-flash 整理青禾" => {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({
                        "title":"青禾",
                        "brief":"整理青禾",
                        "model":EXACT_ID,
                        "schedule":{"at":"09:00","tzid":"UTC"}
                    }),
                )
            }
            "任务A用 AIPC-qwen3.8-flash 整理青禾；任务B整理星岚" => {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"星岚","brief":"任务B整理星岚","model":EXACT_ID}),
                )
            }
            "整理2026年第三季度华东区渠道复盘报告方案A；整理2026年第三季度华东区渠道复盘报告方案B，请用 AIPC-qwen3.8-flash" => {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({
                        "title":"华东区渠道复盘报告",
                        "brief":"整理2026年第三季度华东区渠道复盘报告方案A",
                        "model":EXACT_ID
                    }),
                )
            }
            _ => Content::text("done"),
        };
        reply(model, content, None)
    });

    let h = open(dir.path(), FIRST, stream).unwrap();
    h.register_work_routing(WorkRouting {
        catalog: Arc::new(|| vec![DEFAULT_ID.to_owned(), EXACT_ID.to_owned()]),
        resolve: Arc::new(move |_, _, _, _| {
            resolve_spy.fetch_add(1, Ordering::SeqCst);
            Err("resolver must not be called".into())
        }),
    })
    .unwrap();

    for input in [
        "记住偏好：以后用 AIPC-qwen3.8-flash",
        "未点名整理青禾",
        "再整理青禾",
        "用 AIPC-locked 整理青禾",
        "空值测试用 AIPC-qwen3.8-flash 整理青禾",
        "非法模型测试用 AIPC-qwen3.8-flash 整理青禾",
        "深度effort测试用 AIPC-qwen3.8-flash 整理青禾",
        "每天 09:00 用 AIPC-qwen3.8-flash 整理青禾",
        "任务A用 AIPC-qwen3.8-flash 整理青禾；任务B整理星岚",
        "整理2026年第三季度华东区渠道复盘报告方案A；整理2026年第三季度华东区渠道复盘报告方案B，请用 AIPC-qwen3.8-flash",
    ] {
        let id = h.submit(input).unwrap();
        let snap = observe(&h, |s| {
            s.messages.iter().any(|m| {
                m.id == id
                    && matches!(m.status.as_str(), "done" | "interrupted")
            })
        })
        .await;
        assert!(snap.tasks.is_empty(), "unexpected task for input: {input}");
    }
    assert_eq!(resolve_calls.load(Ordering::SeqCst), 0);
    assert_eq!(work_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn saved_empty_exact_model_refuses_execution_across_reopen_and_edits() {
    use flowy_pa_harness::WorkRouting;
    use sha2::{Digest, Sha256};

    const DEFAULT_ID: &str = "AIPC-deepseek-v4.1-flash";

    let dir = directory();
    let h = open(dir.path(), FIRST, document("青禾", None)).unwrap();
    h.submit("整理青禾通知").unwrap();
    let first =
        observe(&h, |s| s.tasks.len() == 1 && s.tasks[0].status == "done")
            .await;
    let task_id = first.tasks[0].id.clone();
    drop(h);

    #[expect(
        clippy::disallowed_methods,
        reason = "Test injects corrupted persisted exact_model via normalized Windows path."
    )]
    fn open_test_db(path: &Path) -> rusqlite::Connection {
        rusqlite::Connection::open(
            flowy_platform::persistence::windows_extended_path(path),
        )
        .unwrap()
    }

    let db_path = dir
        .path()
        .join(format!("{:x}", Sha256::digest(FIRST.as_bytes())))
        .join("chats.sqlite3");
    {
        let conn = open_test_db(&db_path);
        let changed = conn
            .execute(
                "UPDATE task_chat SET body = json_set(body, '$.exact_model', '') WHERE id = ?1",
                [&task_id],
            )
            .unwrap();
        assert_eq!(changed, 1);
    }

    // Reopen WITH WorkRouting: follow-up edit must fail closed with zero resolver/work calls.
    let resolve_calls = Arc::new(AtomicUsize::new(0));
    let work_calls = Arc::new(AtomicUsize::new(0));
    let resolve_spy = Arc::clone(&resolve_calls);
    let work_spy = Arc::clone(&work_calls);
    let reopened = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, ctx, opts| {
            if opts
                .session_id
                .as_deref()
                .is_some_and(|s| s.starts_with("work/"))
                || ctx.tools.iter().any(|t| t.name == "write")
            {
                work_spy.fetch_add(1, Ordering::SeqCst);
            }
            reply(model, Content::text("done"), None)
        }),
    )
    .unwrap();
    reopened
        .register_work_routing(WorkRouting {
            catalog: Arc::new(|| vec![DEFAULT_ID.to_owned()]),
            resolve: Arc::new(move |_, _, _, _| {
                resolve_spy.fetch_add(1, Ordering::SeqCst);
                Err("resolver must not be called for invalid saved exact_model"
                    .into())
            }),
        })
        .unwrap();
    let saved = reopened.snapshot().unwrap();
    let t1 = saved.tasks.iter().find(|t| t.id == task_id).unwrap();
    let mut edit1 = control(t1, "message");
    edit1.text = "续轮编辑一次".into();
    reopened.input_submit(edit1).unwrap();
    let after1 = observe(&reopened, |s| {
        s.tasks.iter().any(|t| {
            t.id == task_id && t.revision == 2 && t.status == "interrupted"
        })
    })
    .await;
    assert_eq!(resolve_calls.load(Ordering::SeqCst), 0);
    assert_eq!(work_calls.load(Ordering::SeqCst), 0);
    drop(reopened);

    // Reopen WITHOUT any work resolver: another edit must still refuse instead of falling back to default.
    let default_work_calls = Arc::new(AtomicUsize::new(0));
    let default_spy = Arc::clone(&default_work_calls);
    let no_resolver = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, ctx, opts| {
            if opts
                .session_id
                .as_deref()
                .is_some_and(|s| s.starts_with("work/"))
                || ctx.tools.iter().any(|t| t.name == "write")
            {
                default_spy.fetch_add(1, Ordering::SeqCst);
            }
            reply(model, Content::text("done"), None)
        }),
    )
    .unwrap();
    let t2 = after1.tasks.iter().find(|t| t.id == task_id).unwrap();
    let mut edit2 = control(t2, "message");
    edit2.text = "无resolver重开续轮".into();
    no_resolver.input_submit(edit2).unwrap();
    observe(&no_resolver, |s| {
        s.tasks.iter().any(|t| {
            t.id == task_id && t.revision == 3 && t.status == "interrupted"
        })
    })
    .await;
    assert_eq!(default_work_calls.load(Ordering::SeqCst), 0);
    drop(no_resolver);

    let conn = open_test_db(&db_path);
    let stored: Option<String> = conn
        .query_row(
            "SELECT json_extract(body, '$.exact_model') FROM task_chat WHERE id = ?1",
            [&task_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored.as_deref(), Some(""));
}

#[tokio::test]
async fn main_recovers_only_an_undispatched_read_with_its_original_receipt() {
    use flowy_pa_harness::{ApplicationAction, Applications};
    for (first, next, expected, repaired) in [
        (json!({}), "demo:read", 1, true),
        (json!({}), "revoke", 0, false),
        (json!({"action_name":"demo:read"}), "demo:read", 1, true),
        (
            json!({"action_name":"demo:read","json_args":{"extra":"private"}}),
            "demo:read",
            1,
            true,
        ),
        (json!({"action_name":"demo:read"}), "demo:write", 0, false),
        (json!({"action_name":"demo:write"}), "demo:read", 0, false),
        (json!({"action_name":"removed"}), "demo:read", 0, false),
        (
            json!({"action_name":"demo:read","json_args":{}}),
            "demo:read",
            1,
            false,
        ),
    ] {
        let dir = directory();
        let attempts = Arc::new(AtomicUsize::new(0));
        let calls = attempts.clone();
        let active = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let grant = active.clone();
        let already_sent = first.get("json_args") == Some(&json!({}));
        let allow_correction = first.get("action_name").is_none()
            || first["action_name"] == "demo:read" && !already_sent;
        let args = first.clone();
        let h = open(dir.path(), FIRST, stream_fn(move |model, ctx, _| {
            let action = match ctx.messages.last().unwrap() {
                Message::User(_) => Content::tool_call("initial", "execute_action", args.clone()),
                Message::ToolResult(r) if r.tool_call_id == "initial" => {
                    assert!(allow_correction && r.is_error);
                    assert_eq!(calls.load(Ordering::SeqCst), 0);
                    let error = Content::text_only(&r.content, "");
                    assert!(error.contains("json_args") && !error.contains("private"));
                    assert!(matches!(ctx.messages.iter().rev().nth(1), Some(Message::Assistant(a)) if matches!(&a.content[0], Content::ToolCall(c) if c.id == "initial" && c.arguments == args)));
                    let action = ctx.tools.iter().find(|t| t.name == "execute_action").unwrap();
                    assert_eq!(action.parameters.as_value()["properties"]["action_name"]["enum"], json!(["demo:read"]));
                    assert!(ctx.tools.iter().all(|t| matches!(t.name.as_str(), "execute_action" | "say")));
                    let next = if next == "revoke" {
                        active.store(false,Ordering::SeqCst);
                        "demo:read"
                    } else {next};
                    Content::tool_call("corrected", "execute_action", json!({"action_name":next, "json_args":{}}))
                }
                Message::ToolResult(r) if r.tool_call_id == "corrected" => {
                    assert!(!r.is_error);
                    assert!(ctx.tools.iter().all(|t|t.name=="say"));
                    Content::tool_call("reply", "say", json!({"text":"已读取"}))
                }
                _ => Content::text("done")
            };
            reply(model,action,None)
        })).unwrap();
        let invocations = attempts.clone();
        h.register_applications(Arc::new(move |_| {
            let count = invocations.clone();
            Some(Applications {
                revision: 1,
                actions: vec![
                    ApplicationAction {
                        name: "demo:read",
                        description: "Read",
                        writes: false,
                        optional_strings: &[],
                    },
                    ApplicationAction {
                        name: "demo:write",
                        description: "Change",
                        writes: true,
                        optional_strings: &[],
                    },
                ],
                current: {
                    let grant = grant.clone();
                    Arc::new(move || grant.load(Ordering::SeqCst))
                },
                execute: Arc::new(move |name, _, _| {
                    assert_eq!(name, "demo:read");
                    count.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async move {
                        if already_sent {
                            Err("execution outcome unknown".into())
                        } else {
                            Ok(json!({"found":true}))
                        }
                    })
                }),
            })
        }))
        .unwrap();
        let id = h.submit("只查看现有记录").unwrap();
        let view = observe(&h, |s| {
            s.messages.iter().any(|m| {
                m.id == id
                    && matches!(m.status.as_str(), "done" | "interrupted")
            })
        })
        .await;
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            expected,
            "{first} -> {next}"
        );
        assert_eq!(view.messages.iter().any(|m| m.text == "已读取"), repaired);
    }
}

#[tokio::test]
async fn main_cannot_restore_an_action_removed_after_a_routine_lookup() {
    use flowy_pa_harness::{ApplicationAction, Applications, Reminders};
    let dir = directory();
    let attempts = Arc::new(AtomicUsize::new(0));
    let calls = attempts.clone();
    let h = open(
        dir.path(),
        FIRST,
        stream_fn(move |model, ctx, _| {
            let action = match calls.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    assert!(
                        ctx.tools.iter().any(|t| t.name == "execute_action")
                    );
                    Content::tool_call(
                        "lookup",
                        "search_routine",
                        json!({"query":"review"}),
                    )
                }
                1 => {
                    assert!(
                        ctx.tools.iter().all(|t| t.name != "execute_action")
                    );
                    Content::tool_call("invalid", "execute_action", json!({}))
                }
                _ => Content::text("done"),
            };
            reply(model, action, None)
        }),
    )
    .unwrap();
    h.register_applications(Arc::new(|_| {
        Some(Applications {
            revision: 1,
            actions: vec![ApplicationAction {
                name: "demo:read",
                description: "Read",
                writes: false,
                optional_strings: &[],
            }],
            current: Arc::new(|| true),
            execute: Arc::new(|_, _, _| panic!("must stay unavailable")),
        })
    }))
    .unwrap();
    h.register_reminders(Arc::new(|_| {
        Some(Reminders {
            clock: "UTC".into(),
            execute: Box::new(|_| {
                Ok(json!({"unique":false,"items":[],"more":false}))
            }),
        })
    }))
    .unwrap();
    let key = h.submit("查找提醒").unwrap();
    let snap = observe(&h, |s| {
        s.messages.iter().any(|m| {
            m.id == key && matches!(m.status.as_str(), "interrupted" | "done")
        })
    })
    .await;
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert!(
        snap.messages
            .iter()
            .any(|m| m.id == key && m.status == "interrupted")
    );
}
