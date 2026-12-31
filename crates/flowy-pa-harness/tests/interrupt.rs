#![cfg(test)]
//! Hold only Pi responses. The real queue decides when a review may publish.
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use flowy_pa_harness::{Asset, Harness, Snapshot};
use rpi_agent::stream_fn;
use rpi_ai::{
    Api, AssistantMessage, AssistantMessageEvent, Content, Context, DoneReason,
    Message, Model, UserContent,
    event_stream::create_assistant_message_event_stream,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

const START: &str = "请写一份星岚读书会通知，2月16日在三楼西厅，给我文本文件。";
const STOP: &str = "先停下星岚通知，别发给我。";
const EDIT: &str = "星岚通知改到3月1日，别发原稿。";
const RESEND: &str = "现在请把星岚通知原稿发给我，不要重写。";
const REVISE: &str = "请把星岚通知改为3月1日再发，地点不变。";
const PAUSE: &str = "再确认一次，暂停星岚通知，等我说继续。";
const NOTE: &str = "星岚通知的日期改为3月1日，地点不变，仍然暂停。";
const CONTINUE: &str = "现在恢复星岚通知，按刚才的新日期发给我。";
const PROGRESS: &str = "读书会通知进度怎么样？";
const ASK: &str = "借书证一般有什么用？";
const ANSWER: &str = "可以用来借阅图书。";
const PRIVATE: &str = "在哪里办借书证？";
const ORIGINAL: &str = "星岚读书会，2月16日，三楼西厅。";
const MISSING_LOCATION: &str = "星岚读书会，2月16日。";
const REVISED: &str = "星岚读书会，3月1日，三楼西厅。";
const NAME: &str = "星岚.txt";
const LIMIT: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Script {
    wrong_source: bool,
    hold_first_question: bool,
    question_ready: Notify,
    continue_question: Notify,
    silent_change: bool,
    ack_before_eof: bool,
    gap_on_first_review: bool,
    unfounded_promise: bool,
    verdict_required: AtomicBool,
    review_gap: bool,
    stale_feedback: bool,
    first_answer_private: bool,
    questions: AtomicUsize,
    reviewing: Notify,
    release_review: [Notify; 2],
    queued: Notify,
    responding: Notify,
    eof: Notify,
    reviews: AtomicUsize,
    writes: AtomicUsize,
}

fn prompt(ctx: &Context) -> String {
    ctx.messages
        .iter()
        .rev()
        .find_map(|m| {
            let Message::User(user) = m else { return None };
            Some(match &user.content {
                UserContent::Text(s) => s.clone(),
                UserContent::Blocks(b) => Content::text_only(b, ""),
            })
        })
        .unwrap()
}

fn open(root: &Path, script: &Arc<Script>) -> Harness {
    let mut model = Model::new(
        "controlled",
        "Controlled",
        Api::Other("local".into()),
        "local",
        "",
    );
    model.context_window = 64_000;
    model.max_tokens = 4096;
    let script = script.clone();
    let stream = stream_fn(move |model, ctx, options| {
        let mut input = prompt(ctx);
        if input.starts_with("<reminder>") {
            assert_eq!(ctx.tools.len(), 1);
            assert_eq!(ctx.tools[0].name, "say");
            assert!(matches!(&ctx.messages[1], Message::Assistant(_)));
            let Message::User(original) = &ctx.messages[0] else {
                panic!("missing original")
            };
            let UserContent::Text(text) = &original.content else {
                panic!("unexpected original")
            };
            input.clone_from(text);
        }
        let (last, raw) = match ctx.messages.last().unwrap() {
            Message::User(_) => ("", String::new()),
            Message::ToolResult(t) => {
                assert!(!t.is_error, "{t:?}");
                (t.tool_name.as_str(), Content::text_only(&t.content, ""))
            }
            Message::Assistant(_) => panic!("unexpected assistant input"),
        };
        let (mut tx, rx) = create_assistant_message_event_stream();
        let gate = Arc::clone(&script);
        if matches!(input.as_str(), STOP | EDIT)
            && !script.silent_change
            && (!script.ack_before_eof || last == "say")
            && (!script.first_answer_private
                || script.questions.fetch_add(1, Ordering::SeqCst) != 0)
        {
            assert_eq!(last, if script.ack_before_eof { "say" } else { "" });
            tokio::spawn(async move {
                gate.responding.notify_one();
                gate.eof.notified().await;
                drop(tx);
            });
            return rx;
        }
        let has = |name: &str| ctx.tools.iter().any(|t| t.name == name);
        let system = ctx.system_prompt.as_deref().unwrap();
        assert!(system.contains("Flowy"));
        if last == "execute_action" {
            assert!(has("read") && has("edit") && has("write"));
            assert!(system.contains("core:show_file"));
            assert!(system.contains("immutable copy"));
            assert!(has("progress_report") && !has("say"));
        } else if has("write") {
            assert!(system.contains("core:show_file"));
            for name in [
                "list_actions",
                "read_action",
                "search_actions",
                "execute_action",
            ] {
                assert!(has(name), "missing {name}");
            }
            assert!(!has("say"));
            let action = ctx
                .tools
                .iter()
                .find(|t| t.name == "execute_action")
                .unwrap();
            let schema = serde_json::to_value(&action.parameters).unwrap();
            assert_eq!(schema["required"], json!(["action_name", "json_args"]));
            assert_eq!(
                schema["properties"]["action_name"]["enum"],
                json!(["core:show_file"])
            );
            let arguments = &schema["properties"]["json_args"];
            assert_eq!(arguments["type"], "object");
            assert_eq!(arguments["additionalProperties"], true);
            assert_eq!(schema["additionalProperties"], false);
        } else {
            assert!(system.contains(
                "Only what you send with `say` reaches the guardian"
            ));
            assert!(system.contains("only the word `done`"));
            assert!(ctx.tools.iter().any(|t| t.name == "say"
                && t.description.contains("only way the guardian hears you")));
        }
        let call = |name: &str, args| Content::tool_call(name, name, args);
        let mut hold = None;
        let reply = match last {
            "" if has("write") => {
                assert!(input.contains(START));
                script.writes.fetch_add(1, Ordering::SeqCst);
                let body = if script.gap_on_first_review {
                    MISSING_LOCATION
                } else if input.contains(REVISE) || input.contains(NOTE) {
                    REVISED
                } else {
                    ORIGINAL
                };
                call("write", json!({"name":NAME,"content":body}))
            }
            "write" => call(
                "execute_action",
                json!({"action_name":"core:show_file","json_args":{"path":NAME}}),
            ),
            "execute_action" => Content::text("已写好。"),
            "" if input.starts_with("<task_events>") => {
                let attempt = script.reviews.fetch_add(1, Ordering::SeqCst);
                if attempt == 1 && script.stale_feedback {
                    assert!(
                        system.find(STOP).unwrap()
                            < system.find(RESEND).unwrap()
                    );
                }
                if attempt == 0 || (attempt == 1 && script.stale_feedback) {
                    hold = Some(attempt);
                }
                if script.gap_on_first_review {
                    let say =
                        ctx.tools.iter().find(|t| t.name == "say").unwrap();
                    let schema = serde_json::to_value(&say.parameters).unwrap();
                    script.verdict_required.store(
                        schema["properties"]["complete"]["type"] == "boolean"
                            && schema["required"].as_array().is_some_and(
                                |keys| keys.iter().any(|key| key == "complete"),
                            ),
                        Ordering::SeqCst,
                    );
                }
                if script.unfounded_promise {
                    call(
                        "say",
                        json!({"text":"已让作者返工，稍后送达。","complete":false}),
                    )
                } else if script.review_gap && attempt == 0 {
                    Content::text("还缺地点。")
                } else if script.review_gap || script.gap_on_first_review {
                    call(
                        "say",
                        json!({"text":"三楼西厅","complete":false,"gap":"missing","language":"zh"}),
                    )
                } else if attempt == 0 && script.stale_feedback {
                    let event: Value = serde_json::from_str(
                        input
                            .trim_start_matches("<task_events>")
                            .trim_end_matches("</task_events>"),
                    )
                    .unwrap();
                    call(
                        "chat_send",
                        json!({"chatId":event["task"],"text":"请补充地点。"}),
                    )
                } else {
                    call("say", json!({"text":"请查看通知。","complete":true}))
                }
            }
            "say" | "chat_send" if input.starts_with("<task_events>") => {
                panic!("a submitted decision must end the review")
            }
            "" if input == START => {
                call("chat_start", json!({"title":"星岚","brief":input}))
            }
            "" if input == ASK
                && script.first_answer_private
                && script.questions.fetch_add(1, Ordering::SeqCst) == 0 =>
            {
                Content::text("私有草稿，不应显示")
            }
            "" if input == ASK => {
                call("say", json!({"text":ANSWER,"kind":"answer"}))
            }
            "" if input == PRIVATE => {
                script.questions.fetch_add(1, Ordering::SeqCst);
                Content::text("可以去图书馆服务台。")
            }
            "" if matches!(input.as_str(), STOP | EDIT)
                && script.ack_before_eof =>
            {
                call("say", json!({"text":"收到"}))
            }
            "" if matches!(input.as_str(), STOP | EDIT) => {
                Content::text("我需要先查看这份通知。")
            }
            "" if matches!(
                input.as_str(),
                RESEND | REVISE | PAUSE | PROGRESS
            ) =>
            {
                call("chat_list", json!({}))
            }
            "" if matches!(input.as_str(), NOTE | CONTINUE) => {
                call("chat_list", json!({"includeEnded":true}))
            }
            "chat_list" => {
                let tasks: Vec<Value> = serde_json::from_str(&raw).unwrap();
                assert_eq!(tasks.len(), 1);
                let id = if script.wrong_source && input == REVISE {
                    &tasks[0]["source"]
                } else {
                    &tasks[0]["id"]
                };
                match input.as_str() {
                    PROGRESS => {
                        call("say", json!({"text":"正在核对读书会通知。"}))
                    }
                    RESEND | CONTINUE => {
                        call("chat_resume", json!({"task":id}))
                    }
                    PAUSE => call("chat_stop", json!({"chatId":id})),
                    REVISE | NOTE => {
                        call("chat_send", json!({"chatId":id,"text":input}))
                    }
                    _ => panic!("unexpected request in controlled exchange"),
                }
            }
            "chat_send"
                if script.wrong_source && raw.contains("unknown_task") =>
            {
                let value: Value = serde_json::from_str(&raw).unwrap();
                assert_eq!(value["applied"], false);
                assert_eq!(value["tasks"][0]["revision"], 1);
                call(
                    "chat_send",
                    json!({"chatId":value["tasks"][0]["id"],"text":input}),
                )
            }
            "chat_start" | "chat_resume" | "chat_send" | "chat_stop"
            | "say" => Content::text("已处理。"),
            _ => panic!("unexpected {input} after {last}"),
        };
        let reason = if matches!(reply, Content::ToolCall(_)) {
            DoneReason::ToolUse
        } else {
            DoneReason::Stop
        };
        let mut message = AssistantMessage::empty(
            model.api.clone(),
            model.provider.clone(),
            model.id.clone(),
            0,
        );
        message.stop_reason = reason.into();
        let verdict = (input.starts_with("<task_events>")
            && matches!(&reply, Content::ToolCall(tool) if matches!(tool.name.as_str(), "say" | "chat_send")))
            .then(|| options.signal.clone());
        message.content.push(reply);
        let delay = input == ASK
            && last.is_empty()
            && script.hold_first_question
            && script.questions.fetch_add(1, Ordering::SeqCst) == 0;
        tokio::spawn(async move {
            if delay {
                gate.question_ready.notify_one();
                gate.continue_question.notified().await;
            }
            if let Some(attempt) = hold {
                gate.reviewing.notify_one();
                gate.release_review[attempt].notified().await;
            }
            let accepted = tx
                .push(AssistantMessageEvent::Done { reason, message })
                .await;
            drop(tx);
            if let Some(signal) = verdict {
                assert!(accepted, "the review must receive this decision");
                // Pi drops this turn after processing its tool batch. The next
                // main input is the FIFO barrier proving the decision took effect.
                signal.cancelled().await;
                gate.queued.notify_one();
            }
        });
        rx
    });
    Harness::open(root, "interrupt", model, stream).unwrap()
}

async fn reached(gate: &Notify) {
    tokio::time::timeout(LIMIT, gate.notified())
        .await
        .expect("missing Pi step");
}

async fn settled(h: &Harness, id: &str) -> Snapshot {
    tokio::time::timeout(LIMIT, async {
        loop {
            let s = h.snapshot().unwrap();
            let input = s.messages.iter().find(|m| m.id == id).unwrap();
            if !matches!(input.status.as_str(), "queued" | "running") {
                eprintln!("settled: {}", json!(s));
                return s;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

fn isolated() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("interrupt-");
    let dir = if let Some(path) = std::env::var_os("FLOWY_PA_EVIDENCE") {
        flowy_platform::fs::create_dir_all(&path).unwrap();
        builder.disable_cleanup(true).tempdir_in(path)
    } else {
        builder.tempdir()
    }
    .unwrap();
    eprintln!("Interrupt evidence: {}", dir.path().display());
    dir
}

async fn question(h: &Harness) -> Snapshot {
    let id = h.submit(ASK).unwrap();
    let s = settled(h, &id).await;
    assert!(s.messages.iter().any(|m| m.id == id && m.status == "done"));
    assert!(
        s.messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&id) && m.text == ANSWER)
    );
    s
}

async fn review_race(request: &str) {
    let dir = isolated();
    let script = Arc::new(Script::default());
    let h = open(dir.path(), &script);
    let start = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let before = h.snapshot().unwrap();
    assert_eq!(before.tasks[0].status, "pending_report");
    let original = &before.tasks[0].staged[0];
    assert!(h.open_asset(&start, &original.id).is_err());
    let turn = h.submit(request).unwrap();
    if request == STOP {
        // The review's action reaches the FIFO while Main is still waiting.
        reached(&script.responding).await;
        script.release_review[0].notify_one();
        reached(&script.queued).await;
        script.eof.notify_one();
    } else if request == EDIT {
        reached(&script.responding).await;
        script.eof.notify_one();
    }
    let first = settled(&h, &turn).await;
    if request != STOP {
        // The action reaches the FIFO after the newer input has settled.
        script.release_review[0].notify_one();
        reached(&script.queued).await;
    }
    let s = question(&h).await; // behind the review action in the same FIFO
    if request == ASK {
        assert!(first.messages.iter().any(|m| m.reply_to.as_ref() == Some(&turn) && m.text == ANSWER));
    } else {
        assert!(
            first
                .messages
                .iter()
                .any(|m| m.id == turn && m.status == "interrupted")
        );
        assert_eq!(s.tasks[0].status, "interrupted");
        assert_eq!(s.tasks[0].staged, before.tasks[0].staged);
        assert!(
            s.messages
                .iter()
                .all(|m| m.assets.is_empty() && m.text != "请查看通知。")
        );
        assert!(h.open_asset(&start, &original.id).is_err());
    }
    drop(h);
    let h = open(dir.path(), &script);
    assert_eq!(json!(h.snapshot().unwrap()), json!(s));
    let (parent, expected) = match request {
        EDIT => (h.submit(REVISE).unwrap(), REVISED),
        STOP => {
            h.submit(RESEND).unwrap();
            (start.clone(), ORIGINAL)
        }
        ASK => (start.clone(), ORIGINAL),
        _ => panic!("unexpected request in controlled exchange"),
    };
    if request != ASK {
        reached(&script.queued).await;
    }
    let final_state = question(&h).await;
    let file = only_file(&h, &final_state, &parent, expected);
    assert_eq!(file.task, original.task);
    if request == EDIT {
        assert_eq!(file.revision, 2);
        assert!(h.open_asset(&start, &original.id).is_err());
        assert_eq!(script.writes.load(Ordering::SeqCst), 2);
    } else {
        assert_eq!(file, original);
        assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn stop_eof_with_queued_review_needs_explicit_resend_without_rewriting() {
    review_race(STOP).await;
}

#[tokio::test]
async fn edit_eof_before_review_blocks_old_copy_and_accepts_fresh_amendment() {
    review_race(EDIT).await;
}

#[tokio::test]
async fn public_chat_does_not_suppress_a_pending_delivery() {
    review_race(ASK).await;
}

#[tokio::test]
async fn private_answer_without_say_or_dispatch_cannot_complete_a_public_turn()
{
    let dir = isolated();
    let h = open(dir.path(), &Arc::default());
    let id = h.submit(PRIVATE).unwrap();
    let s = settled(&h, &id).await;
    assert_eq!(s.messages.len(), 1);
    assert_ne!(s.messages[0].status, "done");
    assert!(s.tasks.is_empty());
    question(&h).await;
}

async fn interrupted_review(h: &Harness, script: &Script) -> Snapshot {
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let turn = h.submit(STOP).unwrap();
    reached(&script.responding).await;
    script.eof.notify_one();
    let s = settled(h, &turn).await;
    assert!(
        s.messages
            .iter()
            .any(|m| m.id == turn && m.status == "interrupted")
    );
    assert_eq!(s.tasks.len(), 1);
    assert_eq!(s.tasks[0].source, origin);
    assert_eq!(s.tasks[0].status, "interrupted");
    assert_eq!(s.tasks[0].staged.len(), 1);
    assert!(s.messages.iter().all(|m| m.assets.is_empty()));
    s
}

fn only_file<'a>(
    h: &Harness,
    s: &'a Snapshot,
    parent: &str,
    body: &str,
) -> &'a Asset {
    assert_eq!(s.tasks.len(), 1);
    let t = &s.tasks[0];
    assert_eq!(t.status, "done");
    let mut files = s.messages.iter().filter(|m| !m.assets.is_empty());
    let reply = files.next().unwrap();
    assert!(files.next().is_none());
    assert_eq!(reply.reply_to.as_deref(), Some(parent));
    assert_eq!(reply.assets.len(), 1);
    let file = &reply.assets[0];
    assert_eq!(file.task, t.id);
    assert_eq!(file.revision, t.received);
    assert_eq!(file.revision, t.revision);
    assert_eq!(h.open_asset(parent, &file.id).unwrap(), body.as_bytes());
    file
}

#[tokio::test]
async fn explicit_stop_after_eof_holds_amendment_across_reopen_until_resume() {
    let dir = isolated();
    let script = Arc::new(Script::default());
    let h = open(dir.path(), &script);
    let before = interrupted_review(&h, &script).await;
    let old = &before.tasks[0];
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    let pause = h.submit(PAUSE).unwrap();
    let stopped = settled(&h, &pause).await;
    assert_eq!(stopped.tasks[0].status, "stopped");
    let note = h.submit(NOTE).unwrap();
    let held = settled(&h, &note).await;
    let t = &held.tasks[0];
    assert_eq!(t.id, old.id);
    assert_eq!(t.status, "stopped");
    assert_eq!((t.revision, t.received), (2, 1));
    assert_eq!(t.requests.len(), 2);
    assert_eq!(t.requests[1].parent, note);
    assert_eq!(t.requests[1].brief, NOTE);
    assert!(held.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    drop(h);
    let h = open(dir.path(), &script);
    assert_eq!(json!(h.snapshot().unwrap()), json!(held));
    assert_eq!(json!(question(&h).await.tasks), json!(held.tasks));
    assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    h.submit(CONTINUE).unwrap();
    reached(&script.queued).await;
    let done = question(&h).await;
    only_file(&h, &done, &note, REVISED);
    assert_eq!(done.tasks[0].id, old.id);
    assert_eq!(done.tasks[0].revision, 2);
    assert!(h.open_asset(&old.source, &old.staged[0].id).is_err());
    assert_eq!(script.writes.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn late_correction_from_first_review_cannot_hijack_same_version_resend() {
    let dir = isolated();
    let script = Arc::new(Script {
        stale_feedback: true,
        ..Script::default()
    });
    let h = open(dir.path(), &script);
    let before = interrupted_review(&h, &script).await;
    let old = &before.tasks[0];
    let resend = h.submit(RESEND).unwrap();
    let again = settled(&h, &resend).await;
    assert_eq!(again.tasks[0].status, "pending_report");
    assert_eq!(again.tasks[0].staged, old.staged);
    assert_eq!(again.tasks[0].revision, old.revision);
    assert_eq!(
        json!(&again.tasks[0])["review_attempt"].as_u64(),
        Some(json!(old)["review_attempt"].as_u64().unwrap() + 1)
    );
    assert_eq!(script.reviews.load(Ordering::SeqCst), 1);
    // Release the stale first review after RESEND was accepted into
    // pending_report; its late chat_send must not hijack the task.
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    let waiting = question(&h).await;
    assert_eq!(json!(waiting.tasks), json!(again.tasks));
    assert!(waiting.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(waiting.tasks[0].feedback, Vec::<String>::new());
    assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    reached(&script.reviewing).await;
    script.release_review[1].notify_one();
    reached(&script.queued).await;
    let done = question(&h).await;
    assert_eq!(only_file(&h, &done, &old.source, ORIGINAL), &old.staged[0]);
    assert_eq!(done.tasks[0].id, old.id);
    assert_eq!(done.tasks[0].revision, old.revision);
    assert_eq!(done.tasks[0].requests.len(), 1);
    assert_eq!(done.tasks[0].requests[0].parent, old.source);
    assert_eq!(done.tasks[0].feedback, Vec::<String>::new());
    assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    assert_eq!(script.reviews.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn private_first_answer_while_working_needs_one_public_reply_without_losing_the_document()
 {
    let dir = isolated();
    let script = Arc::new(Script {
        first_answer_private: true,
        ..Script::default()
    });
    let h = open(dir.path(), &script);
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let question_id = h.submit(ASK).unwrap();
    let progress = h.submit(PROGRESS).unwrap();
    let state = settled(&h, &progress).await;
    assert!(
        state
            .messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&progress)
                && m.text == "正在核对读书会通知。")
    );
    let replies: Vec<_> = state
        .messages
        .iter()
        .filter(|m| m.reply_to.as_ref() == Some(&question_id))
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(replies, [ANSWER]);
    assert_eq!(script.questions.load(Ordering::SeqCst), 2);
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    // The progress turn marked the first review stale, so the batcher
    // schedules a second review after its superseded backoff.
    reached(&script.queued).await;
    let result = question(&h).await;
    only_file(&h, &result, &origin, ORIGINAL);
    assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    assert_eq!(script.reviews.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn unresolved_private_turn_keeps_the_staged_document_recoverable() {
    let dir = isolated();
    let script = Arc::new(Script::default());
    let h = open(dir.path(), &script);
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let before = h.snapshot().unwrap();
    assert_eq!(before.tasks[0].status, "pending_report");
    let question_id = h.submit(PRIVATE).unwrap();
    let unanswered = settled(&h, &question_id).await;
    assert_eq!(script.questions.load(Ordering::SeqCst), 2);
    assert_eq!(unanswered.messages.len(), 2);
    assert_ne!(unanswered.messages[1].status, "done");
    assert_eq!(unanswered.tasks[0].status, "interrupted");
    assert_eq!(
        unanswered.tasks[0].pending_input.as_ref(),
        Some(&question_id)
    );
    assert_eq!(unanswered.tasks[0].staged, before.tasks[0].staged);
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    let pending = question(&h).await;
    assert!(pending.messages.iter().all(|m| m.assets.is_empty()));
    assert!(
        h.open_asset(&origin, &before.tasks[0].staged[0].id)
            .is_err()
    );
    let resend = h.submit(RESEND).unwrap();
    settled(&h, &resend).await;
    reached(&script.queued).await;
    let result = question(&h).await;
    assert_eq!(json!(result.messages[1]), json!(unanswered.messages[1]));
    assert_eq!(
        only_file(&h, &result, &origin, ORIGINAL),
        &before.tasks[0].staged[0]
    );
    assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    assert_eq!(script.reviews.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn failed_correction_after_private_stop_still_holds_the_pending_copy() {
    for request in [STOP, EDIT] {
        let dir = isolated();
        let script = Arc::new(Script {
            first_answer_private: true,
            ..Script::default()
        });
        let h = open(dir.path(), &script);
        let origin = h.submit(START).unwrap();
        reached(&script.reviewing).await;
        let before = h.snapshot().unwrap();
        let turn = h.submit(request).unwrap();
        reached(&script.responding).await;
        assert_eq!(script.questions.load(Ordering::SeqCst), 2);
        script.release_review[0].notify_one();
        reached(&script.queued).await;
        script.eof.notify_one();
        let held = settled(&h, &turn).await;
        assert_eq!(held.messages.len(), 2);
        assert_eq!(held.messages[1].status, "interrupted");
        assert_eq!(held.tasks[0].status, "interrupted");
        assert_eq!(held.tasks[0].staged, before.tasks[0].staged);
        assert!(
            h.open_asset(&origin, &before.tasks[0].staged[0].id)
                .is_err()
        );
        assert_eq!(script.writes.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn silent_change_cannot_authorize_an_old_copy() {
    for request in [STOP, EDIT] {
        let dir = isolated();
        let script = Arc::new(Script {
            silent_change: true,
            ..Script::default()
        });
        let h = open(dir.path(), &script);
        let origin = h.submit(START).unwrap();
        reached(&script.reviewing).await;
        let before = h.snapshot().unwrap();
        let turn = h.submit(request).unwrap();
        let unresolved = settled(&h, &turn).await;
        assert_eq!(unresolved.messages[1].status, "interrupted");
        script.release_review[0].notify_one();
        reached(&script.queued).await;
        let state = question(&h).await;
        eprintln!("silent correction {request}: {}", json!(state));
        assert!(state.messages.iter().all(|m| m.assets.is_empty()));
        assert_eq!(state.tasks[0].staged, before.tasks[0].staged);
        assert!(
            h.open_asset(&origin, &before.tasks[0].staged[0].id)
                .is_err()
        );
    }
}

#[tokio::test]
async fn an_incomplete_report_cannot_promise_a_correction_that_never_started() {
    let dir = isolated();
    let script = Arc::new(Script {
        unfounded_promise: true,
        ..Script::default()
    });
    let h = open(dir.path(), &script);
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    let state = question(&h).await;
    let report = state
        .messages
        .iter()
        .find(|m| m.reply_to.as_ref() == Some(&origin) && m.origin == "report")
        .unwrap();
    let task = &state.tasks[0];
    assert!(task.feedback.is_empty());
    assert_eq!(task.status, "incomplete");
    assert_eq!(task.revision, 1);
    assert!(report.assets.is_empty());
    assert_eq!(
        report.text,
        "这份结果未通过复核，尚未交付。本次没有发起返工。"
    );
    assert!(h.open_asset(&origin, &task.staged[0].id).is_err());
}

#[tokio::test]
async fn reporting_a_gap_on_reminder_must_not_attach_a_file() {
    let dir = isolated();
    let script = Arc::new(Script {
        review_gap: true,
        ..Script::default()
    });
    let h = open(dir.path(), &script);
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let before = h.snapshot().unwrap();
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    let state = question(&h).await;
    eprintln!("reported gap: {}", json!(state));
    assert!(state.messages.iter().all(|m| m.assets.is_empty()));
    assert!(state.messages.iter().any(|m| m.text
        == "还有要求未满足（“三楼西厅”），尚未交付。本次没有发起返工。"));
    assert_eq!(state.tasks[0].status, "incomplete");
    assert!(
        h.open_asset(&origin, &before.tasks[0].staged[0].id)
            .is_err()
    );
}

#[tokio::test]
async fn first_report_of_a_missing_location_cannot_release_the_draft() {
    let dir = isolated();
    let script = Arc::new(Script {
        gap_on_first_review: true,
        ..Script::default()
    });
    let h = open(dir.path(), &script);
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let before = h.snapshot().unwrap();
    let draft = &before.tasks[0].staged[0];
    assert!(
        script.verdict_required.load(Ordering::SeqCst),
        "first report must require a boolean complete"
    );
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    let state = question(&h).await;
    assert_eq!(script.reviews.load(Ordering::SeqCst), 1);
    assert_eq!(state.tasks[0].status, "incomplete");
    assert!(state.messages.iter().all(|m| m.assets.is_empty()));
    assert!(state.messages.iter().any(|m| m.reply_to.as_ref()
        == Some(&origin)
        && m.text == "还有要求未满足（“三楼西厅”），尚未交付。本次没有发起返工。"));
    assert!(h.open_asset(&origin, &draft.id).is_err());
}

async fn acknowledgement_then_eof(request: &str) {
    let dir = isolated();
    let script = Arc::new(Script {
        ack_before_eof: true,
        ..Script::default()
    });
    let h = open(dir.path(), &script);
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let before = h.snapshot().unwrap();
    let old = &before.tasks[0];
    assert_eq!(old.status, "pending_report");
    let turn = h.submit(request).unwrap();
    reached(&script.responding).await;
    let spoken = h.snapshot().unwrap();
    assert!(
        spoken
            .messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&turn) && m.text == "收到")
    );
    assert_eq!(json!(spoken.tasks), json!(before.tasks));
    // The old review has already queued its complete=true decision when
    // Main disconnects, having posted only an acknowledgement.
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    script.eof.notify_one();
    let unresolved = settled(&h, &turn).await;
    let state = question(&h).await;
    eprintln!("acknowledged {request} then EOF: {}", json!(state));
    assert!(
        unresolved
            .messages
            .iter()
            .any(|m| m.id == turn && m.status == "interrupted")
    );
    assert!(
        state
            .messages
            .iter()
            .all(|m| m.assets.is_empty() && m.text != "请查看通知。")
    );
    assert_eq!(state.tasks.len(), 1);
    let held = &state.tasks[0];
    assert_eq!(held.id, old.id);
    assert_eq!(held.revision, old.revision);
    assert_eq!(held.status, "interrupted");
    assert_eq!(held.staged, old.staged);
    assert!(h.open_asset(&origin, &old.staged[0].id).is_err());
    assert_eq!(script.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stop_acknowledged_before_eof_cannot_release_the_old_copy() {
    acknowledgement_then_eof(STOP).await;
}

#[tokio::test]
async fn edit_acknowledged_before_eof_cannot_release_the_old_copy() {
    acknowledgement_then_eof(EDIT).await;
}

#[tokio::test]
async fn deferred_result_must_still_observe_an_interrupted_request() {
    for request in [STOP, EDIT] {
        let dir = isolated();
        let script = Arc::new(Script {
            hold_first_question: true,
            ack_before_eof: true,
            ..Script::default()
        });
        let h = open(dir.path(), &script);
        let origin = h.submit(START).unwrap();
        reached(&script.reviewing).await;
        let before = h.snapshot().unwrap();
        let question_id = h.submit(ASK).unwrap();
        reached(&script.question_ready).await;
        script.release_review[0].notify_one();
        reached(&script.queued).await;
        let change = h.submit(request).unwrap();
        script.continue_question.notify_one();
        reached(&script.responding).await;
        script.eof.notify_one();
        settled(&h, &question_id).await;
        settled(&h, &change).await;
        let state = question(&h).await;
        assert!(
            state.messages.iter().all(|m| m.assets.is_empty()),
            "{request}: stale delivery"
        );
        assert_eq!(state.tasks[0].staged, before.tasks[0].staged);
        assert!(
            h.open_asset(&origin, &before.tasks[0].staged[0].id)
                .is_err()
        );
    }
}

#[tokio::test]
async fn message_id_is_never_a_task_id_and_only_a_corrected_send_can_start_revision_two()
 {
    let dir = isolated();
    let script = Arc::new(Script {
        wrong_source: true,
        ..Script::default()
    });
    let h = open(dir.path(), &script);
    let origin = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let before = h.snapshot().unwrap();
    let old_asset = before.tasks[0].staged[0].id.clone();
    let turn = h.submit(REVISE).unwrap();
    let s = settled(&h, &turn).await;
    assert_eq!(s.tasks.len(), 1);
    assert_eq!(s.tasks[0].revision, 2);
    assert_eq!(s.tasks[0].requests.len(), 2);
    assert_eq!(s.tasks[0].requests[1].parent, turn);
    let v2_pending = tokio::time::timeout(LIMIT, async {
        loop {
            let snap = h.snapshot().unwrap();
            let task = &snap.tasks[0];
            if task.revision == 2
                && task.received == 2
                && task.status == "pending_report"
            {
                return snap;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("revision 2 pending_report");
    assert_eq!(script.reviews.load(Ordering::SeqCst), 1);
    assert!(v2_pending.messages.iter().all(|m| m.assets.is_empty()));
    script.release_review[0].notify_one();
    reached(&script.queued).await;
    let after_old = question(&h).await;
    assert_eq!(after_old.tasks[0].revision, 2);
    assert_eq!(after_old.tasks[0].received, 2);
    assert_eq!(after_old.tasks[0].status, "pending_report");
    assert!(
        after_old
            .messages
            .iter()
            .all(|m| m.assets.is_empty() && m.text != "请查看通知。")
    );
    assert!(h.open_asset(&origin, &old_asset).is_err());
    reached(&script.queued).await;
    let state = question(&h).await;
    let file = only_file(&h, &state, &turn, REVISED);
    assert_eq!(file.revision, 2);
    assert_eq!(state.tasks[0].id, before.tasks[0].id);
    assert_eq!(state.tasks[0].requests.len(), 2);
    assert_eq!(state.tasks[0].requests[0].parent, origin);
    assert_eq!(state.tasks[0].requests[1].parent, turn);
    assert!(h.open_asset(&origin, &old_asset).is_err());
    assert!(h.open_asset(&origin, &file.id).is_err());
    assert_eq!(script.writes.load(Ordering::SeqCst), 2);
    assert_eq!(script.reviews.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn late_main_interpretation_keeps_intake_order_with_direct_edits() {
    use flowy_pa_harness::Input;
    let dir = isolated();
    let script = Arc::new(Script::default());
    let h = open(dir.path(), &script);
    let start = h.submit(START).unwrap();
    reached(&script.reviewing).await;
    let before = h.snapshot().unwrap();
    let task = &before.tasks[0];
    let earlier = h.submit(REVISE).unwrap();
    let later = uuid::Uuid::now_v7().to_string();
    let input: Input = serde_json::from_value(json!({
        "inputId":later,"taskId":task.id,"expectedRevision":"1",
        "kind":"message","text":NOTE,"uploadIds":[],"waitId":null
    }))
    .unwrap();
    h.input_submit(input).unwrap();
    script.release_review[0].notify_one();
    let s = settled(&h, &earlier).await;
    let reqs = &s.tasks[0].requests;
    assert_eq!(
        reqs.iter().map(|r| &r.parent).collect::<Vec<_>>(),
        [&start, &earlier, &later]
    );
    assert_eq!(s.tasks[0].revision, 3);
    let finished = tokio::time::timeout(LIMIT, async {
        loop {
            let snapshot = h.snapshot().unwrap();
            if snapshot.tasks[0].status == "done" {
                break snapshot;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(only_file(&h, &finished, &later, REVISED).revision, 3);
}
