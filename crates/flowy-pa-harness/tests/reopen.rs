#![cfg(test)]
//! Controlled Pi replies only. Both revisions and the answer must come from
//! real tool results, persisted chat associations and the public asset API.
use std::{
    path::Path,
    sync::{Arc, Mutex},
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
use sha2::{Digest, Sha256};

const FIRST: &str =
    "把星岚读书会通知写成 Markdown，2月16日 14:00 在三楼西厅，带借书证。";
const ASK: &str = "刚才那份通知里，地点写在哪里？";
const EDIT: &str = "只把日期改成3月1日，其他内容保持原样。";
const HISTORY: &str = "核对已结束的通知是否还在。";
const BODY: &str =
    "# 星岚读书会\n日期：2月16日\n时间：14:00\n地点：三楼西厅\n请带借书证。\n";
const REVISED: &str =
    "# 星岚读书会\n日期：3月1日\n时间：14:00\n地点：三楼西厅\n请带借书证。\n";
const NAME: &str = "通知.md";
type Results = Mutex<Vec<(String, String)>>;

fn next(ctx: &Context, results: &Results) -> Content {
    let input = ctx
        .messages
        .iter()
        .rev()
        .find_map(|m| {
            let Message::User(user) = m else { return None };
            Some(match &user.content {
                UserContent::Text(text) => text.clone(),
                UserContent::Blocks(blocks) => Content::text_only(blocks, ""),
            })
        })
        .unwrap();
    let (last, raw) = match ctx.messages.last().unwrap() {
        Message::User(_) => ("", String::new()),
        Message::ToolResult(t) => {
            assert!(!t.is_error, "tool failed: {t:?}");
            let text = Content::text_only(&t.content, "");
            results
                .lock()
                .unwrap()
                .push((t.tool_name.clone(), text.clone()));
            (t.tool_name.as_str(), text)
        }
        Message::Assistant(_) => panic!("unexpected assistant echo"),
    };
    let call = |name: &str, args| Content::tool_call(name, name, args);
    let write = |text: &str| call("write", json!({"name":NAME,"content":text}));
    let has = |tool: &str| ctx.tools.iter().any(|t| t.name == tool);
    match last {
        "" if has("chat_start") && input == FIRST => {
            call("chat_start", json!({"title":"星岚读书会","brief":input}))
        }
        "" if input == HISTORY && has("chat_list") => {
            call("chat_list", json!({}))
        }
        "" if has("chat_start") => {
            call("chat_list", json!({"includeEnded":true}))
        }
        "chat_list" if input == HISTORY => {
            let calls = ctx
                .messages
                .iter()
                .filter(|m| {
                    matches!(m, Message::ToolResult(r) if r.tool_name == "chat_list")
                })
                .count();
            let tasks: Vec<Value> = serde_json::from_str(&raw).unwrap();
            if calls == 1 {
                assert!(
                    tasks.is_empty(),
                    "default chat_list must hide ended tasks: {raw}"
                );
                Content::tool_call(
                    "chat_list_ended",
                    "chat_list",
                    json!({"includeEnded":true}),
                )
            } else {
                assert_eq!(calls, 2);
                assert_eq!(
                    tasks.len(),
                    1,
                    "includeEnded must return ended task"
                );
                assert_eq!(tasks[0]["status"], "done");
                call("say", json!({"text":"原通知仍在。","kind":"answer"}))
            }
        }
        "chat_list" => {
            let tasks: Vec<Value> = serde_json::from_str(&raw).unwrap();
            let [task] = tasks.as_slice() else {
                panic!("one goal")
            };
            match input.as_str() {
                ASK => call("chat_read", json!({"task":task["id"]})),
                EDIT => call(
                    "chat_send",
                    json!({"task":task["id"],"message":input}),
                ),
                _ => panic!("unexpected follow-up"),
            }
        }
        "chat_read" => {
            let result: Value = serde_json::from_str(&raw).unwrap();
            let body = result["delivered"]["content"].as_str().unwrap();
            let location =
                body.lines().find_map(|s| s.strip_prefix("地点：")).unwrap();
            call("say", json!({"text":location}))
        }
        "" if has("write") && input.contains(EDIT) => {
            assert!(has("read_previous"));
            let refs = ctx
                .messages
                .iter()
                .filter_map(|m| {
                    let Message::User(u) = m else { return None };
                    let UserContent::Text(s) = &u.content else {
                        return None;
                    };
                    serde_json::from_str::<Value>(s).ok()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                refs.len(),
                1,
                "revision must see a single verified editing base"
            );
            assert_eq!(refs[0]["last_delivery"]["content"], BODY);
            assert_eq!(refs[0]["last_delivery"]["name"], NAME);
            call("read_previous", json!({}))
        }
        "" if has("write") => {
            assert!(
                !has("read_previous"),
                "first draft has no earlier delivery"
            );
            write(BODY)
        }
        "read_previous" => write(&raw.replacen("2月16日", "3月1日", 1)),
        "write" => call(
            "execute_action",
            json!({"action_name":"core:show_file","json_args":{"path":NAME}}),
        ),
        "execute_action" => Content::text("通知已整理。"),
        "" if has("say") => {
            call("say", json!({"text":"请查看通知。","complete":true}))
        }
        "say" | "chat_start" | "chat_send" => Content::text("已处理。"),
        _ => panic!("unexpected step {last}"),
    }
}

fn open(root: &Path, results: &Arc<Results>) -> Harness {
    let mut model = Model::new(
        "controlled",
        "Controlled",
        Api::Other("local".into()),
        "local",
        "",
    );
    model.context_window = 64_000;
    model.max_tokens = 4096;
    let log = Arc::clone(results);
    let stream = stream_fn(move |model, ctx, _| {
        let content = next(ctx, &log);
        let reason = if matches!(content, Content::ToolCall(_)) {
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
        message.content.push(content);
        let (mut tx, stream) = create_assistant_message_event_stream();
        tokio::spawn(async move {
            tx.push(AssistantMessageEvent::Start {
                partial: Arc::new(message.clone()),
            })
            .await;
            tx.push(AssistantMessageEvent::Done { reason, message })
                .await;
        });
        stream
    });
    Harness::open(root, "reopen", model, stream).unwrap()
}

async fn submit(h: &Harness, text: &str) -> (String, Snapshot) {
    let id = h.submit(text).unwrap();
    let saved = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let s = h.snapshot().unwrap();
            if s.messages.iter().any(|m| m.reply_to.as_ref() == Some(&id))
                && s.messages.iter().any(|m| m.id == id && m.status == "done")
            {
                return s;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(saved.tasks.len(), 1);
    assert_eq!(saved.tasks[0].status, "done");
    (id, saved)
}

fn check(
    h: &Harness,
    s: &Snapshot,
    source: &str,
    revision: u64,
    body: &str,
) -> Asset {
    let mut files = s
        .messages
        .iter()
        .filter(|m| m.reply_to.as_deref() == Some(source))
        .flat_map(|m| &m.assets);
    let a = files.next().expect("attachment to this request");
    assert!(files.next().is_none());
    assert_eq!(a.task, s.tasks[0].id);
    assert_eq!(a.revision, revision);
    assert_eq!(a.name, NAME);
    assert_eq!(a.sha256, format!("{:x}", Sha256::digest(body.as_bytes())));
    assert_eq!(h.open_asset(source, &a.id).unwrap(), body.as_bytes());
    a.clone()
}

#[tokio::test]
async fn ask_then_revise_one_field_on_the_same_task_across_reopen() {
    let mut builder = tempfile::Builder::new();
    builder.prefix("reopen-");
    let dir = if let Some(path) = std::env::var_os("FLOWY_PA_EVIDENCE") {
        flowy_platform::fs::create_dir_all(&path).unwrap();
        builder.disable_cleanup(true).tempdir_in(path)
    } else {
        builder.tempdir()
    }
    .unwrap();
    let root = dir.path();
    eprintln!("Reopen evidence: {}", root.display());
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = open(root, &log);
    let (origin, saved) = submit(&first, FIRST).await;
    let original = check(&first, &saved, &origin, 1, BODY);
    let count = log.lock().unwrap().len();
    drop(first);

    let second = open(root, &log);
    let (question, answered) = submit(&second, ASK).await;
    assert_eq!(json!(answered.tasks), json!(saved.tasks));
    let answer = answered
        .messages
        .iter()
        .find(|m| m.reply_to.as_ref() == Some(&question))
        .unwrap();
    assert_eq!(answer.text, "三楼西厅");
    assert_eq!(answer.assets.len(), 0);
    {
        let history = log.lock().unwrap();
        let actions: Vec<_> = history[count..]
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(actions, ["chat_list", "chat_read", "say"]);
        let raw = &history
            .iter()
            .find(|(name, _)| name == "chat_read")
            .unwrap()
            .1;
        let result: Value = serde_json::from_str(raw).unwrap();
        drop(history);
        assert_eq!(result["delivered"]["asset"], json!(original));
        assert_eq!(result["delivered"]["content"], BODY);
    }
    let (amendment, updated) = submit(&second, EDIT).await;
    let revised = check(&second, &updated, &amendment, 2, REVISED);
    assert_ne!(original.id, revised.id);
    assert_eq!(original.task, revised.task);
    drop(second);

    let third = open(root, &log);
    let latest = third.snapshot().unwrap();
    assert_eq!(json!(latest), json!(updated));
    let task = &latest.tasks[0];
    assert_eq!(task.source, origin);
    assert_eq!(task.revision, 2);
    assert_eq!(task.requests.len(), 2);
    assert_eq!(task.requests[0].parent, origin);
    assert_eq!(task.requests[0].brief, FIRST);
    assert_eq!(task.requests[1].parent, amendment);
    assert_eq!(task.requests[1].brief, EDIT);
    let receipt = third.input_get(&amendment).unwrap();
    assert_eq!(receipt.links.len(), 1);
    assert_eq!(receipt.links[0].task_id, task.id);
    assert_eq!(receipt.links[0].revision, "2");
    assert_eq!(receipt.links[0].received, "2");
    assert!(third.input_get(&question).unwrap().links.is_empty());
    assert_eq!(check(&third, &latest, &origin, 1, BODY), original);
    assert_eq!(check(&third, &latest, &amendment, 2, REVISED), revised);
    assert!(third.open_asset(&origin, &revised.id).is_err());
    assert!(third.open_asset(&amendment, &original.id).is_err());
    let tools = log.lock().unwrap().clone();
    let evidence = json!({"first":saved,"answer":answered,"reopened":latest,"tool_results":tools});
    flowy_platform::fs::write(root.join("reopen.json"), evidence.to_string())
        .unwrap();
    for tool in ["chat_start", "chat_read", "chat_send", "read_previous"] {
        assert_eq!(
            tools.iter().filter(|(name, _)| name == tool).count(),
            1,
            "{tool}"
        );
    }
    assert!(
        tools
            .iter()
            .any(|(name, raw)| name == "read_previous" && raw == BODY)
    );
}

#[tokio::test]
async fn ended_task_needs_include_ended_and_stays_revisable_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let first = open(dir.path(), &log);
    let (origin, saved) = submit(&first, FIRST).await;
    let original = check(&first, &saved, &origin, 1, BODY);
    drop(first);

    let second = open(dir.path(), &log);
    let (_, listed) = submit(&second, HISTORY).await;
    assert_eq!(check(&second, &listed, &origin, 1, BODY), original);
    let (_, answered) = submit(&second, ASK).await;
    assert_eq!(check(&second, &answered, &origin, 1, BODY), original);
    let (amendment, updated) = submit(&second, EDIT).await;
    let revised = check(&second, &updated, &amendment, 2, REVISED);
    assert_eq!(revised.task, original.task);
    assert_eq!(
        second.open_asset(&origin, &original.id).unwrap(),
        BODY.as_bytes()
    );
    let tools = log.lock().unwrap();
    let lists: Vec<_> = tools
        .iter()
        .filter(|(name, _)| name == "chat_list")
        .map(|(_, raw)| raw.as_str())
        .collect();
    assert!(lists.contains(&"[]"));
    assert!(lists.iter().any(|raw| raw.contains("星岚读书会")));
}

#[tokio::test]
async fn sidebar_revision_is_accepted_once_at_the_stated_version() {
    use flowy_pa_harness::{Input, InputError};
    let dir = tempfile::tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let h = open(dir.path(), &log);
    let (original, v1) = submit(&h, FIRST).await;
    let a = check(&h, &v1, &original, 1, BODY);
    let id = uuid::Uuid::now_v7().to_string();
    let input: Input = serde_json::from_value(json!({
        "inputId":id, "taskId":a.task, "expectedRevision":"1",
        "kind":"message", "text":EDIT, "uploadIds":[], "waitId":null
    }))
    .unwrap();
    let receipt = h.input_submit(input.clone()).unwrap();
    assert_eq!(receipt.intake, "accepted");
    assert_eq!(receipt.disposition, Some("queued"));
    assert_eq!(receipt.links.len(), 1);
    assert_eq!(receipt.links[0].task_id, a.task);
    assert_eq!(receipt.links[0].revision, "2");
    assert_eq!(receipt.links[0].received, "1");
    assert_eq!(h.input_get(&id).unwrap(), receipt);
    assert_eq!(h.input_submit(input.clone()).unwrap(), receipt);
    let mut stale = input.clone();
    stale.input_id = uuid::Uuid::now_v7().to_string();
    assert_eq!(
        h.input_submit(stale.clone()),
        Err(InputError::StaleRevision(2))
    );
    assert_eq!(h.input_get(&stale.input_id).unwrap().intake, "unknown");
    let after = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let s = h.snapshot().unwrap();
            if s.tasks[0].status == "done" {
                return s;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(after.tasks.len(), 1);
    assert_eq!(after.tasks[0].source, original);
    assert_eq!(after.tasks[0].requests.len(), 2);
    assert_eq!(after.messages.iter().filter(|m| m.id == id).count(), 1);
    assert!(
        after
            .messages
            .iter()
            .any(|m| m.id == id && json!(m)["task_id"] == a.task)
    );
    let b = check(&h, &after, &id, 2, REVISED);
    assert_eq!(a.task, b.task);
    assert_eq!(h.open_asset(&original, &a.id).unwrap(), BODY.as_bytes());
    assert!(
        !log.lock()
            .unwrap()
            .iter()
            .any(|(name, _)| name == "chat_send")
    );
    drop(h);
    let h = open(dir.path(), &log);
    let lookup = h.input_get(&id).unwrap();
    assert_eq!(lookup.links[0].received, "2");
    assert_eq!(lookup.links[0].revision, "2");
    assert_eq!(h.input_get(&original).unwrap().links[0].revision, "1");
    assert_eq!(h.input_submit(input).unwrap(), lookup);
    assert_eq!(json!(h.snapshot().unwrap()), json!(after));
}
