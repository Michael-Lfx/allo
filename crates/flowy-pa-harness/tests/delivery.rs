#![cfg(test)]
//! The provider supplies model events only. All scheduling, tool effects,
//! message relationships and document bytes must come from the public API.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flowy_pa_harness::{Harness, Snapshot, Task};
use rpi_agent::{StreamFn, stream_fn};
use rpi_ai::{
    Api, AssistantMessage, AssistantMessageEvent, Content, Context, DoneReason,
    Message, Model, ToolResultMessage, UserContent,
    event_stream::{
        AssistantMessageEventStream, create_assistant_message_event_stream,
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

#[path = "delivery/answers.rs"]
mod answers;

#[path = "delivery/capacity.rs"]
mod capacity;

#[path = "delivery/edit_recovery.rs"]
mod edit_recovery;

#[path = "delivery/event_batch.rs"]
mod event_batch;

#[path = "delivery/schedule_report.rs"]
mod schedule_report;

#[path = "delivery/staged_summary.rs"]
mod staged_summary;

const OWNER: &str = "local-test";
const RESEARCH: &str = "帮我调研 SQLite FTS5 全文检索的使用方式、优缺点和适用场景，整理成一份 Markdown 文档，附官方资料链接，完成后发给我。";
const MD: &str = "# SQLite FTS5\n\n用 CREATE VIRTUAL TABLE notes USING fts5(body); 创建全文索引，写入笔记后用 MATCH 检索。适合本地笔记的关键词和短语搜索。优点是无需额外服务，代价是索引占用空间且更新需要维护。\n\n[官方资料](https://www.sqlite.org/fts5.html)";
const TITLE: &str = "FTS5 调研";
const STEP: Duration = Duration::from_secs(20);
const TRAVEL: &str = "另外，帮我整理一份深圳三日游的 HTML 攻略，包含景点、美食和每日行程。这是另一项独立任务。";
const QUESTION: &str = "SQLite 是什么？简单用两句话回答我。";
const PROGRESS: &str = "刚才两个任务分别进展如何？";
const SHORT: &str =
    "SQLite 是一个嵌入式关系数据库。应用程序可直接用它读写本地数据库文件。";
const UPDATE: &str = "FTS5 调研和深圳攻略都在进行，尚无成品。";
const EDIT: &str = "只改深圳攻略，第三天改吃盐田海鲜粥，其余安排不变。";
const EDIT_ACK: &str = "改动已排入深圳攻略，正在等它接收。";
const STOP: &str = "只停止深圳攻略，FTS5 调研继续。";
const STOP_ACK: &str = "已停止深圳攻略，FTS5 调研继续。";
const OLD_REPLY: &str = "深圳三日游已整理好，第三天去盐田吃海鲜。";
const WORK_REPLY: &str = "文件已经整理好，请查看。";
const PUBLIC_REPLY: &str = "文件已整理好。";
const HTML: &str = r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8"><title>深圳三日游</title></head><body><h1>深圳三日游</h1><p>第一天：莲花山公园、市民中心，喝早茶。</p><p>第二天：南头古城、深圳湾公园，尝烧鹅。</p><p>第三天：大梅沙海滨公园，去盐田吃海鲜。</p></body></html>"#;

struct Trace {
    start: Instant,
    log: Mutex<std::fs::File>,
    #[cfg(feature = "capture-acceptance")]
    dispatch: Mutex<
        Option<
            tokio::sync::oneshot::Receiver<flowy_pa_harness::DispatchSample>,
        >,
    >,
    #[cfg(feature = "capture-acceptance")]
    captured: std::sync::OnceLock<Snapshot>,
}

impl Trace {
    fn new(tag: &str) -> (tempfile::TempDir, PathBuf, Arc<Self>) {
        let mut builder = tempfile::Builder::new();
        builder.prefix(tag);
        let dir = if let Some(base) = std::env::var_os("FLOWY_PA_EVIDENCE") {
            let base = PathBuf::from(base);
            assert!(base.is_absolute());
            std::fs::create_dir_all(&base).expect("evidence directory");
            builder.disable_cleanup(true).tempdir_in(base)
        } else {
            builder.tempdir()
        }
        .expect("isolated run");
        let log = std::fs::File::create_new(dir.path().join("events.jsonl"))
            .expect("trace");
        let root = dir.path().join("product");
        let trace = Arc::new(Self {
            start: Instant::now(),
            log: Mutex::new(log),
            #[cfg(feature = "capture-acceptance")]
            dispatch: Mutex::new(None),
            #[cfg(feature = "capture-acceptance")]
            captured: std::sync::OnceLock::new(),
        });
        trace.record(json!({"root":root,"controlled_pi":true}));
        eprintln!("Evidence: {}", dir.path().display());
        (dir, root, trace)
    }

    fn record(&self, event: Value) {
        let mut log = self.log.lock().expect("trace lock");
        #[cfg(feature = "capture-acceptance")]
        self.drain_dispatch(&mut log);
        let row = json!({"elapsed_us": self.start.elapsed().as_micros(), "event":event});
        writeln!(log, "{row}").expect("append trace");
        drop(log);
    }

    // Drain before the next event, including the worker's first model request.
    // The commit sample has its own capture time, independent of log I/O.
    #[cfg(feature = "capture-acceptance")]
    fn drain_dispatch(&self, log: &mut std::fs::File) {
        use tokio::sync::oneshot::error::TryRecvError;
        let mut slot = self.dispatch.lock().unwrap();
        let Some(rx) = slot.as_mut() else { return };
        let (at, result) = match rx.try_recv() {
            Ok(sample) => sample,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Closed) => panic!("dispatch sample lost"),
        };
        *slot = None;
        drop(slot);
        let snapshot = result.expect("committed dispatch snapshot");
        let row = json!({
            "elapsed_us": self.start.elapsed().as_micros(),
            "event": {"stage":"after_commit_before_launch",
                "captured_us":at.duration_since(self.start).as_micros(),
                "snapshot":snapshot}
        });
        writeln!(log, "{row}").expect("append dispatch sample");
        self.captured.set(snapshot).expect("single dispatch sample");
    }

    fn submit(&self, h: &Harness, text: &str) -> String {
        self.record(json!({"submit":text}));
        let id = h.submit(text).expect("accepted original");
        self.record(json!({"accepted":id}));
        id
    }

    async fn wait(
        &self,
        h: &Harness,
        stage: &str,
        ready: impl Fn(&Snapshot) -> bool + Send + Sync,
    ) -> Snapshot {
        let start = Instant::now();
        let mut last = Value::Null;
        loop {
            let snapshot = h.snapshot().expect("public snapshot");
            let observed = json!(snapshot);
            if observed != last {
                self.record(json!({"stage":stage,"snapshot":observed}));
                last = observed;
            }
            assert!(
                !snapshot.tasks.iter().any(|t| t.status == "failed"),
                "failed at {stage}: {last}"
            );
            if ready(&snapshot) {
                return snapshot;
            }
            assert!(start.elapsed() < STEP, "timeout at {stage}: {last}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn open(
        &self,
        h: &Harness,
        source: &str,
        request: &str,
        name: &str,
        expected: &str,
    ) -> String {
        let snapshot = h.snapshot().expect("public asset projection");
        let parent = snapshot
            .messages
            .iter()
            .find(|m| m.id == source)
            .expect("original message");
        assert_eq!(parent.text, request);
        let replies: Vec<_> = snapshot
            .messages
            .iter()
            .filter(|m| {
                m.reply_to.as_deref() == Some(source) && !m.assets.is_empty()
            })
            .collect();
        let [reply] = replies.as_slice() else {
            panic!("expected one delivery for {source}")
        };
        let [asset] = reply.assets.as_slice() else {
            panic!("expected one asset for {source}")
        };
        let task = snapshot
            .tasks
            .iter()
            .find(|t| t.requests.last().is_some_and(|r| r.parent == parent.id))
            .expect("task for this delivery request");
        let count = if source == task.source { 1 } else { 2 };
        assert_eq!(task.requests.len(), count);
        assert_eq!(task.requests[0].parent, task.source);
        assert_eq!(task.requests[count - 1].brief, request);
        assert_eq!(task.received, count as u64);
        assert_eq!(task.revision, task.received);
        assert_eq!(asset.task, task.id);
        assert_eq!(asset.revision, task.revision);
        assert_eq!(asset.name, name);
        assert_eq!(task.status, "done");
        assert_ne!(reply.text.trim(), "");
        assert_eq!(task.report.as_deref(), Some(WORK_REPLY));
        assert_eq!(reply.text, PUBLIC_REPLY);
        let bytes = h
            .open_asset(&parent.id, &asset.id)
            .expect("open from original message");
        let digest = format!("{:x}", Sha256::digest(&bytes));
        self.record(json!({"opened":asset.id,"parent":parent.id,"reply":reply.id,
            "bytes":bytes.len(),"sha256":digest,"task":task.id,"revision":task.revision,
            "body":std::str::from_utf8(&bytes).expect("text document")}));
        assert_eq!(asset.sha256, digest);
        assert_eq!(bytes, expected.as_bytes());
        asset.id.clone()
    }
}

fn open(root: &Path, stream: StreamFn) -> Harness {
    let mut model = Model::new(
        "controlled",
        "Controlled",
        Api::Other("local".into()),
        "local",
        "",
    );
    model.context_window = 64_000;
    model.max_tokens = 4096;
    Harness::open(root, OWNER, model, stream).expect("open isolated account")
}

fn last_tool(context: &Context) -> Option<&ToolResultMessage> {
    match context.messages.last().expect("Pi input") {
        Message::User(_) => None,
        Message::ToolResult(result) => {
            assert!(!result.is_error, "tool rejected: {result:?}");
            Some(result)
        }
        other @ Message::Assistant(_) => {
            panic!("unexpected Pi input {other:?}")
        }
    }
}

fn respond(
    model: &Model,
    content: Content,
    trace: Arc<Trace>,
    gate: Option<Arc<Pause>>,
    signal: tokio_util::sync::CancellationToken,
) -> AssistantMessageEventStream {
    respond_batch(model, vec![content], trace, gate, signal)
}

fn respond_batch(
    model: &Model,
    content: Vec<Content>,
    trace: Arc<Trace>,
    gate: Option<Arc<Pause>>,
    signal: tokio_util::sync::CancellationToken,
) -> AssistantMessageEventStream {
    let mut message = AssistantMessage::empty(
        model.api.clone(),
        model.provider.clone(),
        model.id.clone(),
        0,
    );
    let reason = if content.iter().any(|c| matches!(c, Content::ToolCall(_))) {
        DoneReason::ToolUse
    } else {
        DoneReason::Stop
    };
    message.stop_reason = reason.into();
    message.content = content;
    let (mut producer, stream) = create_assistant_message_event_stream();
    tokio::spawn(async move {
        if let Some(gate) = &gate {
            gate.release.notified().await;
        }
        let live = !signal.is_cancelled();
        trace.record(json!({"model_response":message}));
        let started = producer
            .push(AssistantMessageEvent::Start {
                partial: Arc::new(message.clone()),
            })
            .await;
        let sent = producer
            .push(AssistantMessageEvent::Done { reason, message })
            .await;
        if let Some(gate) = gate {
            trace.record(json!({"released_stream":{"live":live,"started":started,"sent":sent}}));
            *gate.accepted.lock().expect("stream observation") =
                Some(live && started && sent);
        }
    });
    stream
}

fn make_file(tool: Option<&str>, name: &str, content: &str) -> Content {
    match tool {
        None => Content::tool_call(
            "write",
            "write",
            json!({"name":name,"content":content}),
        ),
        Some("write") => Content::tool_call(
            "show",
            "execute_action",
            json!({"action_name":"core:show_file","json_args":{"path":name}}),
        ),
        Some("execute_action") => Content::text(WORK_REPLY),
        other => panic!("unexpected work step {other:?}"),
    }
}

fn report_response(
    context: &Context,
    input: &str,
    last: Option<&str>,
) -> Content {
    assert!(context.tools.iter().any(|tool| tool.name == "say"));
    assert!(!context.tools.iter().any(|tool| tool.name == "chat_start"));
    let raw = input
        .strip_prefix("<task_events>")
        .and_then(|s| s.strip_suffix("</task_events>"))
        .expect("report envelope");
    let event: Value = serde_json::from_str(raw).expect("task report");
    assert_eq!(
        context.tools.iter().any(|tool| tool.name == "chat_send"),
        event["by"] != "guardian"
    );
    assert_eq!(event["answer"], WORK_REPLY);
    let files = event["files"].as_array().expect("displayed copies");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["task"], event["task"]);
    assert_eq!(event["document"]["revision"], files[0]["revision"]);
    assert_eq!(event["document"]["selected"], true);
    match last {
        None => Content::tool_call(
            "report",
            "say",
            json!({"text":PUBLIC_REPLY,"complete":true}),
        ),
        Some("say") => Content::text("已报告。"),
        _ => panic!("unexpected report step {last:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sibling_tasks_cannot_use_each_others_requirement_in_a_gap_notice() {
    let (_dir, root, trace) = Trace::new("sibling-");
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let content = if input.starts_with("<task_events>") {
            vec![Content::tool_call(
                "notice",
                "say",
                json!({"complete":false,"gap":"missing","text":"旅行路线"}),
            )]
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => vec![
                    Content::tool_call(
                        "a",
                        "chat_start",
                        json!({"title":"预算表","brief":"整理预算表"}),
                    ),
                    Content::tool_call(
                        "b",
                        "chat_start",
                        json!({"title":"旅行方案","brief":"整理旅行路线"}),
                    ),
                ],
                Some("chat_start") => vec![Content::tool_call(
                    "ack",
                    "say",
                    json!({"text":"已记录两项。"}),
                )],
                Some("say") => vec![Content::text("done")],
                _ => panic!("unexpected main tool"),
            }
        } else {
            vec![make_file(last, "draft.md", "草稿")]
        };
        respond_batch(model, content, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    let id = trace.submit(&h, "请整理预算表，另外整理旅行路线。");
    let end = trace
        .wait(&h, "both reviews", |s| {
            s.tasks.iter().filter(|t| t.status == "incomplete").count() == 2
        })
        .await;
    let reports = end
        .messages
        .iter()
        .filter(|m| m.origin == "report" && m.reply_to.as_ref() == Some(&id))
        .collect::<Vec<_>>();
    assert_eq!(reports.len(), 2);
    assert!(
        reports
            .iter()
            .all(|m| m.task_id.is_none() && m.assets.is_empty())
    );
    assert_eq!(
        reports
            .iter()
            .filter(|m| m.text.contains("旅行路线"))
            .count(),
        1
    );
    assert!(
        reports
            .iter()
            .any(|m| m.text.contains("预算表") && !m.text.contains("旅行路线"))
    );
    assert!(reports.iter().any(|m|m.text.contains("旅行方案") && m.text.contains("旅行路线")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflicting_review_neither_releases_the_file_nor_asks_for_an_edit() {
    let (_dir, root, trace) = Trace::new("conflicting-");
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let content = if input.starts_with("<task_events>") {
            let deliver = report_response(ctx, &input, last);
            let event: Value = serde_json::from_str(
                input
                    .trim_start_matches("<task_events>")
                    .trim_end_matches("</task_events>"),
            )
            .unwrap();
            vec![
                deliver,
                Content::tool_call(
                    "repair",
                    "chat_send",
                    json!({"chatId":event["task"],"text":"还有错误，暂不交付。"}),
                ),
            ]
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            vec![match last {
                None => Content::tool_call(
                    "create",
                    "chat_start",
                    json!({"title":TITLE,"brief":RESEARCH}),
                ),
                Some("chat_start") => {
                    Content::tool_call("ack", "say", json!({"text":"已记录。"}))
                }
                Some("say") => Content::text("done"),
                _ => panic!("unexpected main tool"),
            }]
        } else {
            vec![make_file(last, "fts5.md", MD)]
        };
        respond_batch(model, content, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    let id = trace.submit(&h, RESEARCH);
    let end = trace
        .wait(&h, "inconsistent review", |s| {
            s.tasks.iter().any(|t| {
                t.revision > 1
                    || matches!(
                        t.status.as_str(),
                        "done" | "interrupted" | "unreported" | "incomplete"
                    )
            })
        })
        .await;
    let [task] = end.tasks.as_slice() else {
        panic!("expected one task")
    };
    assert_eq!(task.source, id);
    assert_eq!(task.revision, 1);
    assert!(task.feedback.is_empty());
    assert_eq!(task.status, "interrupted");
    assert!(
        end.messages
            .iter()
            .all(|m| m.assets.is_empty() && m.text != PUBLIC_REPLY)
    );
    assert_eq!(task.staged.len(), 1);
    assert!(h.open_asset(&id, &task.staged[0].id).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn single_document_opens_from_original_and_reopens() {
    exercise_single(MD, |context| {
        make_file(
            last_tool(context).map(|r| r.tool_name.as_str()),
            "fts5.md",
            MD,
        )
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn correct_a_private_first_draft_before_show_and_reopen_the_exact_result()
{
    let expected =
        format!("{MD}\r\n插入一条 blue sky 后，MATCH 'sky' 命中 1 条。\r\n");
    let draft = expected.replace("命中 1 条", "命中 0 条");
    let check = expected.clone();
    let final_text = expected.replace("命中 1 条", "只命中 1 条");
    exercise_single(&final_text, move |context| {
        let Some(tool) = last_tool(context) else {
            return make_file(None, "fts5.md", &draft);
        };
        let read =
            |id| Content::tool_call(id, "read", json!({"name":"fts5.md"}));
        match tool.tool_call_id.as_str() {
            "write" => read("before"),
            "before" => {
                assert_eq!(Content::text_only(&tool.content, ""), draft);
                if !context.tools.iter().any(|t| t.name == "edit") {
                    return make_file(Some("write"), "fts5.md", &draft);
                }
                Content::tool_call(
                    "fix",
                    "edit",
                    json!({"edits":[{
                        "old_string":"命中 0 条", "new_string":"命中 1 条"
                    }]}),
                )
            }
            "fix" => {
                assert!(context.tools.iter().any(|t| t.name == "write"));
                read("after")
            }
            "after" => {
                assert_eq!(Content::text_only(&tool.content, ""), check);
                Content::tool_call(
                    "fix-again",
                    "edit",
                    json!({"edits":[{
                        "old_string":"命中 1 条", "new_string":"只命中 1 条"
                    }]}),
                )
            }
            "fix-again" => read("checked"),
            "checked" => {
                assert_eq!(
                    Content::text_only(&tool.content, ""),
                    check.replace("命中 1 条", "只命中 1 条")
                );
                assert!(context.tools.iter().any(|t| t.name == "write"));
                make_file(Some("write"), "fts5.md", &check)
            }
            "show" => Content::text(WORK_REPLY),
            other => panic!("unexpected work step {other}"),
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn document_review_sees_the_original_commission_even_if_the_brief_omits_a_requirement()
 {
    const ORIGINAL: &str = "准备交接说明，保留审批编号 ZX-713。";
    const BRIEF: &str = "准备交接说明。";
    let (_dir, root, trace) = Trace::new("commission-");
    let log = trace.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |model, ctx, opts| {
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let input = prompt(ctx);
        let content = if input.starts_with("<task_events>") {
            if last.is_none() {
                let event: Value = serde_json::from_str(
                    input
                        .trim_start_matches("<task_events>")
                        .trim_end_matches("</task_events>"),
                )
                .unwrap();
                tx.send(event).unwrap();
            }
            if last.is_some() {
                Content::text("done")
            } else {
                Content::tool_call(
                    "notice",
                    "say",
                    json!({"complete":false,"gap":"missing","text":""}),
                )
            }
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"交接","brief":BRIEF}),
                ),
                Some("chat_start") => {
                    Content::tool_call("ack", "say", json!({"text":"已接收。"}))
                }
                _ => Content::text("done"),
            }
        } else {
            assert!(
                !input.contains("ZX-713"),
                "the Work must see only its own brief"
            );
            make_file(last, "handover.md", "交接说明")
        };
        respond(model, content, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    let source = trace.submit(&h, ORIGINAL);
    let review = tokio::time::timeout(Duration::from_secs(25), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(review["requests"][0]["brief"], BRIEF);
    assert_eq!(review["guardian_inputs"][0]["id"], source);
    assert_eq!(review["guardian_inputs"][0]["text"], ORIGINAL);
}

async fn exercise_single(
    expected: &str,
    work: impl Fn(&Context) -> Content + Send + Sync + 'static,
) {
    let (_dir, root, trace) = Trace::new("single-");
    let log = Arc::clone(&trace);
    let stream = stream_fn(move |model, context, options| {
        log.record(json!({"model_request":context}));
        let last = last_tool(context).map(|r| r.tool_name.as_str());
        let input = prompt(context);
        let content = if input.starts_with("<task_events>") {
            report_response(context, &input, last)
        } else if context.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => Content::tool_call(
                    "create",
                    "chat_start",
                    json!({"title":TITLE,"brief":RESEARCH}),
                ),
                Some("chat_start") => Content::tool_call(
                    "ack",
                    "say",
                    json!({"text":"已接收 FTS5 调研。"}),
                ),
                Some("say") => Content::text("已受理。"),
                other => panic!("unexpected main step {other:?}"),
            }
        } else {
            work(context)
        };
        respond(
            model,
            content,
            Arc::clone(&log),
            None,
            options.signal.clone(),
        )
    });
    let h = open(&root, stream);
    let source = trace.submit(&h, RESEARCH);
    let done = trace
        .wait(&h, "first delivery", |s| {
            assert!(
                !s.tasks.iter().any(|t| t.status == "interrupted"),
                "interrupted before delivery"
            );
            s.tasks.iter().any(|t| t.status == "done")
                && s.messages.iter().any(|m| !m.assets.is_empty())
        })
        .await;
    let [task] = done.tasks.as_slice() else {
        panic!("expected one task")
    };
    assert_eq!(task.source, source);
    assert_eq!(task.title, TITLE);
    let asset = trace.open(&h, &source, RESEARCH, "fts5.md", expected);
    drop(h);
    let reopened = open(
        &root,
        stream_fn(|_, _, _| panic!("reopen must not rerun the model")),
    );
    let saved = reopened.snapshot().expect("restored snapshot");
    trace.record(json!({"reopened":saved}));
    assert_eq!(saved.tasks.len(), 1);
    assert_eq!(saved.tasks[0].id, task.id);
    assert_eq!(saved.tasks[0].revision, task.revision);
    assert_eq!(
        trace.open(&reopened, &source, RESEARCH, "fts5.md", expected),
        asset
    );
}

#[derive(Clone, Copy)]
struct Document {
    request: &'static str,
    title: &'static str,
    ack: &'static str,
    name: &'static str,
    content: &'static str,
}

const DOCUMENTS: [Document; 2] = [
    Document {
        request: RESEARCH,
        title: TITLE,
        ack: "已接收 FTS5 调研。",
        name: "fts5.md",
        content: MD,
    },
    Document {
        request: TRAVEL,
        title: "深圳攻略",
        ack: "已接收深圳攻略。",
        name: "shenzhen.html",
        content: HTML,
    },
];

#[derive(Default)]
struct Pause {
    requests: AtomicUsize,
    release: Notify,
    accepted: Mutex<Option<bool>>,
}

impl Pause {
    fn enter(self: &Arc<Self>) -> Arc<Self> {
        assert_eq!(
            self.requests.fetch_add(1, Ordering::SeqCst),
            0,
            "duplicate request"
        );
        Arc::clone(self)
    }

    fn entered(&self) -> bool {
        self.requests.load(Ordering::SeqCst) == 1
    }
}

#[derive(Default)]
struct Pair {
    first: Arc<Pause>,
    work: [Arc<Pause>; 2],
    queries: AtomicUsize,
    intervention: Option<&'static str>,
    old_reply: Arc<Pause>,
    revised: Arc<Pause>,
    cut: AtomicUsize,
    start_after_ack: bool,
}

fn prompt(context: &Context) -> String {
    context
        .messages
        .iter()
        .rev()
        .find_map(|message| {
            let Message::User(user) = message else {
                return None;
            };
            Some(match &user.content {
                UserContent::Text(text) => text.clone(),
                UserContent::Blocks(blocks) => Content::text_only(blocks, ""),
            })
        })
        .expect("original user input to Pi")
}

fn main_response(
    pair: &Pair,
    input: &str,
    last: Option<&ToolResultMessage>,
) -> Content {
    if let Some(tool) = last {
        match tool.tool_name.as_str() {
            "say" if pair.start_after_ack && input == RESEARCH => {
                return Content::tool_call(
                    "extra",
                    "chat_start",
                    json!({"title":"深圳三日游 HTML 攻略","brief":TRAVEL}),
                );
            }
            "chat_start" if tool.tool_call_id == "extra" => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .unwrap();
                assert_eq!(receipt["applied"], false);
                return Content::text("done");
            }
            "say" => return Content::text("已答复。"),
            "chat_list" => {
                let raw = Content::text_only(&tool.content, "");
                let rows: Vec<Value> =
                    serde_json::from_str(&raw).expect("task inventory");
                assert_eq!(rows.len(), 2);
                for doc in DOCUMENTS {
                    let task = rows
                        .iter()
                        .find(|t| t["title"] == doc.title)
                        .expect("listed task");
                    assert_eq!(task["status"], "running");
                    assert_eq!(task["revision"], 1);
                    assert_eq!(task["received"], 1);
                }
                pair.queries.fetch_add(1, Ordering::SeqCst);
                if input == PROGRESS {
                    return Content::tool_call(
                        "update",
                        "say",
                        json!({"text": UPDATE}),
                    );
                }
                let target = rows
                    .iter()
                    .find(|t| t["title"] == "深圳攻略")
                    .expect("requested guide");
                let id = target["id"].as_str().expect("live chat id");
                return match input {
                    EDIT => Content::tool_call(
                        "revise",
                        "chat_send",
                        json!({"chatId":id,"text":input}),
                    ),
                    STOP => Content::tool_call(
                        "stop",
                        "chat_stop",
                        json!({"chatId":id}),
                    ),
                    _ => panic!("unexpected lookup {input}"),
                };
            }
            "chat_send" | "chat_stop" => {
                let result: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .expect("receipt");
                let (status, revision, text) = match input {
                    EDIT => ("queued", 2, EDIT_ACK),
                    STOP => ("stopped", 1, STOP_ACK),
                    _ => panic!("unexpected effect {input}"),
                };
                assert_eq!(result["title"], "深圳攻略");
                assert_eq!(result["status"], status);
                assert_eq!(result["revision"], revision);
                assert_eq!(result["received"], 1);
                return Content::tool_call(
                    "confirm",
                    "say",
                    json!({"text": text}),
                );
            }
            "chat_start" => {
                let doc = DOCUMENTS
                    .iter()
                    .find(|doc| input == doc.request)
                    .expect("commission");
                return Content::tool_call(
                    "ack",
                    "say",
                    json!({"text": doc.ack}),
                );
            }
            other => panic!("unexpected Main effect {other}"),
        }
    }
    match input {
        QUESTION => Content::tool_call("answer", "say", json!({"text":SHORT})),
        PROGRESS | EDIT | STOP => {
            Content::tool_call("list", "chat_list", json!({}))
        }
        _ => {
            let doc = DOCUMENTS
                .iter()
                .find(|d| d.request == input)
                .expect("original commission");
            Content::tool_call(
                "create",
                "chat_start",
                json!({"title":doc.title,"brief":input}),
            )
        }
    }
}

fn pair_stream(trace: Arc<Trace>, pair: Arc<Pair>, first: usize) -> StreamFn {
    stream_fn(move |model, context, options| {
        trace.record(json!({"model_request":context}));
        let input = prompt(context);
        let last = last_tool(context);
        let (content, gate) = if input.starts_with("<task_events>") {
            (
                report_response(
                    context,
                    &input,
                    last.map(|r| r.tool_name.as_str()),
                ),
                None,
            )
        } else if context.tools.iter().any(|tool| tool.name == "chat_start") {
            if pair.intervention == Some(QUESTION)
                && input == QUESTION
                && last.is_some_and(|r| r.tool_name == "say")
            {
                pair.cut.fetch_add(1, Ordering::SeqCst);
                trace.record(json!({"eof_after_say":input}));
                let (producer, stream) =
                    create_assistant_message_event_stream();
                drop(producer);
                return stream;
            }
            let hold = last.is_none() && input == DOCUMENTS[first].request;
            (
                main_response(&pair, &input, last),
                hold.then(|| pair.first.enter()),
            )
        } else {
            let index = DOCUMENTS
                .iter()
                .position(|doc| input.contains(doc.request))
                .expect("Work has original");
            let doc = DOCUMENTS[index];
            assert!(!input.contains(DOCUMENTS[1 - index].request));
            assert!(!input.contains(QUESTION) && !input.contains(PROGRESS));
            let tool = last.map(|r| r.tool_name.as_str());
            assert!(!input.contains(STOP));
            if input.contains(EDIT) {
                assert_eq!(pair.intervention, Some(EDIT));
                assert_eq!(index, 1);
                assert_eq!(input.matches(EDIT).count(), 1);
                let revised =
                    HTML.replace("去盐田吃海鲜。", "去盐田吃海鲜粥。");
                (
                    make_file(tool, doc.name, &revised),
                    last.is_none().then(|| pair.revised.enter()),
                )
            } else if pair.intervention == Some(EDIT)
                && index == 1
                && tool == Some("execute_action")
            {
                (Content::text(OLD_REPLY), Some(pair.old_reply.enter()))
            } else {
                (
                    make_file(tool, doc.name, doc.content),
                    last.is_none().then(|| pair.work[index].enter()),
                )
            }
        };
        respond(
            model,
            content,
            Arc::clone(&trace),
            gate,
            options.signal.clone(),
        )
    })
}

fn has_reply(snapshot: &Snapshot, source: &str, text: &str) -> bool {
    snapshot
        .messages
        .iter()
        .any(|m| m.reply_to.as_deref() == Some(source) && m.text == text)
}

fn pending_pair(
    snapshot: &Snapshot,
    sources: &[String; 2],
) -> [(String, u64); 2] {
    assert_eq!(snapshot.tasks.len(), 2);
    assert!(snapshot.messages.iter().all(|m| m.assets.is_empty()));
    let tasks = [0, 1].map(|i| {
        let task = snapshot
            .tasks
            .iter()
            .find(|t| t.source == sources[i])
            .expect("actual association");
        assert_eq!(task.title, DOCUMENTS[i].title);
        assert_eq!(task.status, "running");
        assert_eq!(
            (task.revision, task.received, task.requests.len()),
            (1, 1, 1)
        );
        assert_eq!(task.requests[0].parent, sources[i]);
        assert_eq!(task.requests[0].brief, DOCUMENTS[i].request);
        (task.id.clone(), task.revision)
    });
    assert_ne!(tasks[0].0, tasks[1].0);
    tasks
}

async fn start_pair(
    trace: &Trace,
    h: &Harness,
    pair: &Pair,
    first: usize,
) -> ([String; 2], [(String, u64); 2]) {
    let mut sources = [String::new(), String::new()];
    sources[first] = trace.submit(h, DOCUMENTS[first].request);
    trace
        .wait(h, "first Main request held", |_| pair.first.entered())
        .await;
    if std::env::var_os("FLOWY_PA_ORIGINAL_CLOCK").is_some() {
        tokio::time::sleep(
            Duration::from_secs(5).saturating_sub(trace.start.elapsed()),
        )
        .await;
    }
    sources[1 - first] = trace.submit(h, DOCUMENTS[1 - first].request);
    assert_ne!(sources[0], sources[1]);
    let queued = h.snapshot().expect("second submit before first answer");
    trace.record(json!({"queued_before_first_answer": queued}));
    for (i, source) in sources.iter().enumerate() {
        assert!(
            queued
                .messages
                .iter()
                .any(|m| m.id == *source && m.text == DOCUMENTS[i].request)
        );
    }
    assert!(
        !queued
            .messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&sources[first]))
    );
    pair.first.release.notify_one();
    // Main serves the two queued requests in order. Give each turn its
    // own step while both Work responses remain held behind their gates.
    let observed = Mutex::new(None);
    let observe = |s: &Snapshot| {
        let entered = pair.work.each_ref().map(|work| work.entered());
        let ack = [0, 1].map(|i| has_reply(s, &sources[i], DOCUMENTS[i].ack));
        let mut last = observed.lock().unwrap();
        if last.replace((entered, ack)) != Some((entered, ack)) {
            eprintln!(
                "pair {:?} first={first} entered={entered:?} ack={ack:?}",
                trace.start.elapsed()
            );
        }
        [0, 1].map(|i| entered[i] && ack[i])
    };
    trace
        .wait(h, "first worker and acknowledgement", |s| observe(s)[first])
        .await;
    let active = trace
        .wait(h, "both workers waiting on content", |s| {
            observe(s) == [true; 2]
        })
        .await;
    let identities = pending_pair(&active, &sources);
    (sources, identities)
}

#[tokio::test]
async fn acknowledgement_cannot_recommission_the_other_document() {
    exercise_pair(1, 1, false, true).await;
}

async fn two_documents(first: usize, early: usize, ask_progress: bool) {
    exercise_pair(first, early, ask_progress, false).await;
}

async fn exercise_pair(
    first: usize,
    early: usize,
    ask_progress: bool,
    start_after_ack: bool,
) {
    let (_dir, root, trace) = Trace::new(if start_after_ack {
        "late-start-"
    } else {
        "pair-"
    });
    let pair = Arc::new(Pair {
        start_after_ack,
        ..Default::default()
    });
    let h = open(
        &root,
        pair_stream(Arc::clone(&trace), Arc::clone(&pair), first),
    );
    let (sources, identities) = start_pair(&trace, &h, &pair, first).await;
    if std::env::var_os("FLOWY_PA_ORIGINAL_CLOCK").is_some() {
        tokio::time::sleep(
            Duration::from_secs(13).saturating_sub(trace.start.elapsed()),
        )
        .await;
    }
    let question = trace.submit(&h, QUESTION);
    let answered = trace
        .wait(&h, "answered while both running", |s| {
            has_reply(s, &question, SHORT)
        })
        .await;
    assert_eq!(pending_pair(&answered, &sources), identities);
    if ask_progress {
        if std::env::var_os("FLOWY_PA_ORIGINAL_CLOCK").is_some() {
            tokio::time::sleep(
                Duration::from_secs(26).saturating_sub(trace.start.elapsed()),
            )
            .await;
        }
        let progress = trace.submit(&h, PROGRESS);
        let status = trace
            .wait(&h, "two live statuses", |s| has_reply(s, &progress, UPDATE))
            .await;
        assert_eq!(pending_pair(&status, &sources), identities);
    }
    assert_eq!(
        pair.queries.load(Ordering::SeqCst),
        usize::from(ask_progress)
    );
    let mut opened = Vec::new();
    for i in [early, 1 - early] {
        let doc = DOCUMENTS[i];
        trace.record(
            json!({"release_work_for":sources[i],"task":identities[i].0}),
        );
        pair.work[i].release.notify_one();
        let delivered = trace
            .wait(&h, doc.title, |s| {
                s.messages.iter().any(|m| {
                    m.reply_to.as_ref() == Some(&sources[i])
                        && !m.assets.is_empty()
                }) && s
                    .tasks
                    .iter()
                    .any(|t| t.source == sources[i] && t.status == "done")
            })
            .await;
        assert_eq!(delivered.tasks.len(), 2);
        assert_eq!(
            delivered
                .messages
                .iter()
                .map(|m| m.assets.len())
                .sum::<usize>(),
            opened.len() + 1
        );
        for (j, source) in sources.iter().enumerate() {
            let task = delivered
                .tasks
                .iter()
                .find(|t| t.source == *source)
                .expect("original task");
            assert_eq!(
                (&task.id, task.revision),
                (&identities[j].0, identities[j].1)
            );
            assert_eq!((task.received, task.requests.len()), (1, 1));
            if j != i && opened.is_empty() {
                assert_eq!(task.status, "running");
            }
        }
        let asset =
            trace.open(&h, &sources[i], doc.request, doc.name, doc.content);
        assert!(
            h.open_asset(&sources[1 - i], &asset).is_err(),
            "wrong parent opened a document"
        );
        opened.push(asset);
    }
    assert_ne!(opened[0], opened[1]);
    let doc = DOCUMENTS[early];
    assert_eq!(
        trace.open(&h, &sources[early], doc.request, doc.name, doc.content),
        opened[0]
    );
    assert!(pair.work.iter().all(|p| p.entered()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_documents_guide_first_with_progress() {
    two_documents(0, 1, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_documents_guide_first_without_progress() {
    two_documents(0, 1, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_documents_research_first_with_progress() {
    two_documents(0, 0, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_documents_reverse_commission_guide_first() {
    two_documents(1, 1, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_documents_reverse_commission_research_first() {
    two_documents(1, 0, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_documents_reverse_commission_research_first_with_progress() {
    two_documents(1, 0, true).await;
}

fn by_source<'a>(s: &'a Snapshot, source: &str) -> &'a Task {
    assert_eq!(s.tasks.len(), 2);
    s.tasks
        .iter()
        .find(|t| t.source == source)
        .expect("existing task")
}

fn no_old_guide(s: &Snapshot, source: &str) {
    assert!(s.messages.iter().all(|m| m.text != OLD_REPLY
        && (m.reply_to.as_deref() != Some(source) || m.assets.is_empty())));
    assert_ne!(by_source(s, source).report.as_deref(), Some(OLD_REPLY));
}

async fn intervention(input: &'static str, reply: &str, tag: &str) {
    let (_dir, root, trace) = Trace::new(tag);
    let pair = Arc::new(Pair {
        intervention: Some(input),
        ..Pair::default()
    });
    let h = open(&root, pair_stream(Arc::clone(&trace), Arc::clone(&pair), 0));
    let ([a, b], ids) = start_pair(&trace, &h, &pair, 0).await;
    let old_asset = if input == EDIT {
        pair.work[1].release.notify_one();
        let staged = trace
            .wait(&h, "guide displayed privately, old reply in flight", |s| {
                pair.old_reply.entered() && by_source(s, &b).staged.len() == 1
            })
            .await;
        no_old_guide(&staged, &b);
        let old = &by_source(&staged, &b).staged[0];
        assert_eq!(old.revision, 1);
        assert_eq!(
            old.sha256,
            format!("{:x}", Sha256::digest(HTML.as_bytes()))
        );
        assert!(h.open_asset(&b, &old.id).is_err());
        Some(old.id.clone())
    } else {
        None
    };
    let turn = trace.submit(&h, input);
    let status = if input == QUESTION {
        "interrupted"
    } else {
        "done"
    };
    let after = trace
        .wait(&h, "public reply and end of Main turn", |s| {
            has_reply(s, &turn, reply)
                && s.messages
                    .iter()
                    .any(|m| m.id == turn && m.status == status)
        })
        .await;
    assert_eq!(
        pair.cut.load(Ordering::SeqCst),
        usize::from(input == QUESTION)
    );
    assert_eq!(
        pair.queries.load(Ordering::SeqCst),
        usize::from(input != QUESTION)
    );
    assert!(after.messages.iter().all(|m| m.assets.is_empty()));
    let guide_state = match input {
        EDIT => ("queued", 2, 1, 2),
        STOP => ("stopped", 1, 1, 1),
        QUESTION => ("running", 1, 1, 1),
        _ => panic!("unexpected intervention"),
    };
    let check_held = |s: &Snapshot| {
        no_old_guide(s, &b);
        let guide = by_source(s, &b);
        assert_eq!(guide.id, ids[1].0);
        assert_eq!(
            (
                guide.status.as_str(),
                guide.revision,
                guide.received,
                guide.requests.len()
            ),
            guide_state
        );
        assert!(guide.staged.is_empty() && guide.report.is_none());
        assert_eq!(guide.requests[0].parent, b);
        assert_eq!(guide.requests[0].brief, TRAVEL);
        if input == EDIT {
            assert_eq!(guide.requests[1].parent, turn);
            assert_eq!(guide.requests[1].brief, EDIT);
            assert!(!pair.revised.entered());
        }
    };
    check_held(&after);
    let research = by_source(&after, &a);
    assert_eq!(research.id, ids[0].0);
    assert_eq!(
        (
            research.status.as_str(),
            research.revision,
            research.received,
            research.requests.len()
        ),
        ("running", 1, 1, 1)
    );
    if input == STOP {
        pair.work[1].release.notify_one();
        trace
            .wait(&h, "stopped guide stream released", |s| {
                check_held(s);
                pair.work[1].accepted.lock().unwrap().is_some()
            })
            .await;
    }
    pair.work[0].release.notify_one();
    let delivered = trace
        .wait(&h, "research delivered while guide cannot finish", |s| {
            check_held(s);
            by_source(s, &a).status == "done"
        })
        .await;
    assert_eq!(
        delivered
            .messages
            .iter()
            .map(|m| m.assets.len())
            .sum::<usize>(),
        1
    );
    let md = trace.open(&h, &a, RESEARCH, "fts5.md", MD);
    assert!(h.open_asset(&b, &md).is_err());
    if input == STOP {
        assert_eq!(*pair.work[1].accepted.lock().unwrap(), Some(false));
        return;
    }
    let (parent, request, expected) = if let Some(old) = old_asset.as_deref() {
        trace.record(json!({"release_old_final_after_chat_send":turn,"staged_asset":old}));
        pair.old_reply.release.notify_one();
        let revised = trace
            .wait(&h, "new guide work receives both requests", |s| {
                no_old_guide(s, &b);
                pair.old_reply.accepted.lock().unwrap().is_some()
                    && pair.revised.entered()
                    && by_source(s, &b).received == 2
            })
            .await;
        assert_eq!(
            *pair.old_reply.accepted.lock().unwrap(),
            Some(true),
            "late reply must reach a live receiver"
        );
        let guide = by_source(&revised, &b);
        assert_eq!(
            (guide.status.as_str(), guide.revision, guide.requests.len()),
            ("running", 2, 2)
        );
        assert_eq!(guide.id, ids[1].0);
        assert!(guide.staged.is_empty() && guide.report.is_none());
        assert!(
            h.open_asset(&b, old).is_err() && h.open_asset(&turn, old).is_err()
        );
        assert_eq!(
            revised
                .messages
                .iter()
                .map(|m| m.assets.len())
                .sum::<usize>(),
            1
        );
        pair.revised.release.notify_one();
        (&turn, EDIT, HTML.replace("吃海鲜。", "吃海鲜粥。"))
    } else {
        pair.work[1].release.notify_one();
        (&b, TRAVEL, HTML.to_owned())
    };
    let done = trace
        .wait(&h, "both real deliveries", |s| {
            if input == EDIT {
                no_old_guide(s, &b);
            }
            by_source(s, &b).status == "done"
        })
        .await;
    assert_eq!(by_source(&done, &b).id, ids[1].0);
    assert_eq!(by_source(&done, &a).id, ids[0].0);
    assert_eq!(
        done.messages.iter().map(|m| m.assets.len()).sum::<usize>(),
        2
    );
    assert_eq!(
        done.messages
            .iter()
            .filter(|m| m.reply_to.as_ref() == Some(&turn) && m.text == reply)
            .count(),
        1
    );
    let html = trace.open(&h, parent, request, "shenzhen.html", &expected);
    assert_ne!(html, md);
    assert!(h.open_asset(&a, &html).is_err());
    assert_eq!(trace.open(&h, &a, RESEARCH, "fts5.md", MD), md);
    if let Some(old) = old_asset {
        assert_ne!(old, html);
        assert!(h.open_asset(&b, &html).is_err());
        assert!(
            h.open_asset(&b, &old).is_err()
                && h.open_asset(&turn, &old).is_err()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revise_only_guide_while_its_old_final_is_still_in_flight() {
    intervention(EDIT, EDIT_ACK, "late-guide-").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_only_guide_preserves_research_delivery() {
    intervention(STOP, STOP_ACK, "stop-guide-").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn main_eof_after_public_answer_preserves_both_deliveries() {
    intervention(QUESTION, SHORT, "main-eof-").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn request_in_main_before_old_work_finishes_owns_the_next_turn() {
    let (_dir, root, trace) = Trace::new("early-edit-");
    let pair = Arc::new(Pair {
        intervention: Some(EDIT),
        ..Pair::default()
    });
    let base = pair_stream(trace.clone(), pair.clone(), 0);
    let barrier = Arc::new(Pause::default());
    let held = barrier.clone();
    let log = trace.clone();
    let model = stream_fn(move |model, context, opts| {
        if prompt(context) == EDIT && last_tool(context).is_none() {
            log.record(json!({"model_request":context}));
            return respond(
                model,
                Content::tool_call("list", "chat_list", json!({})),
                log.clone(),
                Some(held.enter()),
                opts.signal.clone(),
            );
        }
        if prompt(context) == EDIT
            && let Some(tool) = last_tool(context)
            && tool.tool_name == "chat_list"
        {
            log.record(json!({"model_request":context}));
            let rows: Vec<Value> =
                serde_json::from_str(&Content::text_only(&tool.content, ""))
                    .unwrap();
            let task = rows.iter().find(|t| t["title"] == "深圳攻略").unwrap();
            assert_eq!(task["status"], "pending_report");
            return respond(
                model,
                Content::tool_call(
                    "update",
                    "chat_send",
                    json!({"chatId":task["id"],"text":EDIT}),
                ),
                log.clone(),
                None,
                opts.signal.clone(),
            );
        }
        base(model, context, opts)
    });
    let h = open(&root, model);
    let ([a, b], _) = start_pair(&trace, &h, &pair, 0).await;
    pair.work[1].release.notify_one();
    trace
        .wait(&h, "old answer ready", |_| pair.old_reply.entered())
        .await;
    let amendment = trace.submit(&h, EDIT);
    trace
        .wait(&h, "main received edit", |_| barrier.entered())
        .await;
    pair.old_reply.release.notify_one();
    let cut = trace
        .wait(&h, "report behind edit", |s| {
            by_source(s, &b).status == "pending_report"
                && pair.old_reply.accepted.lock().unwrap().is_some()
        })
        .await;
    assert_eq!(*pair.old_reply.accepted.lock().unwrap(), Some(true));
    assert!(cut.messages.iter().all(|m| m.assets.is_empty()));
    #[cfg(feature = "capture-acceptance")]
    {
        let rx = h.capture_next_dispatch(&amendment).unwrap();
        *trace.dispatch.lock().unwrap() = Some(rx);
    }
    barrier.release.notify_one();
    trace
        .wait(&h, "new turn received", |s| {
            assert!(s.messages.iter().all(|m| m.assets.is_empty()));
            pair.revised.entered() && has_reply(s, &amendment, EDIT_ACK)
        })
        .await;
    #[cfg(feature = "capture-acceptance")]
    {
        let saved = trace.captured.get().expect("missing queue sample");
        let guide = by_source(saved, &b);
        assert_eq!(guide.id, by_source(&cut, &b).id);
        assert_eq!(guide.status, "queued");
        assert_eq!((guide.revision, guide.received), (2, 1));
        assert_eq!(guide.requests.last().unwrap().parent, amendment);
        assert!(saved.messages.iter().all(|m| m.assets.is_empty()));
    }
    pair.work[0].release.notify_one();
    trace
        .wait(&h, "unrelated file", |s| by_source(s, &a).status == "done")
        .await;
    trace.open(&h, &a, RESEARCH, "fts5.md", MD);
    pair.revised.release.notify_one();
    let end = trace
        .wait(&h, "revised file", |s| by_source(s, &b).status == "done")
        .await;
    no_old_guide(&end, &b);
    trace.open(
        &h,
        &amendment,
        EDIT,
        "shenzhen.html",
        &HTML.replace("吃海鲜。", "吃海鲜粥。"),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reported_gap_returns_to_same_task_once_before_publication() {
    review_gap(ReviewGap::Reported).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn still_incomplete_after_two_corrections_is_not_done() {
    review_gap(ReviewGap::Persistent).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unresolved_file_is_private_until_the_same_work_resubmits_it() {
    let (_dir, root, trace) = Trace::new("unresolved-file-");
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let answer = if input.starts_with("<task_events>") {
            let event: Value = serde_json::from_str(
                input
                    .trim_start_matches("<task_events>")
                    .trim_end_matches("</task_events>")
                    .trim(),
            )
            .unwrap();
            if event["corrections"] == 0 {
                assert_eq!(event["document"]["selected"], false);
                assert!(event["evidence"]["output"].is_null());
                assert_eq!(event["files"], json!([]));
                assert!(!input.contains("unique-private-detail"));
                assert_eq!(event["can_return"], true);
                Content::tool_call(
                    "correct",
                    "chat_send",
                    json!({"chatId":event["task"],"text":"核对原稿并重新选择本轮的文件。"}),
                )
            } else {
                assert_eq!(
                    event["evidence"]["output"]["content"],
                    "unique-private-detail"
                );
                report_response(ctx, &input, last)
            }
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            if last.is_none() {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"memo","brief":"整理备忘录"}),
                )
            } else {
                Content::text("assigned")
            }
        } else if input.contains("重新选择本轮") {
            let data = serde_json::to_string(&ctx.messages).unwrap();
            assert!(
                data.contains("unselected_copies")
                    && data.contains("unique-private-detail")
            );
            make_file(last, "notes.md", "unique-private-detail")
        } else if last == Some("execute_action") {
            Content::text("[memo](/api/assets/other)")
        } else {
            make_file(last, "notes.md", "unique-private-detail")
        };
        respond(model, answer, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    let source = trace.submit(&h, "整理备忘录");
    let final_view = trace
        .wait(&h, "same work delivered", |s| {
            s.tasks.iter().any(|t| t.status == "done")
        })
        .await;
    assert_eq!(final_view.tasks.len(), 1);
    let task = &final_view.tasks[0];
    assert_eq!(task.source, source);
    assert_eq!(
        (task.revision, task.received, task.feedback.len()),
        (2, 2, 1)
    );
    let files = final_view
        .messages
        .iter()
        .flat_map(|m| &m.assets)
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].revision, 2);
    assert_eq!(files[0].task, task.id);
    assert_eq!(
        files[0].sha256,
        format!("{:x}", Sha256::digest(b"unique-private-detail"))
    );
}

#[derive(Clone, Copy)]
enum ReviewGap {
    Reported,
    Persistent,
    Sealed,
    Unreported,
    Internal,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn internal_draft_cannot_be_approved_before_return() {
    review_gap(ReviewGap::Internal).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_can_find_a_gap_in_the_actual_copy_despite_a_success_report() {
    review_gap(ReviewGap::Unreported).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_discrepancy_in_the_sealed_text_goes_back_to_the_same_task() {
    review_gap(ReviewGap::Sealed).await;
}

fn inspect_edited_copy(ctx: &Context) -> Content {
    const BODY: &str =
        "<p>共三天</p><p>第一天：南山。</p><p>第二天：盐田。</p>";
    match last_tool(ctx) {
        None => make_file(None, "shenzhen.html", &BODY.replace("三天", "两天")),
        Some(tool) => match tool.tool_name.as_str() {
            "write" => Content::tool_call(
                "count",
                "edit",
                json!({"edits":[{
                    "old_string":"共两天","new_string":"共三天"
                }]}),
            ),
            "edit" => make_file(Some("write"), "shenzhen.html", BODY),
            "execute_action" => {
                assert!(ctx.tools.iter().any(|t| t.name == "edit"));
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .unwrap();
                if receipt["data"]["document"] == BODY {
                    Content::text("还缺第三天。")
                } else {
                    Content::text(WORK_REPLY)
                }
            }
            name => panic!("unexpected inspection step {name}"),
        },
    }
}

async fn review_gap(scenario: ReviewGap) {
    let exhaust = matches!(scenario, ReviewGap::Persistent);
    const GAP: &str = "还缺第三天。";
    let (_dir, root, trace) =
        Trace::new(if exhaust { "incomplete-" } else { "send-back-" });
    let log = trace.clone();
    let first_review = Arc::new(Pause::default());
    let probe = first_review.clone();
    let decisions = Arc::new(std::sync::Mutex::new(Vec::new()));
    let available = decisions.clone();
    let work_inputs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = work_inputs.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        if exhaust
            && opts
                .session_id
                .as_deref()
                .is_some_and(|id| id.starts_with("work/"))
            && last_tool(ctx).is_none()
        {
            captured.lock().unwrap().push((
                prompt(ctx),
                ctx.system_prompt.clone().unwrap_or_default(),
            ));
        }
        log.record(json!({"model_request":ctx}));
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let input = prompt(ctx);
        let incomplete_copy =
            matches!(scenario, ReviewGap::Unreported | ReviewGap::Internal)
                && input.starts_with("<task_events>")
                && {
                    let event: Value = serde_json::from_str(
                        input
                            .trim_start_matches("<task_events>")
                            .trim_end_matches("</task_events>")
                            .trim(),
                    )
                    .unwrap();
                    assert_eq!(event["answer"], WORK_REPLY);
                    let instructions = ctx.system_prompt.as_deref().unwrap();
                    assert!(!instructions.contains("reply_in_chat"));
                    assert!(instructions.contains("can_return"));
                    if matches!(scenario, ReviewGap::Internal) {
                        let held = event["corrections"] == 0;
                        assert_eq!(event["private_first_pass"], held);
                        assert_eq!(
                            ctx.tools.iter().any(|t| t.name == "say"),
                            !held
                        );
                        assert!(
                            ctx.tools.iter().any(|t| t.name == "chat_send")
                        );
                    }
                    let doc = &event["evidence"];
                    assert_eq!(
                        doc["output"]["sha256"],
                        event["files"][0]["sha256"]
                    );
                    if event["corrections"] == 0 {
                        assert_eq!(
                            event["document"]["review"],
                            if matches!(scenario, ReviewGap::Internal) {
                                "private_draft"
                            } else {
                                "initial"
                            }
                        );
                        assert!(doc["last_return"].is_null());
                        assert_eq!(
                            doc["output"]["content"],
                            "<p>只有前两天</p>"
                        );
                        true
                    } else {
                        assert_eq!(
                            doc["editing_base"]["content"],
                            "<p>只有前两天</p>"
                        );
                        let note = &doc["last_return"];
                        assert_eq!(note["from"], "reviewer");
                        assert_eq!(note["to"], "author");
                        assert_eq!(note["text"], "请补齐第三天。");
                        assert_eq!(event["document"]["review"], "revision");
                        assert_eq!(event["can_return"], true);
                        assert!(ctx.tools.iter().any(|t| t.name == "say"));
                        assert_eq!(doc["output"]["content"], HTML);
                        false
                    }
                };
        let content = if incomplete_copy
            || (input.starts_with("<task_events>")
                && input.contains(GAP)
                && !input.contains(WORK_REPLY))
        {
            let event: Value = serde_json::from_str(
                input
                    .trim_start_matches("<task_events>")
                    .trim_end_matches("</task_events>")
                    .trim(),
            )
            .unwrap();
            if last.is_none() {
                available.lock().unwrap().push((
                    ctx.tools.iter().any(|t| t.name == "say"),
                    ctx.tools.iter().any(|t| t.name == "chat_send"),
                ));
            }
            match last {
                None if event["corrections"] == 2 => Content::tool_call(
                    "partial",
                    "say",
                    json!({"text":"每日行程","gap":"missing","complete":false}),
                ),
                Some("say") if event["corrections"] == 2 => {
                    Content::text("已说明缺项。")
                }
                None => Content::tool_call(
                    "repair",
                    "chat_send",
                    json!({"chatId":event["task"],"text":"请补齐第三天。"}),
                ),
                Some("chat_send") => Content::text("已送回。"),
                _ => panic!("unexpected correction tool"),
            }
        } else if input.starts_with("<task_events>") {
            report_response(ctx, &input, last)
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => {
                    Content::tool_call(
                        "start",
                        "chat_start",
                        if matches!(scenario, ReviewGap::Internal) {
                            assert!(ctx.tools.iter().find(|t|t.name=="chat_start").unwrap()
                            .parameters.as_value()["properties"]["private_first_pass"].is_object());
                            json!({"title":"深圳攻略","brief":TRAVEL,"private_first_pass":true})
                        } else {
                            json!({"title":"深圳攻略","brief":TRAVEL})
                        },
                    )
                }
                Some("chat_start") => Content::text("assigned"),
                _ => panic!("unexpected main tool"),
            }
        } else if !exhaust && input.contains("请补齐第三天。") {
            make_file(last, "shenzhen.html", HTML)
        } else if matches!(scenario, ReviewGap::Sealed) {
            inspect_edited_copy(ctx)
        } else if matches!(
            scenario,
            ReviewGap::Unreported | ReviewGap::Internal
        ) {
            make_file(last, "shenzhen.html", "<p>只有前两天</p>")
        } else {
            match last {
                Some("execute_action") => Content::text(GAP),
                _ => make_file(last, "shenzhen.html", "<p>只有前两天</p>"),
            }
        };
        let gate = (!exhaust
            && matches!(&content,Content::ToolCall(c) if c.name=="chat_send"))
        .then(|| probe.enter());
        respond(model, content, log.clone(), gate, opts.signal.clone())
    });
    let h = open(&root, stream);
    if exhaust {
        h.register_personal_memory(OWNER.to_owned(), Arc::new(|| true))
            .unwrap();
    }
    let id = trace.submit(&h, TRAVEL);
    if !exhaust {
        let pending = trace
            .wait(&h, "first review before correction", |s| {
                assert!(
                    s.messages.iter().all(|m| m.assets.is_empty()),
                    "released a contradictory draft"
                );
                first_review.entered()
            })
            .await;
        let [original] = pending.tasks.as_slice() else {
            panic!("expected one pending task")
        };
        assert_eq!(original.source, id);
        assert_eq!(original.status, "pending_report");
        let expected = if matches!(
            scenario,
            ReviewGap::Unreported | ReviewGap::Internal
        ) {
            WORK_REPLY
        } else {
            GAP
        };
        assert_eq!(original.report.as_deref(), Some(expected));
        assert_eq!(original.staged.len(), 1);
        assert!(h.open_asset(&id, &original.staged[0].id).is_err());
        first_review.release.notify_one();
    }
    if exhaust {
        let round1 = trace
            .wait(&h, "first correction sent back", |s| {
                s.tasks
                    .first()
                    .is_some_and(|t| t.revision >= 2 && !t.feedback.is_empty())
            })
            .await;
        assert!(round1.messages.iter().all(|m| m.assets.is_empty()));
        let round2 = trace
            .wait(&h, "second correction sent back", |s| {
                s.tasks
                    .first()
                    .is_some_and(|t| t.revision >= 3 && t.feedback.len() >= 2)
            })
            .await;
        assert!(round2.messages.iter().all(|m| m.assets.is_empty()));
        let end = trace
            .wait(&h, "bounded corrections", |s| has_reply(s, &id, "还有要求未满足（“每日行程”），尚未交付。本次没有发起返工。"))
            .await;
        let [task] = end.tasks.as_slice() else {
            panic!("one task")
        };
        assert_eq!(task.source, id);
        assert_eq!(task.status, "incomplete");
        assert_eq!(
            decisions.lock().unwrap().as_slice(),
            &[(true, true), (true, true), (true, false)]
        );
        assert_eq!(
            (
                task.received,
                task.revision,
                task.requests.len(),
                task.feedback.len()
            ),
            (3, 3, 1, 2)
        );
        assert!(end.messages.iter().all(|m| m.assets.is_empty()));
        assert_eq!(task.staged.len(), 1);
        assert!(h.open_asset(&id, &task.staged[0].id).is_err());
        let inputs = work_inputs.lock().unwrap();
        assert_eq!(inputs.len(), 3);
        for (round, (input, system)) in inputs.iter().enumerate() {
            assert!(
                !input.contains("Updated request:"),
                "only one user request at round {round}"
            );
            assert!(!input.contains("memory/MEMORY.md"));
            assert!(system.contains("memory/chats/main.md"));
            assert!(!system.contains("请补齐第三天。"));
            if round == 0 {
                assert_eq!(input, TRAVEL);
            } else {
                let (brief, feedback) = input
                    .rsplit_once("\n\nConcierge review (JSON):\n")
                    .unwrap();
                assert_eq!(brief, TRAVEL);
                assert_eq!(
                    serde_json::from_str::<Vec<String>>(feedback).unwrap(),
                    task.feedback[..round]
                );
            }
        }
        return;
    }
    let end = trace
        .wait(&h, "corrected delivery", |s| {
            s.tasks.iter().any(|t| t.status == "done")
        })
        .await;
    let [task] = end.tasks.as_slice() else {
        panic!("expected one task")
    };
    assert_eq!(
        (task.revision, task.received, task.feedback.len()),
        (2, 2, 1)
    );
    assert_eq!(task.requests.len(), 1);
    assert_eq!(task.requests[0].brief, TRAVEL);
    assert_eq!(task.feedback[0], "请补齐第三天。");
    assert_eq!(task.source, id);
    let copies: Vec<_> = end
        .messages
        .iter()
        .filter(|m| m.reply_to.as_ref() == Some(&id))
        .flat_map(|m| &m.assets)
        .collect();
    let [asset] = copies.as_slice() else {
        panic!("exactly one public copy")
    };
    assert_eq!(asset.name, "shenzhen.html");
    assert_eq!(asset.task, task.id);
    assert_eq!(asset.revision, 2);
    assert_eq!(
        asset.sha256,
        format!("{:x}", Sha256::digest(HTML.as_bytes()))
    );
    let bytes = h.open_asset(&id, &asset.id).unwrap();
    let reply = end
        .messages
        .iter()
        .find(|m| m.assets.iter().any(|a| a.id == asset.id))
        .unwrap();
    trace.record(json!({"opened":asset.id,"parent":id,"reply":reply.id,
            "bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(&bytes)),"task":task.id,"revision":task.revision,
            "body":std::str::from_utf8(&bytes).unwrap()}));
    assert_eq!(bytes, HTML.as_bytes());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn report_in_flight_does_not_lock_chat_or_publish_after_stop() {
    let (_dir, root, trace) = Trace::new("late-stop-");
    let pair = Arc::new(Pair {
        intervention: Some(STOP),
        ..Pair::default()
    });
    let base = pair_stream(trace.clone(), pair.clone(), 0);
    let barrier = Arc::new(Pause::default());
    let held = barrier.clone();
    let log = trace.clone();
    let receipt = Arc::new(std::sync::OnceLock::new());
    let returned = Arc::clone(&receipt);
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx);
        if input.starts_with("<task_events>") && input.contains("shenzhen.html")
        {
            assert!(
                last.is_none(),
                "no model request after queuing the decision"
            );
            let event: Value =
                serde_json::from_str(input.lines().nth(1).unwrap()).unwrap();
            returned
                .set((event, opts.signal.clone()))
                .expect("one B review");
            log.record(json!({"model_request":ctx}));
            return respond(
                model,
                report_response(ctx, &input, None),
                log.clone(),
                Some(held.enter()),
                opts.signal.clone(),
            );
        }
        if input == STOP
            && let Some(tool) = last
            && tool.tool_name == "chat_list"
        {
            log.record(json!({"model_request":ctx}));
            let rows: Vec<Value> =
                serde_json::from_str(&Content::text_only(&tool.content, ""))
                    .unwrap();
            let task = rows.iter().find(|t| t["title"] == "深圳攻略").unwrap();
            assert_eq!(task["status"], "pending_report");
            return respond(
                model,
                Content::tool_call(
                    "stop",
                    "chat_stop",
                    json!({"chatId":task["id"]}),
                ),
                log.clone(),
                None,
                opts.signal.clone(),
            );
        }
        base(model, ctx, opts)
    });
    let h = open(&root, stream);
    let ([a, b], _) = start_pair(&trace, &h, &pair, 0).await;
    pair.work[1].release.notify_one();
    trace
        .wait(&h, "pending report", |_| barrier.entered())
        .await;
    let b_review_started = Instant::now();
    let turn = trace.submit(&h, STOP);
    pair.work[0].release.notify_one();
    let before = tokio::time::timeout(
        Duration::from_secs(4),
        trace.wait(&h, "stop reply and independent work ready", |s| {
            has_reply(s, &turn, STOP_ACK)
                && by_source(s, &b).status == "stopped"
                && by_source(s, &a).status == "pending_report"
                && by_source(s, &a).staged.len() == 1
        }),
    )
    .await;
    barrier.release.notify_one();
    let before = before.expect("report stalled the main chat");
    assert!(
        before.messages.iter().all(|m| m.assets.is_empty()),
        "no file may publish while the first review batch is still in flight"
    );
    trace
        .wait(&h, "late report released", |_| {
            barrier.accepted.lock().unwrap().is_some()
                && receipt
                    .get()
                    .is_some_and(|(_, signal)| signal.is_cancelled())
        })
        .await;
    assert_eq!(*barrier.accepted.lock().unwrap(), Some(true));
    let (returned, _) = receipt.get().unwrap();
    let snapshot = h.snapshot().unwrap();
    let guide = by_source(&snapshot, &b);
    assert_eq!(returned["task"], guide.id);
    assert_eq!(returned["files"], json!(guide.staged));
    let q = trace.submit(&h, QUESTION);
    let after_stop = trace
        .wait(&h, "normal answer", |s| {
            has_reply(s, &q, SHORT)
                && s.messages.iter().any(|m| m.id == q && m.status == "done")
        })
        .await;
    assert!(
        after_stop
            .messages
            .iter()
            .all(|m| m.reply_to.as_ref() != Some(&b) || m.assets.is_empty()),
        "stale file published"
    );
    assert_eq!(by_source(&after_stop, &b).status, "stopped");
    let next_window = Duration::from_secs(15)
        .saturating_sub(b_review_started.elapsed())
        .max(Duration::from_secs(4));
    let end = tokio::time::timeout(
        next_window,
        trace.wait(&h, "independent delivery in next batch window", |s| {
            by_source(s, &a).status == "done"
        }),
    )
    .await
    .expect("independent task missed the first available batch window");
    assert!(
        end.messages
            .iter()
            .all(|m| m.reply_to.as_ref() != Some(&b) || m.assets.is_empty()),
        "stale file published"
    );
    assert_eq!(by_source(&end, &b).status, "stopped");
    assert_eq!(
        end.messages.iter().map(|m| m.assets.len()).sum::<usize>(),
        1
    );
    assert_eq!(
        end.messages.iter().filter(|m| m.origin == "report").count(),
        1
    );
    assert!(h.open_asset(&b, &guide.staged[0].id).is_err());
    trace.open(&h, &a, RESEARCH, "fts5.md", MD);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_guide_keeps_amendment_until_explicit_resume() {
    const RESUME: &str = "现在只恢复深圳攻略，按最新要求完成。";
    const SAVED: &str = "改动已记录，深圳攻略仍在暂停。";
    const RESUMING: &str = "已安排深圳攻略按最新要求继续。";
    let (_dir, root, trace) = Trace::new("paused-edit-");
    let pair = Arc::new(Pair {
        intervention: Some(EDIT),
        ..Pair::default()
    });
    let base = pair_stream(trace.clone(), pair.clone(), 0);
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        if !matches!(input.as_str(), EDIT | RESUME) {
            return base(model, ctx, opts);
        }
        log.record(json!({"model_request":ctx}));
        let last = last_tool(ctx);
        let content = match last.map(|tool| tool.tool_name.as_str()) {
            None => Content::tool_call(
                "list",
                "chat_list",
                json!({"includeEnded": true}),
            ),
            Some("chat_list") => {
                let rows: Vec<Value> = serde_json::from_str(
                    &Content::text_only(&last.unwrap().content, ""),
                )
                .unwrap();
                assert_eq!(rows.len(), 2);
                let mut guides =
                    rows.iter().filter(|t| t["title"] == "深圳攻略");
                let guide = guides.next().expect("listed guide");
                assert!(guides.next().is_none());
                assert_eq!(guide["status"], "stopped");
                assert_eq!(guide["received"], 1);
                if input == EDIT {
                    assert_eq!(guide["revision"], 1);
                    Content::tool_call(
                        "edit",
                        "chat_send",
                        json!({"chatId":guide["id"],"text":input}),
                    )
                } else {
                    assert_eq!(guide["revision"], 2);
                    Content::tool_call(
                        "resume",
                        "chat_resume",
                        json!({"task":guide["id"]}),
                    )
                }
            }
            Some(action @ ("chat_send" | "chat_resume")) => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &last.unwrap().content,
                    "",
                ))
                .unwrap();
                let (expected, status, reply) = if input == EDIT {
                    ("chat_send", "stopped", SAVED)
                } else {
                    ("chat_resume", "queued", RESUMING)
                };
                assert_eq!(action, expected);
                assert_eq!(receipt["status"], status);
                assert_eq!(receipt["revision"], 2);
                assert_eq!(receipt["received"], 1);
                Content::tool_call("confirm", "say", json!({"text":reply}))
            }
            Some("say") => Content::text("已答复。"),
            _ => panic!("unexpected amendment or resume tool"),
        };
        respond(model, content, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    let ([a, b], ids) = start_pair(&trace, &h, &pair, 0).await;
    let stop = trace.submit(&h, STOP);
    let stopped = trace
        .wait(&h, "guide stopped", |s| has_reply(s, &stop, STOP_ACK))
        .await;
    assert_eq!(by_source(&stopped, &b).status, "stopped");
    assert_eq!(by_source(&stopped, &a).status, "running");
    pair.work[1].release.notify_one();
    let edit = trace.submit(&h, EDIT);
    let check_pause = |s: &Snapshot| {
        let guide = by_source(s, &b);
        assert_eq!(guide.id, ids[1].0);
        assert_eq!(guide.status, "stopped");
        assert_eq!(guide.received, 1);
        assert!(guide.staged.is_empty() && guide.report.is_none());
        assert!(!pair.revised.entered());
        assert!(s.messages.iter().all(|m| m.assets.is_empty() || m.reply_to.as_ref()==Some(&a)));
    };
    let saved = trace
        .wait(&h, "edit recorded without resuming", |s| {
            check_pause(s);
            has_reply(s, &edit, SAVED)
                && pair.work[1].accepted.lock().unwrap().is_some()
        })
        .await;
    assert_eq!(*pair.work[1].accepted.lock().unwrap(), Some(false));
    let guide = by_source(&saved, &b);
    assert_eq!((guide.revision, guide.requests.len()), (2, 2));
    assert_eq!(guide.requests[1].parent, edit);
    assert_eq!(guide.requests[1].brief, EDIT);
    pair.work[0].release.notify_one();
    let delivered = trace
        .wait(&h, "research delivered during pause", |s| {
            check_pause(s);
            by_source(s, &a).status == "done"
        })
        .await;
    assert_eq!(by_source(&delivered, &a).id, ids[0].0);
    let md = trace.open(&h, &a, RESEARCH, "fts5.md", MD);
    let resume = trace.submit(&h, RESUME);
    let resumed = trace
        .wait(&h, "updated request received after resume", |s| {
            pair.revised.entered() && has_reply(s, &resume, RESUMING)
        })
        .await;
    let guide = by_source(&resumed, &b);
    assert_eq!(guide.id, ids[1].0);
    assert_eq!(guide.status, "running");
    assert_eq!(
        (guide.revision, guide.received, guide.requests.len()),
        (2, 2, 2)
    );
    pair.revised.release.notify_one();
    let end = trace
        .wait(&h, "amended guide delivered", |s| {
            no_old_guide(s, &b);
            by_source(s, &b).status == "done"
        })
        .await;
    assert_eq!(
        end.messages.iter().map(|m| m.assets.len()).sum::<usize>(),
        2
    );
    let html = trace.open(
        &h,
        &edit,
        EDIT,
        "shenzhen.html",
        &HTML.replace("吃海鲜。", "吃海鲜粥。"),
    );
    assert!(
        h.open_asset(&b, &html).is_err()
            && h.open_asset(&resume, &html).is_err()
    );
    assert_eq!(trace.open(&h, &a, RESEARCH, "fts5.md", MD), md);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_title_ambiguous_change_only_clarifies_and_both_originals_arrive()
{
    const SHARED: &str = "资料整理";
    const AMBIGUOUS: &str = "帮我把资料整理那份再精简些。";
    const CLARIFY: &str = "两份都叫资料整理，你想精简 FTS5 调研还是深圳攻略？";
    let (_dir, root, trace) = Trace::new("same-title-");
    let pair = Arc::new(Pair::default());
    let base = pair_stream(trace.clone(), pair.clone(), 0);
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        if !ctx.tools.iter().any(|tool| tool.name == "chat_start") {
            return base(model, ctx, opts);
        }
        let input = prompt(ctx);
        let content = match (input.as_str(), last_tool(ctx)) {
            (RESEARCH | TRAVEL, None) => Content::tool_call(
                "start",
                "chat_start",
                json!({"title":SHARED,"brief":input}),
            ),
            (AMBIGUOUS, None) => {
                Content::tool_call("list", "chat_list", json!({}))
            }
            (AMBIGUOUS, Some(tool)) if tool.tool_name == "chat_list" => {
                let rows: Vec<Value> = serde_json::from_str(
                    &Content::text_only(&tool.content, ""),
                )
                .unwrap();
                assert_eq!(rows.len(), 2);
                assert!(
                    rows.iter()
                        .all(|t| t["title"] == SHARED
                            && t["status"] == "running")
                );
                assert_ne!(rows[0]["id"], rows[1]["id"]);
                assert_ne!(rows[0]["source"], rows[1]["source"]);
                Content::tool_call("clarify", "say", json!({"text":CLARIFY}))
            }
            _ => return base(model, ctx, opts),
        };
        log.record(json!({"model_request":ctx}));
        respond(model, content, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    let sources = [trace.submit(&h, RESEARCH), trace.submit(&h, TRAVEL)];
    let active = trace
        .wait(&h, "same title independent tasks", |s| {
            pair.work.iter().all(|p| p.entered())
                && sources
                    .iter()
                    .enumerate()
                    .all(|(i, id)| has_reply(s, id, DOCUMENTS[i].ack))
        })
        .await;
    let original = [0, 1].map(|i| {
        let task = by_source(&active, &sources[i]);
        assert_eq!(task.title, SHARED);
        assert_eq!(task.status, "running");
        assert_eq!(task.requests[0].brief, DOCUMENTS[i].request);
        task.id.clone()
    });
    assert_ne!(original[0], original[1]);
    let question = trace.submit(&h, AMBIGUOUS);
    let clarified = trace
        .wait(&h, "clarification without changing either task", |s| {
            has_reply(s, &question, CLARIFY)
                && s.messages
                    .iter()
                    .any(|m| m.id == question && m.status == "done")
        })
        .await;
    assert_eq!(json!(active.tasks), json!(clarified.tasks));
    assert!(clarified.messages.iter().all(|m| m.assets.is_empty()));
    for i in [1, 0] {
        pair.work[i].release.notify_one();
        let end = trace
            .wait(&h, "original document despite ambiguity", |s| {
                by_source(s, &sources[i]).status == "done"
            })
            .await;
        assert_eq!(by_source(&end, &sources[i]).id, original[i]);
        if i == 1 {
            assert_eq!(by_source(&end, &sources[0]).status, "running");
        }
        let doc = DOCUMENTS[i];
        let asset =
            trace.open(&h, &sources[i], doc.request, doc.name, doc.content);
        assert!(h.open_asset(&sources[1 - i], &asset).is_err());
        assert!(h.open_asset(&question, &asset).is_err());
    }
    let end = h.snapshot().unwrap();
    assert_eq!(
        end.messages.iter().map(|m| m.assets.len()).sum::<usize>(),
        2
    );
    assert_eq!(
        end.messages
            .iter()
            .filter(|m| m.reply_to.as_ref() == Some(&question))
            .count(),
        1
    );
}

// Replays the unanswered-question and premature-show failures together.
// Only the model stream is scripted. No extra input releases the final files.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_live_documents_recover_missing_file_and_report_only_the_revision()
{
    joint_delivery(true, false, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unanswered_question_is_carried_into_the_review_without_stopping_either_document()
 {
    joint_delivery(false, false, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revision_reads_before_writing_its_own_document() {
    joint_delivery(true, true, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn late_edit_keeps_a_detail_only_present_in_the_actual_private_copy() {
    let unique = uuid::Uuid::now_v7();
    joint_delivery(
        true,
        false,
        Some(
            HTML.replace("喝早茶", &format!("喝早茶，预约号 {unique}"))
                .replace("</body>", "<footer>第三天吃海鲜。</footer></body>"),
        ),
    )
    .await;
}

async fn joint_delivery(
    answered: bool,
    read_first: bool,
    draft: Option<String>,
) {
    let (_dir, root, trace) = Trace::new(match (answered, read_first) {
        _ if draft.is_some() => "private-reference-",
        (_, true) => "missing-read-",
        (true, _) => "joint-",
        (false, _) => "carried-",
    });
    let pair = Arc::new(Pair {
        intervention: Some(EDIT),
        ..Pair::default()
    });
    let original = draft.clone();
    let draft_gate = pair.work[1].clone();
    let base = pair_stream(trace.clone(), pair.clone(), 0);
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, options| {
        let input = prompt(ctx);
        let last = last_tool(ctx);
        let is_work = ctx.tools.iter().any(|t| t.name == "write")
            || (ctx.tools.is_empty()
                && last.is_some_and(|t| t.tool_name == "execute_action"));
        if !answered
            && input.starts_with("<task_events>")
            && !input.contains(EDIT)
        {
            assert!(
                input.contains("unresolved_inputs") && input.contains(QUESTION)
            );
        }
        if let Some(original) = original.as_deref()
            && is_work
            && input == TRAVEL
            && last.is_none()
        {
            log.record(json!({"model_request":ctx}));
            return respond(
                model,
                make_file(None, "shenzhen.html", original),
                log.clone(),
                Some(draft_gate.enter()),
                options.signal.clone(),
            );
        }
        let answer = if input.starts_with("<reminder>") {
            assert_eq!(ctx.tools.len(), 1);
            assert_eq!(ctx.tools[0].name, "say");
            let Message::User(user) = &ctx.messages[0] else {
                panic!("missing origin")
            };
            let UserContent::Text(origin) = &user.content else {
                panic!("not a text request")
            };
            if last.is_some() {
                Content::text("done")
            } else if origin == QUESTION && !answered {
                Content::text("私下笔记")
            } else if origin == QUESTION {
                Content::tool_call(
                    "public-answer",
                    "say",
                    json!({"text":SHORT}),
                )
            } else {
                assert!(origin.starts_with("<task_events>"));
                Content::tool_call(
                    "public",
                    "say",
                    json!({"text":PUBLIC_REPLY,"complete":true}),
                )
            }
        } else if input == QUESTION && last.is_none() {
            Content::text("私下笔记，不要展示")
        } else if is_work && input.contains(EDIT) {
            let base_text = if original.is_some() {
                let Message::User(data) = &ctx.messages[0] else {
                    panic!("missing private reference")
                };
                let UserContent::Text(data) = &data.content else {
                    panic!("missing draft text")
                };
                let reference: Value = serde_json::from_str(data).unwrap();
                assert_eq!(reference["private_draft"]["name"], "shenzhen.html");
                reference["private_draft"]["content"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            } else {
                HTML.to_owned()
            };
            let show = || {
                Content::tool_call(
                    "show",
                    "execute_action",
                    json!({"action_name":"core:show_file","json_args":{"path":"shenzhen.html"}}),
                )
            };
            match last.map(|r| r.tool_name.as_str()) {
                None => Content::tool_call("list", "list_actions", json!({})),
                Some("list_actions") if read_first => Content::tool_call(
                    "inspect",
                    "read",
                    json!({"name":"shenzhen.html"}),
                ),
                Some("read") if read_first => {
                    let r = last.unwrap();
                    assert!(!r.is_error);
                    let result: Value = serde_json::from_str(
                        &Content::text_only(&r.content, ""),
                    )
                    .unwrap();
                    assert_eq!(result["status"], "error");
                    assert!(
                        result["error"]
                            .as_str()
                            .unwrap()
                            .contains("does not exist")
                    );
                    make_file(
                        None,
                        "shenzhen.html",
                        &base_text.replace("吃海鲜。", "吃海鲜粥。"),
                    )
                }
                Some("list_actions") => Content::tool_call(
                    "search",
                    "search_actions",
                    json!({"query":"show_file"}),
                ),
                Some("search_actions") => Content::tool_call(
                    "schema",
                    "read_action",
                    json!({"action_name":"core:show_file"}),
                ),
                Some("read_action") if original.is_some() => {
                    Content::tool_call(
                        "update",
                        "edit",
                        json!({"edits":[
                            {"old_string":"第三天吃海鲜。","new_string":"第三天吃海鲜粥。"},
                            {"old_string":"盐田吃海鲜。","new_string":"盐田吃海鲜粥。"}
                        ]}),
                    )
                }
                Some("edit") => show(),
                Some("read_action") => show(),
                Some("execute_action") => {
                    let r = last.unwrap();
                    assert!(!r.is_error);
                    let result: Value = serde_json::from_str(
                        &Content::text_only(&r.content, ""),
                    )
                    .unwrap();
                    if result["status"] == "error" {
                        assert!(
                            result["error"]
                                .as_str()
                                .unwrap()
                                .contains("does not exist")
                        );
                        make_file(
                            None,
                            "shenzhen.html",
                            &base_text.replace("吃海鲜。", "吃海鲜粥。"),
                        )
                    } else {
                        assert_eq!(result["status"], "ok");
                        Content::text(WORK_REPLY)
                    }
                }
                Some("write") => Content::tool_call(
                    "show-again",
                    "execute_action",
                    json!({"action_name":"core:show_file","json_args":{"path":"shenzhen.html"}}),
                ),
                _ => panic!("unexpected worker call"),
            }
        } else if input.starts_with("<task_events>")
            && input.contains(EDIT)
            && last.is_none()
        {
            Content::text("准备回报新版")
        } else {
            return base(model, ctx, options);
        };
        log.record(json!({"model_request":ctx}));
        respond(model, answer, log.clone(), None, options.signal.clone())
    });
    let harness = open(&root, stream);
    let ([research, guide], ids) = start_pair(&trace, &harness, &pair, 0).await;
    let question = trace.submit(&harness, QUESTION);
    let progress = trace.submit(&harness, PROGRESS);
    let snapshot = trace
        .wait(&harness, "progress during both tasks", |snapshot| {
            has_reply(snapshot, &progress, UPDATE)
        })
        .await;
    assert_eq!(has_reply(&snapshot, &question, SHORT), answered);
    assert!(snapshot.messages.iter().any(|m| m.id == question
        && m.status == if answered { "done" } else { "interrupted" }));
    assert_eq!(
        snapshot
            .messages
            .iter()
            .filter(|m| m.reply_to.as_ref() == Some(&question))
            .count(),
        usize::from(answered)
    );
    assert_eq!(
        pending_pair(&snapshot, &[research.clone(), guide.clone()]),
        ids
    );
    pair.work[1].release.notify_one();
    trace
        .wait(&harness, "old result is late", |_| pair.old_reply.entered())
        .await;
    let edit = trace.submit(&harness, EDIT);
    trace
        .wait(&harness, "edit accepted", |snapshot| {
            has_reply(snapshot, &edit, EDIT_ACK)
        })
        .await;
    pair.work[0].release.notify_one();
    trace
        .wait(&harness, "first file delivered independently", |snapshot| {
            by_source(snapshot, &research).status == "done"
        })
        .await;
    trace.open(&harness, &research, RESEARCH, "fts5.md", MD);
    pair.old_reply.release.notify_one();
    let end = trace
        .wait(&harness, "both files delivered", |snapshot| {
            by_source(snapshot, &guide).status == "done"
        })
        .await;
    no_old_guide(&end, &guide);
    assert_eq!(by_source(&end, &guide).revision, 2);
    assert_eq!(by_source(&end, &guide).id, ids[1].0);
    assert_eq!(
        end.messages.iter().map(|m| m.assets.len()).sum::<usize>(),
        2
    );
    assert!(!end.messages.iter().any(
        |m| m.text.contains("私下笔记") || m.text.contains("准备回报新版")
    ));
    trace.open(
        &harness,
        &edit,
        EDIT,
        "shenzhen.html",
        &draft
            .as_deref()
            .unwrap_or(HTML)
            .replace("吃海鲜。", "吃海鲜粥。"),
    );
}
