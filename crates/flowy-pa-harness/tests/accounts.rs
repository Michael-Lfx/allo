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
