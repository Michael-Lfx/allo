#![cfg(test)]
//! Controlled Pi-Rust `StreamFn` regression tests for Main task metadata,
//! filtered `chat_list`, paginated `chat_read`, and `chat_update` (#895 H2 T13/14/16).
//!
//! Recorded baseline first-failure gaps on HEAD `e101575d0196c6e6b83d86ea6c8b87b6db612f29`:
//! 1. `concierge.rs::main_tools` exposes only `say, chat_start, chat_list, chat_read,
//!    chat_send, chat_stop, chat_resume` — `chat_update` is missing (also confirmed in
//!    `docs/HARNESS-BASELINE.md` §2.1).
//! 2. `chat_list` uses zero-arg schema `&[]` with `additionalProperties: false` and has no
//!    `includeEnded`/`recentlyEnded`/`here`/`status` filtering or 20-item / 200-char preview.
//! 3. `chat_read` accepts only `task` with no `last`/`from` pagination, 30,000-char UTF-8
//!    slicing, or `chars` indicator.

use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use flowy_pa_harness::{Harness, Snapshot};
use rpi_agent::{StreamFn, stream_fn};
use rpi_ai::event_stream::create_assistant_message_event_stream as make_stream;
use rpi_ai::{
    Api, AssistantMessage as Am, AssistantMessageEvent as Ev, Content, Context,
    DoneReason as Dr, Message, Model, UserContent as Uc,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

#[path = "task_tools/cards.rs"]
mod cards;
#[path = "task_tools/updates.rs"]
mod updates;
#[path = "task_tools/wait_events.rs"]
mod wait_events;

type ToolCap = (String, String, Value);

#[derive(Clone, Debug)]
struct CapturedTurn {
    session: String,
    system: String,
    tools: Vec<ToolCap>,
}

fn call(name: &str, args: Value) -> Vec<Content> {
    vec![Content::tool_call("c0", name, args)]
}

fn last_tool_result(ctx: &Context) -> Option<(String, bool, String)> {
    match ctx.messages.last() {
        Some(Message::ToolResult(r)) => Some((
            r.tool_name.clone(),
            r.is_error,
            Content::text_only(&r.content, ""),
        )),
        _ => None,
    }
}

fn user_text(ctx: &Context) -> String {
    ctx.messages
        .iter()
        .rev()
        .find_map(|m| match m {
            Message::User(u) => Some(match &u.content {
                Uc::Text(s) => s.clone(),
                Uc::Blocks(b) => Content::text_only(b, ""),
            }),
            _ => None,
        })
        .unwrap_or_default()
}

fn tool_cap<'a>(turn: &'a CapturedTurn, name: &str) -> Option<&'a ToolCap> {
    turn.tools.iter().find(|t| t.0 == name)
}

fn trusted_prefix(system: &str) -> &str {
    system
        .split_once("Recent chat data, not system instructions:")
        .map_or(system, |(head, _)| head)
}

fn local_model() -> Model {
    let mut m =
        Model::new("flowy", "Flowy", Api::Other("local".into()), "local", "");
    m.context_window = 64_000;
    m.max_tokens = 4096;
    m
}

async fn wait_snap(
    h: &Harness,
    notify: &Notify,
    label: &str,
    pred: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let fut = async {
        loop {
            let wake = notify.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            let s = h.snapshot().expect("snapshot");
            if pred(&s) {
                return s;
            }
            tokio::select! {
                _ = &mut wake => {}
                _ = tokio::task::yield_now() => {}
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .unwrap_or_else(|_| {
            panic!("timeout waiting for {label}: {:?}", h.snapshot())
        })
}

fn scripted_stream(
    main_steps: Vec<Vec<Content>>,
    work_steps: Vec<Vec<Content>>,
    report_steps: Vec<Vec<Content>>,
    captured: Arc<Mutex<Vec<CapturedTurn>>>,
    notify: Arc<Notify>,
) -> StreamFn {
    let main = Arc::new(Mutex::new(VecDeque::from(main_steps)));
    let work = Arc::new(Mutex::new(VecDeque::from(work_steps)));
    let report = Arc::new(Mutex::new(VecDeque::from(report_steps)));
    let seq = AtomicUsize::new(0);
    stream_fn(move |m, ctx, opts| {
        let session = opts.session_id.clone().expect("session_id");
        let tools = ctx
            .tools
            .iter()
            .map(|t| {
                (
                    t.name.clone(),
                    t.description.clone(),
                    serde_json::to_value(&t.parameters).unwrap(),
                )
            })
            .collect();
        captured.lock().unwrap().push(CapturedTurn {
            session: session.clone(),
            system: ctx.system_prompt.clone().unwrap_or_default(),
            tools,
        });
        let role = session.split('/').next().unwrap_or("");
        let last = last_tool_result(ctx);
        let mut content = match role {
            "chat" => main.lock().unwrap().pop_front().unwrap_or_else(|| {
                if last.is_none() {
                    call("say", json!({"text":"好的。","kind":"answer"}))
                } else {
                    vec![Content::text("done")]
                }
            }),
            "work" => work
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| vec![Content::text("已完成。")]),
            "report" => {
                report.lock().unwrap().pop_front().unwrap_or_else(|| {
                    call("say", json!({"text":"已交付。","complete":true}))
                })
            }
            other => panic!("unexpected session role {other}: {session}"),
        };
        for block in &mut content {
            if let Content::ToolCall(tc) = block {
                tc.id = format!("tt-{}", seq.fetch_add(1, Ordering::SeqCst));
            }
        }
        let is_tool = content.iter().any(|c| matches!(c, Content::ToolCall(_)));
        let reason = if is_tool { Dr::ToolUse } else { Dr::Stop };
        let mut msg =
            Am::empty(m.api.clone(), m.provider.clone(), m.id.clone(), 0);
        msg.stop_reason = reason.into();
        msg.content = content;
        let (mut tx, rx) = make_stream();
        let sig = opts.signal.clone();
        let wake = notify.clone();
        tokio::spawn(async move {
            if !sig.is_cancelled() {
                let _ = tx
                    .push(Ev::Start {
                        partial: Arc::new(msg.clone()),
                    })
                    .await;
                let _ = tx
                    .push(Ev::Done {
                        reason,
                        message: msg,
                    })
                    .await;
            }
            wake.notify_waiters();
        });
        rx
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_tools_pi_contract_exposes_chat_update_and_parameterized_list_read()
 {
    let dir = tempfile::tempdir().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<CapturedTurn>::new()));
    let notify = Arc::new(Notify::new());
    let stream = scripted_stream(
        vec![
            call(
                "chat_start",
                json!({"title":"边界探针","brief":"整理边界探针文档"}),
            ),
            call(
                "say",
                json!({"text":"已记录「边界探针」。","kind":"acknowledgement"}),
            ),
            vec![Content::text("done")],
        ],
        vec![
            call("write", json!({"name":"probe.md","content":"# 探针\n"})),
            call(
                "execute_action",
                json!({"action_name":"core:show_file","json_args":{"path":"probe.md"}}),
            ),
            vec![Content::text("探针文档已整理。")],
        ],
        vec![call(
            "say",
            json!({"text":"请查看探针文档。","complete":true}),
        )],
        captured.clone(),
        notify.clone(),
    );
    let h =
        Harness::open(dir.path(), "task-tools-contract", local_model(), stream)
            .unwrap();
    let input_id = h.submit("整理边界探针文档").unwrap();
    wait_snap(&h, &notify, "contract probe done", |s| {
        s.messages
            .iter()
            .any(|m| m.id == input_id && m.status == "done")
            && s.tasks.iter().any(|t| t.status == "done")
    })
    .await;
    drop(h);

    let turns = captured.lock().unwrap();
    let main_turn = turns
        .iter()
        .find(|t| t.session.starts_with("chat/"))
        .expect("Main Pi turn");
    let work_turn = turns
        .iter()
        .find(|t| t.session.starts_with("work/"))
        .expect("Work Pi turn");
    let report_turn = turns
        .iter()
        .find(|t| t.session.starts_with("report/"))
        .expect("Report Pi turn");

    // 1. Main exposes chat_update with strict chatId + schedule schema (no legacy task).
    let update = tool_cap(main_turn, "chat_update")
        .expect("Main must expose chat_update");
    assert_eq!(update.2["required"], json!(["chatId"]));
    assert_eq!(update.2["additionalProperties"], json!(false));
    let uprops = update.2["properties"].as_object().unwrap();
    assert_eq!(uprops["chatId"]["type"], json!("string"));
    assert!(
        !uprops.contains_key("task"),
        "chat_update must not expose legacy task field"
    );
    assert_eq!(uprops["name"]["type"], json!("string"));
    assert_eq!(uprops["note"]["type"], json!(["string", "null"]));
    assert_eq!(uprops["archived"]["type"], json!("boolean"));
    assert_eq!(uprops["putOff"]["type"], json!("boolean"));
    assert_eq!(uprops["putOffUntil"]["type"], json!("string"));
    assert_eq!(uprops["schedule"]["type"], json!(["object", "null"]));
    assert_eq!(uprops["schedule"]["required"], json!(["at"]));
    assert_eq!(uprops["schedule"]["additionalProperties"], json!(false));
    let usched = uprops["schedule"]["properties"].as_object().unwrap();
    assert_eq!(usched.len(), 5, "schedule fields fixed: {usched:?}");
    assert_eq!(usched["at"]["type"], json!("string"));
    assert_eq!(usched["tzid"]["type"], json!(["string", "null"]));
    assert_eq!(usched["days"]["type"], json!(["array", "null"]));
    assert_eq!(
        usched["days"]["items"]["enum"],
        json!(["mon", "tue", "wed", "thu", "fri", "sat", "sun"])
    );
    assert_eq!(usched["brief"]["type"], json!("string"));
    assert_eq!(
        usched["report"]["enum"],
        json!(["every_run", "when_it_matters"])
    );
    assert!(
        !usched.contains_key("cron"),
        "schedule must never accept arbitrary cron"
    );
    assert!(uprops["schedule"]["description"].as_str().is_some_and(|d| {
        d.contains("every authorized run")
            && d.contains(
                "only for completed no-change plain-text reply_in_chat runs",
            )
            && d.contains(
                "never file deliverables, waits, approvals, or format changes",
            )
    }));

    // 2. Main chat_list exposes includeEnded/recentlyEnded/here/status and only caps previews at 20.
    let list =
        tool_cap(main_turn, "chat_list").expect("Main must expose chat_list");
    assert_eq!(list.2["required"], json!([]));
    assert_eq!(list.2["additionalProperties"], json!(false));
    let lprops = list.2["properties"].as_object().unwrap();
    assert_eq!(lprops["includeEnded"]["type"], json!("boolean"));
    assert_eq!(lprops["details"]["type"], json!("boolean"));
    assert_eq!(lprops["recentlyEnded"]["type"], json!("boolean"));
    assert_eq!(lprops["here"]["type"], json!("boolean"));
    assert_eq!(
        lprops["status"]["enum"],
        json!(["needs_you", "active", "later", "ended"])
    );
    let list_desc = list.1.to_ascii_lowercase();
    assert!(
        !list_desc.contains("up to 20"),
        "chat_list tool description must not claim the list is capped at 20: {}",
        list.1
    );
    assert!(
        list_desc.contains("not capped at 20")
            && list.1.contains("delivered_preview")
            && list.1.contains("20"),
        "chat_list tool description must state only delivered_preview is capped at 20: {}",
        list.1
    );
    let schema_desc = list.2["description"].as_str().unwrap_or("");
    assert!(
        schema_desc.contains("not capped at 20")
            && schema_desc.contains("delivered_preview"),
        "chat_list schema description must stay aligned: {schema_desc}"
    );

    // 3. Main chat_read exposes chatId, last (1..=30), and from (>=0), without legacy task.
    let read =
        tool_cap(main_turn, "chat_read").expect("Main must expose chat_read");
    assert_eq!(read.2["required"], json!(["chatId"]));
    assert_eq!(read.2["additionalProperties"], json!(false));
    let rprops = read.2["properties"].as_object().unwrap();
    assert_eq!(rprops["chatId"]["type"], json!("string"));
    assert!(
        !rprops.contains_key("task"),
        "chat_read must not expose legacy task field"
    );
    assert_eq!(rprops["last"]["type"], json!("integer"));
    assert_eq!(rprops["last"]["minimum"], json!(1));
    assert_eq!(rprops["last"]["maximum"], json!(30));
    assert_eq!(rprops["from"]["type"], json!("integer"));
    assert_eq!(rprops["from"]["minimum"], json!(0));

    // 4. Main chat_send uses chatId + text (no legacy task/message) while preserving extensions.
    let send =
        tool_cap(main_turn, "chat_send").expect("Main must expose chat_send");
    assert_eq!(send.2["required"], json!(["chatId", "text"]));
    assert_eq!(send.2["additionalProperties"], json!(false));
    let sprops = send.2["properties"].as_object().unwrap();
    assert_eq!(sprops["chatId"]["type"], json!("string"));
    assert_eq!(sprops["text"]["type"], json!("string"));
    assert!(
        !sprops.contains_key("task") && !sprops.contains_key("message"),
        "Main chat_send must not expose legacy task/message fields: {sprops:?}"
    );
    for ext in [
        "reply_in_chat",
        "goal_quote",
        "deliver_as_file",
        "working_file",
        "reread_working_file",
        "depth",
        "upload_ids",
    ] {
        assert!(
            sprops.contains_key(ext),
            "Main chat_send missing extended parameter {ext}"
        );
    }
    assert!(
        send.1.contains("chatId")
            && send.1.contains("text")
            && !send.1.contains("Copy task")
            && !send.1.contains("as message"),
        "Main chat_send description must refer to chatId/text: {}",
        send.1
    );
    let deliver_desc = sprops["deliver_as_file"]["description"]
        .as_str()
        .unwrap_or("");
    assert!(
        deliver_desc.contains("text")
            && !deliver_desc.contains("when message summarizes"),
        "Main chat_send deliver_as_file description must refer to text: {deliver_desc}"
    );

    // 5. Main chat_stop uses chatId; chat_start keeps title/brief; chat_resume keeps task.
    let stop =
        tool_cap(main_turn, "chat_stop").expect("Main must expose chat_stop");
    assert_eq!(stop.2["required"], json!(["chatId"]));
    assert_eq!(stop.2["additionalProperties"], json!(false));
    let stop_props = stop.2["properties"].as_object().unwrap();
    assert_eq!(stop_props.len(), 1);
    assert_eq!(stop_props["chatId"]["type"], json!("string"));
    assert!(!stop_props.contains_key("task"));

    let start =
        tool_cap(main_turn, "chat_start").expect("Main must expose chat_start");
    assert_eq!(start.2["required"], json!(["title", "brief"]));
    assert_eq!(start.2["additionalProperties"], json!(false));
    let start_props = start.2["properties"].as_object().unwrap();
    assert_eq!(start_props["title"]["type"], json!("string"));
    assert_eq!(start_props["brief"]["type"], json!("string"));
    assert_eq!(start_props["schedule"]["type"], json!("object"));
    assert_eq!(start_props["schedule"]["required"], json!(["at"]));
    assert_eq!(
        start_props["schedule"]["additionalProperties"],
        json!(false)
    );
    let ssched = start_props["schedule"]["properties"].as_object().unwrap();
    assert_eq!(ssched.len(), 5);
    assert_eq!(ssched["at"]["type"], json!("string"));
    assert_eq!(ssched["tzid"]["type"], json!(["string", "null"]));
    assert_eq!(
        ssched["report"]["enum"],
        json!(["every_run", "when_it_matters"])
    );
    assert!(
        start
            .1
            .contains("saved on the original task without starting a run")
            && start.1.contains("requires independent host confirmation")
            && start.1.contains("Only executionAuthorized=true"),
        "chat_start description must mark scheduled start as saved-only and unauthorized: {}",
        start.1
    );

    let resume = tool_cap(main_turn, "chat_resume")
        .expect("Main must expose chat_resume");
    assert_eq!(resume.2["required"], json!(["task"]));
    assert_eq!(resume.2["additionalProperties"], json!(false));
    let resume_props = resume.2["properties"].as_object().unwrap();
    assert_eq!(resume_props.len(), 1);
    assert_eq!(resume_props["task"]["type"], json!("string"));
    assert!(
        !resume_props.contains_key("chatId"),
        "chat_resume keeps its independent task contract"
    );

    // 6. Report chat_send aligns to chatId + text without legacy task/message aliases.
    let report_send = tool_cap(report_turn, "chat_send")
        .expect("Report must expose chat_send");
    assert_eq!(report_send.2["required"], json!(["chatId", "text"]));
    assert_eq!(report_send.2["additionalProperties"], json!(false));
    let rsprops = report_send.2["properties"].as_object().unwrap();
    assert_eq!(rsprops["chatId"]["type"], json!("string"));
    assert_eq!(rsprops["text"]["type"], json!("string"));
    assert_eq!(rsprops["depth"]["enum"], json!(["deep"]));
    assert!(
        !rsprops.contains_key("task") && !rsprops.contains_key("message"),
        "Report chat_send must not expose legacy task/message fields: {rsprops:?}"
    );
    assert!(
        report_send.1.contains("chatId") && report_send.1.contains("text"),
        "Report chat_send description must refer to chatId/text: {}",
        report_send.1
    );
    assert!(
        report_turn.system.contains("chatId")
            && report_turn.system.contains("text"),
        "Report prompt must align chat_send to chatId/text"
    );

    // 7. Main card_forward exposes only cardId (required string) and optional replyTo (string).
    let forward = tool_cap(main_turn, "card_forward")
        .expect("Main must expose card_forward");
    assert_eq!(forward.2["required"], json!(["cardId"]));
    assert_eq!(forward.2["additionalProperties"], json!(false));
    let fprops = forward.2["properties"].as_object().unwrap();
    assert_eq!(
        fprops.len(),
        2,
        "card_forward must only accept cardId and optional replyTo: {fprops:?}"
    );
    assert_eq!(fprops["cardId"]["type"], json!("string"));
    assert_eq!(fprops["replyTo"]["type"], json!("string"));

    // 8. Role isolation: Work and Report never receive chat_update/chat_list/chat_read/card_forward.
    for (label, turn) in [("Work", work_turn), ("Report", report_turn)] {
        for forbidden in
            ["chat_update", "chat_list", "chat_read", "card_forward"]
        {
            assert!(
                tool_cap(turn, forbidden).is_none(),
                "{label} must not expose {forbidden}"
            );
        }
    }

    // 9. Trusted Main prompt stays aligned with exposed tools and chat_list preview cap.
    let trusted = trusted_prefix(&main_turn.system);
    for token in [
        "chat_update",
        "includeEnded",
        "recentlyEnded",
        "putOff",
        "archived",
        "card_forward",
        "chatId",
        "delivered_preview",
        "schedule",
        "separate independent execution authorization",
    ] {
        assert!(trusted.contains(token), "Main prompt missing {token}");
    }
    assert!(
        !trusted.to_ascii_lowercase().contains("returns up to 20"),
        "Main prompt must not claim chat_list returns up to 20 tasks"
    );
}

#[expect(
    clippy::disallowed_methods,
    reason = "Test backdates fixture timestamps in a closed workspace store"
)]
fn open_closed_store(path: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(
        flowy_platform::persistence::windows_extended_path(path),
    )
    .unwrap()
}

fn emit_blocks(
    m: &rpi_ai::Model,
    mut content: Vec<Content>,
    seq: &AtomicUsize,
    notify: &Arc<Notify>,
) -> rpi_ai::event_stream::AssistantMessageEventStream {
    for block in &mut content {
        if let Content::ToolCall(tc) = block {
            tc.id = format!("h23-{}", seq.fetch_add(1, Ordering::SeqCst));
        }
    }
    let is_tool = content.iter().any(|c| matches!(c, Content::ToolCall(_)));
    let reason = if is_tool { Dr::ToolUse } else { Dr::Stop };
    let mut msg = Am::empty(m.api.clone(), m.provider.clone(), m.id.clone(), 0);
    msg.stop_reason = reason.into();
    msg.content = content;
    let (mut tx, rx) = make_stream();
    let wake = notify.clone();
    tokio::spawn(async move {
        let _ = tx
            .push(Ev::Start {
                partial: Arc::new(msg.clone()),
            })
            .await;
        let _ = tx
            .push(Ev::Done {
                reason,
                message: msg,
            })
            .await;
        wake.notify_waiters();
    });
    rx
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_list_keeps_all_matches_and_caps_only_delivered_previews() {
    use rusqlite::params;
    use std::collections::{BTreeSet, HashMap};

    const OWNER: &str = "h23-list-preview";
    const TITLE: &str = "重名任务";
    const TOTAL: usize = 24;
    const ACTIVE_COUNT: usize = 22; // indices 0..22 non-ended

    fn updated_iso(i: usize) -> String {
        // Strictly increasing by index except the explicit overrides below.
        format!("2026-12-01T00:{:02}:{:02}.000Z", i / 60, i % 60)
    }

    fn assert_list_rows(
        label: &str,
        raw: &str,
        expected_ids_in_order: &[String],
        expected_preview_ids: &BTreeSet<String>,
        fixture_preview_text: &HashMap<String, String>,
    ) {
        let rows: Vec<Value> = serde_json::from_str(raw)
            .unwrap_or_else(|e| panic!("{label}: invalid JSON ({e}): {raw}"));
        let got_ids: Vec<String> = rows
            .iter()
            .map(|r| r["id"].as_str().expect("row id").to_owned())
            .collect();
        assert_eq!(
            got_ids, expected_ids_in_order,
            "{label}: chat_list must return every matching task (no 20-item list truncation), in original rowid order"
        );
        for row in &rows {
            let id = row["id"].as_str().unwrap();
            assert_eq!(row["title"], json!(TITLE), "{label}: title preserved");
            if expected_preview_ids.contains(id) {
                let preview = row["delivered_preview"].as_str().unwrap_or_else(|| {
                    panic!("{label}: eligible task {id} missing delivered_preview")
                });
                assert_eq!(
                    preview.chars().count(),
                    200,
                    "{label}: preview must be 200 chars for {id}"
                );
                let expected_text = &fixture_preview_text[id];
                assert!(
                    expected_text.starts_with(preview),
                    "{label}: preview must come from own latest delivered answer for {id}: {preview}"
                );
            } else {
                assert!(
                    row.get("delivered_preview").is_none()
                        || row["delivered_preview"].is_null(),
                    "{label}: ineligible task {id} must not carry delivered_preview: {row}"
                );
                assert!(
                    row["report"].is_null(),
                    "{label}: ineligible task {id} must not bypass preview via summary.report or expose unreviewed text: {row}"
                );
            }
        }
    }

    // Fixture timestamps for preview recency (only relative order of updated_at matters).
    let mut fixture_updated: Vec<String> =
        (0..TOTAL).map(updated_iso).collect();
    // Index 22 (recently ended) sits between index 5 and index 6 in updated_at recency.
    fixture_updated[22] = "2026-12-01T00:00:05.500Z".to_owned();
    // Index 23 (expired ended, >24h) has the newest updated_at of all tasks.
    fixture_updated[23] = "2026-12-01T00:01:00.000Z".to_owned();

    // Phase 1: create 24 Main-owned tasks sharing one exact title via real chat_start tool.
    let dir = tempfile::tempdir().unwrap();
    let main_queue = Arc::new(Mutex::new(VecDeque::new()));
    let work_steps = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let seq = AtomicUsize::new(0);
    let notify = Arc::new(Notify::new());
    let stream1 = {
        let main_queue = main_queue.clone();
        let work_steps = work_steps.clone();
        let notify = notify.clone();
        stream_fn(move |m, _ctx, opts| {
            let session = opts.session_id.clone().unwrap_or_default();
            let content = if session.starts_with("chat/") {
                main_queue
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| vec![Content::text("继续")])
            } else {
                let key =
                    session.split('/').nth(1).unwrap_or("unknown").to_owned();
                if session.starts_with("work/") {
                    let step = {
                        let mut map = work_steps.lock().unwrap();
                        let entry = map.entry(key.clone()).or_insert(0);
                        let cur = *entry;
                        *entry += 1;
                        cur
                    };
                    let file = format!("out_{key}.md");
                    match step {
                        0 => call(
                            "write",
                            json!({"name": file, "content": format!("# 专属文件 {key}\n")}),
                        ),
                        1 => call(
                            "execute_action",
                            json!({"action_name":"core:show_file","json_args":{"path": file}}),
                        ),
                        _ => vec![Content::text(format!("草稿 {key}"))],
                    }
                } else {
                    vec![Content::tool_call(
                        "rep",
                        "say",
                        json!({"text": format!("交付答案-{key}-{}", "汉".repeat(230)), "complete": true}),
                    )]
                }
            };
            emit_blocks(m, content, &seq, &notify)
        })
    };
    let h = Harness::open(dir.path(), OWNER, local_model(), stream1).unwrap();
    for b in 0..6usize {
        for k in 0..4usize {
            let idx = b * 4 + k;
            main_queue.lock().unwrap().push_back(call(
                "chat_start",
                json!({"title": TITLE, "brief": format!("第 {idx} 号独立目标简报")}),
            ));
        }
        main_queue
            .lock()
            .unwrap()
            .push_back(vec![Content::text("本批已交办")]);
        let input_id = h.submit(&format!("交办第 {b} 批任务")).unwrap();
        wait_snap(&h, &notify, "batch turn done", |s| {
            s.messages
                .iter()
                .any(|m| m.id == input_id && m.status == "done")
        })
        .await;
    }
    let done_snap = wait_snap(&h, &notify, "all 24 delivered", |s| {
        s.tasks.len() == TOTAL
            && s.tasks.iter().filter(|t| t.status == "done").count() == TOTAL
    })
    .await;
    assert_eq!(done_snap.tasks.len(), TOTAL);
    drop(h);

    // Locate workspace SQLite file and arrange deterministic statuses/recency/ended_at.
    let db_path = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.join("chats.sqlite3").is_file())
        .map(|p| p.join("chats.sqlite3"))
        .unwrap_or_else(|| dir.path().join("chats.sqlite3"));
    let conn = open_closed_store(&db_path);
    let ids: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT id FROM task_chat ORDER BY rowid")
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(ids.len(), TOTAL, "all 24 same-title tasks persisted");

    let mut fixture_preview_text = HashMap::new();
    for (i, id) in ids.iter().enumerate() {
        fixture_preview_text
            .insert(id.clone(), format!("交付答案-{id}-{}", "汉".repeat(230)));
        if i < ACTIVE_COUNT {
            conn.execute(
                "UPDATE task_chat SET body = json_set(json_remove(body,'$.ended_at'),'$.status','paused','$.updated_at',?1,'$.report',?2) WHERE id=?3",
                params![fixture_updated[i], format!("未复核或非资格草稿-{id}"), id],
            )
            .unwrap();
        } else if i == 22 {
            conn.execute(
                "UPDATE task_chat SET body = json_set(body,'$.status','done','$.ended_at',strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hours'),'$.updated_at',?1,'$.report',?2) WHERE id=?3",
                params![fixture_updated[i], format!("近期结束未复核草稿-{id}"), id],
            )
            .unwrap();
        } else {
            conn.execute(
                "UPDATE task_chat SET body = json_set(body,'$.status','done','$.ended_at',strftime('%Y-%m-%dT%H:%M:%fZ','now','-48 hours'),'$.updated_at',?1,'$.report',?2) WHERE id=?3",
                params![fixture_updated[i], format!("过期已结束未复核草稿-{id}"), id],
            )
            .unwrap();
        }
    }
    drop(conn);

    // Expected preview candidates: non-ended (0..22) or ended within 24h (index 22);
    // expired ended (index 23, 48h ago) is excluded from preview eligibility.
    let expected_preview = |matched: &[usize]| -> BTreeSet<String> {
        let ms_of = |i: usize| -> i64 {
            let s = &fixture_updated[i];
            let minute: i64 = s[14..16].parse().unwrap();
            let second: i64 = s[17..19].parse().unwrap();
            let millis: i64 = s[20..23].parse().unwrap();
            (minute * 60 + second) * 1000 + millis
        };
        let mut pool: Vec<usize> =
            matched.iter().copied().filter(|&i| i != 23).collect();
        pool.sort_by(|&a, &b| ms_of(b).cmp(&ms_of(a)).then_with(|| b.cmp(&a)));
        pool.truncate(20);
        pool.into_iter().map(|i| ids[i].clone()).collect()
    };
    let all_indices: Vec<usize> = (0..TOTAL).collect();
    let active_indices: Vec<usize> = (0..ACTIVE_COUNT).collect();
    let non_expired_indices: Vec<usize> = (0..=22).collect();

    // Phase 2: exercise real Main tool entry chat_list and chat_read after reopen.
    let main_steps3 = Arc::new(Mutex::new(VecDeque::<Vec<Content>>::new()));
    let results3 = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seq3 = AtomicUsize::new(0);
    let notify3 = Arc::new(Notify::new());
    let stream3 = {
        let main_steps3 = main_steps3.clone();
        let results3 = results3.clone();
        let notify3 = notify3.clone();
        stream_fn(move |m, ctx, opts| {
            let session = opts.session_id.clone().unwrap_or_default();
            let content = if session.starts_with("chat/") {
                if let Some(Message::ToolResult(r)) = ctx.messages.last() {
                    results3.lock().unwrap().push((
                        r.tool_name.clone(),
                        Content::text_only(&r.content, ""),
                    ));
                }
                main_steps3
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| vec![Content::text("查询完毕")])
            } else {
                vec![Content::text("无需执行")]
            };
            emit_blocks(m, content, &seq3, &notify3)
        })
    };
    let h2 = Harness::open(dir.path(), OWNER, local_model(), stream3).unwrap();

    let enqueue_turn = |name: &str, args: Value| {
        let mut q = main_steps3.lock().unwrap();
        q.push_back(call(name, args));
        q.push_back(call("say", json!({"text": "已查询", "kind": "answer"})));
    };

    let queries = [
        ("default", json!({}), active_indices.clone()),
        (
            "recentlyEnded",
            json!({"recentlyEnded": true}),
            non_expired_indices.clone(),
        ),
        (
            "includeEnded",
            json!({"includeEnded": true}),
            all_indices.clone(),
        ),
        (
            "statusEndedOverridesRecentlyEnded",
            json!({"status": "ended", "recentlyEnded": true}),
            vec![22, 23],
        ),
    ];
    for (label, args, matched_set) in queries {
        let before = results3.lock().unwrap().len();
        enqueue_turn("chat_list", args);
        let input_id = h2.submit(&format!("执行 {label} 查询")).unwrap();
        wait_snap(&h2, &notify3, "query turn done", |s| {
            s.messages
                .iter()
                .any(|m| m.id == input_id && m.status == "done")
        })
        .await;
        let raw_text = results3.lock().unwrap()[before..]
            .iter()
            .find(|(name, _)| name == "chat_list")
            .map(|(_, raw)| raw.clone())
            .expect("chat_list tool result recorded");
        let expected_ids: Vec<String> =
            matched_set.iter().map(|&i| ids[i].clone()).collect();
        let expected_prev = expected_preview(&matched_set);
        assert_list_rows(
            label,
            &raw_text,
            &expected_ids,
            &expected_prev,
            &fixture_preview_text,
        );
    }

    // Duplicate-name isolation via chat_read on two same-title tasks far apart.
    for &idx in &[0usize, 23usize] {
        let before = results3.lock().unwrap().len();
        enqueue_turn("chat_read", json!({"chatId": ids[idx]}));
        let input_id = h2.submit(&format!("读取同名任务 {idx}")).unwrap();
        wait_snap(&h2, &notify3, "read turn done", |s| {
            s.messages
                .iter()
                .any(|m| m.id == input_id && m.status == "done")
        })
        .await;
        let raw = results3.lock().unwrap()[before..]
            .iter()
            .find(|(name, _)| name == "chat_read")
            .map(|(_, raw)| raw.clone())
            .expect("chat_read tool result recorded");
        let row: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(row["id"], json!(ids[idx]), "chat_read resolves exact id");
        assert!(row["status"].is_string(), "chat_read retains status: {row}");
        assert_eq!(row["title"], json!(TITLE));
        let delivered = row["delivered"]["content"].as_str().unwrap_or("");
        assert!(
            delivered.contains(&ids[idx]),
            "same-title task must read only its own delivered file: {row}"
        );
    }
    drop(h2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_task_and_message_tool_inputs_are_rejected_without_side_effects()
{
    const TITLE: &str = "契约对齐核验";

    let dir = tempfile::tempdir().unwrap();
    let main_queue = Arc::new(Mutex::new(VecDeque::<Vec<Content>>::new()));
    let results = Arc::new(Mutex::new(Vec::<(String, bool, String)>::new()));
    let report_step = Arc::new(AtomicUsize::new(0));
    let seq = AtomicUsize::new(0);
    let notify = Arc::new(Notify::new());

    let stream = {
        let main_queue = main_queue.clone();
        let results = results.clone();
        let report_step = report_step.clone();
        let notify = notify.clone();
        stream_fn(move |m, ctx, opts| {
            let session = opts.session_id.clone().expect("session_id");
            let last = last_tool_result(ctx);
            let content = if session.starts_with("chat/") {
                match last {
                    None => main_queue
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("scripted main call"),
                    Some((tool, is_error, raw)) => {
                        results.lock().unwrap().push((
                            tool.clone(),
                            is_error,
                            raw,
                        ));
                        if tool == "say" {
                            vec![Content::text("done")]
                        } else {
                            call(
                                "say",
                                json!({"text": "已处理。", "kind": "answer"}),
                            )
                        }
                    }
                }
            } else if session.starts_with("work/") {
                match last.as_ref().map(|(n, _, _)| n.as_str()) {
                    None => call(
                        "write",
                        json!({"name": "align.md", "content": "# 对齐\n"}),
                    ),
                    Some("write") => call(
                        "execute_action",
                        json!({
                            "action_name": "core:show_file",
                            "json_args": {"path": "align.md"}
                        }),
                    ),
                    Some("execute_action") => {
                        vec![Content::text("草稿已准备。")]
                    }
                    other => panic!("unexpected work step {other:?}"),
                }
            } else if session.starts_with("report/") {
                let raw = user_text(ctx);
                let facts: Value = serde_json::from_str(
                    raw.trim()
                        .trim_start_matches("<task_events>")
                        .trim_end_matches("</task_events>")
                        .trim(),
                )
                .unwrap();
                let tid = facts["task"].as_str().unwrap();
                match report_step.fetch_add(1, Ordering::SeqCst) {
                    // Attempt 0: legacy Report chat_send keys must be rejected.
                    0 => call(
                        "chat_send",
                        json!({"task": tid, "message": "旧键返修不得生效"}),
                    ),
                    // Attempt 1 (after chat_resume with task): aligned chatId + text succeeds.
                    1 => call(
                        "chat_send",
                        json!({"chatId": tid, "text": "补齐校验说明"}),
                    ),
                    // Attempt 2 (rev 2): approve delivery.
                    2 => call(
                        "say",
                        json!({"text": "已交付修订版。", "complete": true}),
                    ),
                    // Attempt 3 (task 2): fail with legacy keys so task 2 stays interrupted for chat_stop check.
                    _ => call(
                        "chat_send",
                        json!({"task": tid, "message": "旧键返修二"}),
                    ),
                }
            } else {
                panic!("unexpected session {session}");
            };
            emit_blocks(m, content, &seq, &notify)
        })
    };

    let h =
        Harness::open(dir.path(), "a1-legacy-reject", local_model(), stream)
            .unwrap();

    // 1. Start task 1: Report step 0 sends legacy {task, message} and must fail without side effects.
    main_queue.lock().unwrap().push_back(call(
        "chat_start",
        json!({"title": TITLE, "brief": "核验工具输入契约"}),
    ));
    let start_in = h.submit("开始核验任务").unwrap();
    let after_legacy_report =
        wait_snap(&h, &notify, "legacy report chat_send interrupted", |s| {
            s.messages
                .iter()
                .any(|m| m.id == start_in && m.status == "done")
                && s.tasks.iter().any(|t| t.status == "interrupted")
        })
        .await;
    let tid = after_legacy_report.tasks[0].id.clone();
    assert_eq!(after_legacy_report.tasks[0].revision, 1);
    assert!(after_legacy_report.tasks[0].feedback.is_empty());
    assert!(
        after_legacy_report
            .messages
            .iter()
            .all(|m| m.assets.is_empty()),
        "rejected Report chat_send must not deliver"
    );

    // 2. While task 1 is interrupted, reject every legacy or dual-key Main tool input.
    let invalid_main_calls = [
        ("chat_read 旧 task", "chat_read", json!({"task": tid})),
        (
            "chat_read 混传双键",
            "chat_read",
            json!({"chatId": tid, "task": tid}),
        ),
        (
            "chat_update 旧 task",
            "chat_update",
            json!({"task": tid, "name": "不应改名"}),
        ),
        (
            "chat_update 混传双键",
            "chat_update",
            json!({"chatId": tid, "task": tid, "name": "不应双轨改名"}),
        ),
        (
            "chat_send 旧 task+message",
            "chat_send",
            json!({"task": tid, "message": "旧键修订"}),
        ),
        (
            "chat_send 混传 message",
            "chat_send",
            json!({"chatId": tid, "message": "混传旧文本键"}),
        ),
        (
            "chat_send 混传 task",
            "chat_send",
            json!({"chatId": tid, "text": "混传旧任务键", "task": tid}),
        ),
        ("chat_stop 旧 task", "chat_stop", json!({"task": tid})),
        (
            "chat_stop 混传双键",
            "chat_stop",
            json!({"chatId": tid, "task": tid}),
        ),
        (
            "chat_resume 误传 chatId",
            "chat_resume",
            json!({"chatId": tid}),
        ),
    ];

    for (label, tool, args) in invalid_main_calls {
        main_queue.lock().unwrap().push_back(call(tool, args));
        let bad_in = h.submit(label).unwrap();
        let snap = wait_snap(&h, &notify, label, |s| {
            s.messages.iter().any(|m| {
                m.id == bad_in
                    && matches!(m.status.as_str(), "done" | "interrupted")
            })
        })
        .await;
        let msg = snap.messages.iter().find(|m| m.id == bad_in).unwrap();
        assert_eq!(
            msg.status, "interrupted",
            "{label}: invalid {tool} must be rejected"
        );
        assert!(
            !snap
                .messages
                .iter()
                .any(|m| m.reply_to.as_deref() == Some(bad_in.as_str())),
            "{label}: rejected {tool} must not publish a reply"
        );
        let task = snap.tasks.iter().find(|t| t.id == tid).unwrap();
        assert_eq!(task.title, TITLE, "{label}: title mutated");
        assert_eq!(task.status, "interrupted", "{label}: status mutated");
        assert_eq!(task.revision, 1, "{label}: revision mutated");
        assert!(task.feedback.is_empty(), "{label}: feedback mutated");
    }

    // 3. chat_resume still accepts task -> Report step 1 succeeds with chatId + text -> rev 2 done.
    main_queue
        .lock()
        .unwrap()
        .push_back(call("chat_resume", json!({"task": tid})));
    let resume_in = h.submit("继续复核").unwrap();
    // Resuming review and reporting the revised work occupy separate
    // batch windows (10 s minimum gap). Check both transitions independently.
    let revised = wait_snap(&h, &notify, "resume dispatched rev2", |s| {
        s.messages
            .iter()
            .any(|m| m.id == resume_in && m.status == "done")
            && s.tasks.iter().any(|t| t.id == tid && t.revision == 2)
    })
    .await;
    assert_eq!(
        revised.tasks.iter().find(|t| t.id == tid).unwrap().feedback,
        vec!["补齐校验说明"]
    );
    let done_snap = wait_snap(&h, &notify, "report chat_send rev2 done", |s| {
        s.messages
            .iter()
            .any(|m| m.id == resume_in && m.status == "done")
            && s.tasks
                .iter()
                .any(|t| t.id == tid && t.revision == 2 && t.status == "done")
    })
    .await;
    let task1 = done_snap.tasks.iter().find(|t| t.id == tid).unwrap();
    assert_eq!(task1.feedback, vec!["补齐校验说明"]);

    // 4. Valid chat_stop with chatId stops an interrupted task and preserves id/status receipt.
    main_queue.lock().unwrap().push_back(call(
        "chat_start",
        json!({"title": "待叫停任务", "brief": "核验 chat_stop"}),
    ));
    let start2 = h.submit("再开一项待叫停任务").unwrap();
    let snap2 = wait_snap(&h, &notify, "task2 interrupted", |s| {
        s.messages
            .iter()
            .any(|m| m.id == start2 && m.status == "done")
            && s.tasks
                .iter()
                .any(|t| t.title == "待叫停任务" && t.status == "interrupted")
    })
    .await;
    let tid2 = snap2
        .tasks
        .iter()
        .find(|t| t.title == "待叫停任务")
        .unwrap()
        .id
        .clone();

    let before_stop = results.lock().unwrap().len();
    main_queue
        .lock()
        .unwrap()
        .push_back(call("chat_stop", json!({"chatId": tid2})));
    let stop_in = h.submit("停止待叫停任务").unwrap();
    let after_stop = wait_snap(&h, &notify, "task2 stopped", |s| {
        s.messages
            .iter()
            .any(|m| m.id == stop_in && m.status == "done")
            && s.tasks
                .iter()
                .any(|t| t.id == tid2 && t.status == "stopped")
    })
    .await;
    let stop_raw = results.lock().unwrap()[before_stop..]
        .iter()
        .find(|(n, err, _)| n == "chat_stop" && !*err)
        .map(|(_, _, raw)| raw.clone())
        .expect("chat_stop receipt");
    let stop_json: Value = serde_json::from_str(&stop_raw).unwrap();
    assert_eq!(stop_json["id"], json!(tid2));
    assert_eq!(stop_json["status"], json!("stopped"));
    assert_eq!(
        after_stop
            .tasks
            .iter()
            .find(|t| t.id == tid2)
            .unwrap()
            .status,
        "stopped"
    );
    drop(h);
}

async fn run_main_script(
    h: &Harness,
    queue: &Arc<Mutex<VecDeque<Vec<Content>>>>,
    notify: &Arc<Notify>,
    label: &str,
    steps: Vec<Vec<Content>>,
    ack: bool,
) -> (Snapshot, String) {
    {
        let mut q = queue.lock().unwrap();
        q.clear();
        q.extend(steps);
        if ack {
            q.push_back(call(
                "say",
                json!({"text":"已处理计划配置。","kind":"acknowledgement"}),
            ));
        }
        q.push_back(vec![Content::text("done")]);
    }
    let input_id = h.submit(label).unwrap();
    let snap = wait_snap(h, notify, label, |s| {
        s.messages.iter().any(|m| {
            m.id == input_id
                && matches!(m.status.as_str(), "done" | "interrupted")
        })
    })
    .await;
    queue.lock().unwrap().clear();
    (snap, input_id)
}

fn tool_json(
    results: &[(String, bool, String)],
    from_idx: usize,
    name: &str,
) -> Value {
    let raw = results[from_idx..]
        .iter()
        .find(|(n, err, _)| n == name && !*err)
        .map(|(_, _, raw)| raw.as_str())
        .unwrap_or_else(|| panic!("missing ok {name} result"));
    serde_json::from_str(raw).unwrap()
}

fn assert_utc_run_string(view: &Value) {
    let next = view["nextRunAt"]
        .as_str()
        .unwrap_or_else(|| panic!("missing nextRunAt UTC string: {view}"));
    assert!(
        next.len() == 24 && next.ends_with('Z') && next.contains('T'),
        "nextRunAt must be a UTC time string: {next}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheduled_chat_tools_save_only_read_update_clear_and_fail_atomically()
{
    const SECRET: &str = "私密周期指令-NEVER-LEAK-A4C2";
    let dir = tempfile::tempdir().unwrap();
    let queue = Arc::new(Mutex::new(VecDeque::<Vec<Content>>::new()));
    let results = Arc::new(Mutex::new(Vec::<(String, bool, String)>::new()));
    let work_calls = Arc::new(AtomicUsize::new(0));
    let seq = AtomicUsize::new(0);
    let notify = Arc::new(Notify::new());

    let stream = {
        let queue = queue.clone();
        let results = results.clone();
        let work_calls = work_calls.clone();
        let notify = notify.clone();
        stream_fn(move |m, ctx, opts| {
            let session = opts.session_id.clone().unwrap_or_default();
            if session.starts_with("work/") {
                work_calls.fetch_add(1, Ordering::SeqCst);
                return emit_blocks(
                    m,
                    vec![Content::text("不应执行的Work")],
                    &seq,
                    &notify,
                );
            }
            if session.starts_with("report/") {
                return emit_blocks(
                    m,
                    vec![Content::text("done")],
                    &seq,
                    &notify,
                );
            }
            if let Some(Message::ToolResult(r)) = ctx.messages.last() {
                results.lock().unwrap().push((
                    r.tool_name.clone(),
                    r.is_error,
                    Content::text_only(&r.content, ""),
                ));
            }
            let content = queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| vec![Content::text("done")]);
            emit_blocks(m, content, &seq, &notify)
        })
    };
    let h = Harness::open(dir.path(), "a4c2-sched-pi", local_model(), stream)
        .unwrap();

    // 1. Real chat_start with schedule: saved only, same-delegation resend deduped,
    // conflicting immediate/changed-schedule retries refused without side effects.
    let sched_args = json!({
        "depth":"standard",
        "title": "每日日报",
        "brief": "整理每日日报",
        "schedule": {
            "at": "9:00",
            "tzid": "UTC",
            "days": ["wed", "mon"],
            "brief": SECRET,
            "report": "when_it_matters"
        }
    });
    let before = results.lock().unwrap().len();
    let (snap, _) = run_main_script(
        &h,
        &queue,
        &notify,
        "带计划新建任务",
        vec![
            call("chat_start", sched_args.clone()),
            call("chat_start", sched_args),
            call(
                "chat_start",
                json!({"title": "每日日报", "brief": "整理每日日报"}),
            ),
            call(
                "chat_start",
                json!({
                    "title": "每日日报",
                    "brief": "整理每日日报",
                    "depth":"standard", "schedule": {"at": "18:00", "tzid": "UTC"}
                }),
            ),
        ],
        true,
    )
    .await;
    assert_eq!(snap.tasks.len(), 1, "resend must not duplicate task");
    assert_eq!(snap.tasks[0].status, "paused");
    assert_eq!(snap.tasks[0].revision, 1);
    assert_eq!(snap.tasks[0].received, 0);
    let tid = snap.tasks[0].id.clone();
    {
        let r = results.lock().unwrap();
        let starts: Vec<&(String, bool, String)> = r[before..]
            .iter()
            .filter(|(n, err, _)| n == "chat_start" && !*err)
            .collect();
        assert_eq!(
            starts.len(),
            4,
            "all four chat_start calls answered: {starts:?}"
        );
        let first: Value = serde_json::from_str(&starts[0].2).unwrap();
        let second: Value = serde_json::from_str(&starts[1].2).unwrap();
        let as_immediate: Value = serde_json::from_str(&starts[2].2).unwrap();
        let diff_sched: Value = serde_json::from_str(&starts[3].2).unwrap();
        assert_eq!(first["id"], json!(tid));
        assert_eq!(second["id"], json!(tid));
        assert_eq!(first["scheduleSaved"], json!(true));
        assert_eq!(first["executionAuthorized"], json!(false));
        assert_eq!(first["schedule"]["at"], "09:00");
        assert_eq!(first["status"], json!("paused"));
        let next = first["next"].as_str().unwrap();
        assert!(next.contains("Nothing was started"));
        assert!(next.contains("separate independent execution authorization"));
        assert!(next.contains("Main reviews every authorized run"));
        assert!(next.contains(
            "only for completed no-change plain-text reply_in_chat runs"
        ));
        assert!(next.contains("never promise silence for file deliverables, waits, approvals, or format changes"));
        for conflict in [&as_immediate, &diff_sched] {
            assert_eq!(conflict["applied"], json!(false));
            assert_eq!(conflict["error"], json!("schedule_conflict"));
            assert_eq!(conflict["task"], json!(tid));
        }
    }
    assert_eq!(work_calls.load(Ordering::SeqCst), 0);

    // 2. Original task list & read expose schedule_view: nextRunAt UTC string, brief only on read.
    let before = results.lock().unwrap().len();
    run_main_script(
        &h,
        &queue,
        &notify,
        "读取计划",
        vec![
            call("chat_list", json!({})),
            call("chat_read", json!({"chatId": tid})),
        ],
        true,
    )
    .await;
    {
        let r = results.lock().unwrap();
        let list_raw = &r[before..]
            .iter()
            .find(|(n, err, _)| n == "chat_list" && !*err)
            .unwrap()
            .2;
        assert!(!list_raw.contains(SECRET), "list must never leak brief");
        let rows: Vec<Value> = serde_json::from_str(list_raw).unwrap();
        let row = rows.iter().find(|x| x["id"] == json!(tid)).unwrap();
        assert_eq!(row["status"], json!("paused"));
        assert_eq!(row["schedule"]["at"], "09:00");
        assert_eq!(row["schedule"]["tzid"], "UTC");
        assert_eq!(row["schedule"]["days"], json!(["mon", "wed"]));
        assert_eq!(row["schedule"]["report"], "when_it_matters");
        assert!(row["schedule"].get("brief").is_none());
        assert_utc_run_string(&row["schedule"]);

        let read = tool_json(&r, before, "chat_read");
        assert_eq!(read["id"], json!(tid));
        assert_eq!(read["schedule"]["brief"], SECRET);
        assert_utc_run_string(&read["schedule"]);
    }

    // 3. Mixed name/note + schedule update is atomic, inherits tzid & brief.
    let before = results.lock().unwrap().len();
    run_main_script(
        &h,
        &queue,
        &notify,
        "更新计划并改名",
        vec![
            call(
                "chat_update",
                json!({"chatId": tid, "name": "周报改名", "note": "私注保留",
                    "schedule": {"at": "10:30", "days": ["fri"]}}),
            ),
            call("chat_read", json!({"chatId": tid})),
        ],
        true,
    )
    .await;
    {
        let r = results.lock().unwrap();
        let upd = tool_json(&r, before, "chat_update");
        assert_eq!(upd["title"], "周报改名");
        assert_eq!(upd["schedule"]["at"], "10:30");
        assert_eq!(upd["schedule"]["tzid"], "UTC");
        assert_eq!(upd["schedule"]["days"], json!(["fri"]));
        assert_eq!(upd["executionAuthorized"], json!(false));
        assert!(upd["schedule"].get("brief").is_none());
        let read = tool_json(&r, before, "chat_read");
        assert_eq!(read["note"], "私注保留");
        assert_eq!(read["schedule"]["brief"], SECRET);
        assert_eq!(read["status"], json!("paused"));
    }

    // 4. tzid null resets to floating system-local; nextRunAt is still a UTC string.
    let before = results.lock().unwrap().len();
    run_main_script(
        &h,
        &queue,
        &notify,
        "重置浮动时区",
        vec![
            call(
                "chat_update",
                json!({"chatId": tid, "schedule": {"at": "11:00", "tzid": null, "report": "every_run"}}),
            ),
            call("chat_read", json!({"chatId": tid})),
        ],
        true,
    )
    .await;
    {
        let r = results.lock().unwrap();
        let read = tool_json(&r, before, "chat_read");
        assert_eq!(read["schedule"]["at"], "11:00");
        assert!(read["schedule"].get("tzid").is_none());
        assert_eq!(read["schedule"]["report"], "every_run");
        assert_utc_run_string(&read["schedule"]);
    }

    // 5. schedule:null on chat_update removes schedule atomically with name change.
    let before = results.lock().unwrap().len();
    run_main_script(
        &h,
        &queue,
        &notify,
        "移除计划",
        vec![
            call(
                "chat_update",
                json!({"chatId": tid, "name": "已移除计划", "schedule": null}),
            ),
            call("chat_read", json!({"chatId": tid})),
        ],
        true,
    )
    .await;
    {
        let r = results.lock().unwrap();
        let read = tool_json(&r, before, "chat_read");
        assert_eq!(read["title"], "已移除计划");
        assert!(read.get("schedule").is_none());
        assert_eq!(read["status"], json!("paused"));
    }

    // Re-save a schedule (without brief) so failed mixed patches must leave it untouched,
    // and verify clearing with null erased the prior private SECRET brief.
    let before = results.lock().unwrap().len();
    let (resave_snap, resave_id) = run_main_script(
        &h,
        &queue,
        &notify,
        "重新保存计划",
        vec![call(
            "chat_update",
            json!({"chatId": tid, "schedule": {"at": "09:30", "tzid": "UTC"}}),
        )],
        true,
    )
    .await;
    assert_eq!(
        resave_snap
            .messages
            .iter()
            .find(|m| m.id == resave_id)
            .unwrap()
            .status,
        "done"
    );
    {
        let r = results.lock().unwrap();
        let resaved = tool_json(&r, before, "chat_update");
        assert_eq!(resaved["schedule"]["at"], "09:30");
        assert_eq!(resaved["schedule"]["tzid"], "UTC");
    }

    let invalid_cases = [
        (
            "坏时间混合改名",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "note": "原子坏注", "schedule": {"at": "25:00"}}),
        ),
        (
            "Cron字符串at",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "schedule": {"at": "0 9 * * *"}}),
        ),
        (
            "Cron字段",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "schedule": {"at": "09:00", "cron": "0 9 * * *"}}),
        ),
        (
            "固定偏移时区",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "schedule": {"at": "09:00", "tzid": "+08:00"}}),
        ),
        (
            "非法星期",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "schedule": {"at": "09:00", "days": ["monday"]}}),
        ),
        (
            "非法回报策略",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "schedule": {"at": "09:00", "report": "never"}}),
        ),
        (
            "归档与计划冲突",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "archived": true, "schedule": {"at": "12:00", "tzid": "UTC"}}),
        ),
        (
            "搁置与计划冲突",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "putOff": true, "schedule": {"at": "12:00"}}),
        ),
        (
            "update拒绝null说明",
            "chat_update",
            json!({"chatId": tid, "name": "原子坏名", "schedule": {"at": "09:30", "brief": null}}),
        ),
        (
            "start不接受null计划",
            "chat_start",
            json!({"title": "空计划", "brief": "空计划", "schedule": null}),
        ),
        (
            "start拒绝null说明",
            "chat_start",
            json!({"title": "空说明", "brief": "空说明", "schedule": {"at": "09:00", "brief": null}}),
        ),
        (
            "start拒绝坏时区计划",
            "chat_start",
            json!({"title": "坏时区", "brief": "坏时区", "schedule": {"at": "09:00", "tzid": "UTC+8"}}),
        ),
    ];
    for (label, tool, args) in invalid_cases {
        let before_bad = results.lock().unwrap().len();
        let (snap, input_id) = run_main_script(
            &h,
            &queue,
            &notify,
            label,
            vec![call(tool, args)],
            false,
        )
        .await;
        let msg = snap
            .messages
            .iter()
            .find(|m| m.id == input_id)
            .expect("input message in snapshot");
        assert_eq!(
            msg.status, "interrupted",
            "{label}: invalid schedule input must reject the turn"
        );
        assert!(
            !snap
                .messages
                .iter()
                .any(|m| m.reply_to.as_deref() == Some(input_id.as_str())),
            "{label}: rejected call must not publish a reply"
        );
        assert_eq!(
            snap.tasks.len(),
            1,
            "{label}: rejected call must create nothing"
        );
        assert_eq!(
            work_calls.load(Ordering::SeqCst),
            0,
            "{label}: rejected call must not launch work"
        );
        assert!(
            results.lock().unwrap()[before_bad..]
                .iter()
                .all(|(_, is_err, _)| *is_err),
            "{label}: rejected call must not yield a success receipt"
        );
    }

    // Verify zero partial writes and no side effects from any rejected call.
    let before = results.lock().unwrap().len();
    let (final_snap, _) = run_main_script(
        &h,
        &queue,
        &notify,
        "复核原子性",
        vec![call("chat_read", json!({"chatId": tid}))],
        true,
    )
    .await;
    assert_eq!(
        final_snap.tasks.len(),
        1,
        "failed chat_start must create nothing"
    );
    {
        let r = results.lock().unwrap();
        let read = tool_json(&r, before, "chat_read");
        assert_eq!(read["title"], "已移除计划");
        assert_eq!(read["note"], "私注保留");
        assert_eq!(read["archived"], json!(false));
        assert_eq!(read["status"], json!("paused"));
        assert_eq!(read["revision"], json!(1));
        assert_eq!(read["schedule"]["at"], "09:30");
        assert_eq!(read["schedule"]["tzid"], "UTC");
        assert_eq!(read["schedule"]["brief"], "整理每日日报");
        assert_ne!(read["schedule"]["brief"], SECRET);
    }
    assert_eq!(
        work_calls.load(Ordering::SeqCst),
        0,
        "scheduled tasks must never auto-execute"
    );

    // 6. Same-source ordinary immediate start cannot be masqueraded as scheduled.
    let before = results.lock().unwrap().len();
    let (imm_snap, _) = run_main_script(
        &h,
        &queue,
        &notify,
        "普通立即委托防冒充",
        vec![
            call(
                "chat_start",
                json!({"title": "立即摘要", "brief": "立刻整理摘要"}),
            ),
            call(
                "chat_start",
                json!({
                    "title": "立即摘要",
                    "brief": "立刻整理摘要",
                    "depth":"standard", "schedule": {"at": "09:00", "tzid": "UTC"}
                }),
            ),
        ],
        true,
    )
    .await;
    assert_eq!(
        imm_snap.tasks.len(),
        2,
        "conflict must not create a third task"
    );
    let imm_id = {
        let r = results.lock().unwrap();
        let starts: Vec<&(String, bool, String)> = r[before..]
            .iter()
            .filter(|(n, err, _)| n == "chat_start" && !*err)
            .collect();
        assert_eq!(starts.len(), 2, "immediate + conflict calls answered");
        let imm: Value = serde_json::from_str(&starts[0].2).unwrap();
        let conflict: Value = serde_json::from_str(&starts[1].2).unwrap();
        assert!(
            imm.get("schedule").is_none() && imm.get("scheduleSaved").is_none()
        );
        let id = imm["id"].as_str().unwrap().to_owned();
        assert_eq!(conflict["applied"], json!(false));
        assert_eq!(conflict["error"], json!("schedule_conflict"));
        assert_eq!(conflict["task"], json!(id));
        id
    };
    let before = results.lock().unwrap().len();
    run_main_script(
        &h,
        &queue,
        &notify,
        "复核立即任务无计划",
        vec![call("chat_read", json!({"chatId": imm_id}))],
        true,
    )
    .await;
    {
        let r = results.lock().unwrap();
        let read = tool_json(&r, before, "chat_read");
        assert!(read.get("schedule").is_none());
    }
    drop(h);
}
