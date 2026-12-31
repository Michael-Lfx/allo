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

    // 1. Main exposes chat_update with strict schema (no schedule).
    let update = tool_cap(main_turn, "chat_update")
        .expect("Main must expose chat_update");
    assert_eq!(update.2["required"], json!(["task"]));
    assert_eq!(update.2["additionalProperties"], json!(false));
    let uprops = update.2["properties"].as_object().unwrap();
    assert_eq!(uprops["task"]["type"], json!("string"));
    assert_eq!(uprops["name"]["type"], json!("string"));
    assert_eq!(uprops["note"]["type"], json!(["string", "null"]));
    assert_eq!(uprops["archived"]["type"], json!("boolean"));
    assert_eq!(uprops["putOff"]["type"], json!("boolean"));
    assert_eq!(uprops["putOffUntil"]["type"], json!("string"));
    assert!(
        !uprops.contains_key("schedule"),
        "schedule must not be exposed yet"
    );

    // 2. Main chat_list exposes includeEnded/recentlyEnded/here/status.
    let list =
        tool_cap(main_turn, "chat_list").expect("Main must expose chat_list");
    assert_eq!(list.2["additionalProperties"], json!(false));
    let lprops = list.2["properties"].as_object().unwrap();
    assert_eq!(lprops["includeEnded"]["type"], json!("boolean"));
    assert_eq!(lprops["recentlyEnded"]["type"], json!("boolean"));
    assert_eq!(lprops["here"]["type"], json!("boolean"));
    assert_eq!(
        lprops["status"]["enum"],
        json!(["needs_you", "active", "later", "ended"])
    );

    // 3. Main chat_read exposes last (1..=30) and from (>=0).
    let read =
        tool_cap(main_turn, "chat_read").expect("Main must expose chat_read");
    assert_eq!(read.2["required"], json!(["task"]));
    assert_eq!(read.2["additionalProperties"], json!(false));
    let rprops = read.2["properties"].as_object().unwrap();
    assert_eq!(rprops["task"]["type"], json!("string"));
    assert_eq!(rprops["last"]["type"], json!("integer"));
    assert_eq!(rprops["last"]["minimum"], json!(1));
    assert_eq!(rprops["last"]["maximum"], json!(30));
    assert_eq!(rprops["from"]["type"], json!("integer"));
    assert_eq!(rprops["from"]["minimum"], json!(0));

    // 4. Main card_forward exposes only cardId (required string) and optional replyTo (string).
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

    // 5. Role isolation: Work and Report never receive chat_update/chat_list/chat_read/card_forward.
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

    // 6. Trusted Main prompt stays aligned with exposed tools.
    let trusted = trusted_prefix(&main_turn.system);
    for token in [
        "chat_update",
        "includeEnded",
        "recentlyEnded",
        "putOff",
        "archived",
        "card_forward",
    ] {
        assert!(trusted.contains(token), "Main prompt missing {token}");
    }
    let _ = user_text;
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
        enqueue_turn("chat_read", json!({"task": ids[idx]}));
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
        assert_eq!(row["title"], json!(TITLE));
        let delivered = row["delivered"]["content"].as_str().unwrap_or("");
        assert!(
            delivered.contains(&ids[idx]),
            "same-title task must read only its own delivered file: {row}"
        );
    }
    drop(h2);
}
