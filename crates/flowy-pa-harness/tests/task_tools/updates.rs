//! Controlled Pi-Rust `StreamFn` behavioral tests for `chat_update` (#895).
//! Covers exact-ID duplicate-title rename/private-note isolation and `note: null`
//! clearing, atomic rejection of invalid combinations, active-work archiving and
//! non-resuming unarchive, and timezone-qualified `putOff` wait-ID binding.

use super::*;
use flowy_pa_harness::{Input, InputKind};
use std::sync::atomic::AtomicBool;

enum WorkMode {
    CompleteDoc,
    HoldUntilCancelled {
        starts: Arc<AtomicUsize>,
        cancelled: Arc<AtomicBool>,
        cancel_notify: Arc<Notify>,
    },
    AskTwice,
}

fn context_text(ctx: &Context) -> String {
    let mut out = ctx.system_prompt.clone().unwrap_or_default();
    for msg in &ctx.messages {
        out.push('\n');
        match msg {
            Message::User(u) => match &u.content {
                Uc::Text(s) => out.push_str(s),
                Uc::Blocks(b) => out.push_str(&Content::text_only(b, "\n")),
            },
            Message::Assistant(a) => {
                out.push_str(&Content::text_only(&a.content, "\n"));
            }
            Message::ToolResult(r) => {
                out.push_str(&Content::text_only(&r.content, "\n"));
            }
        }
    }
    for tool in &ctx.tools {
        out.push('\n');
        out.push_str(&tool.name);
        out.push(' ');
        out.push_str(&tool.description);
        out.push(' ');
        out.push_str(&serde_json::to_string(&tool.parameters).unwrap());
    }
    out
}

fn list_has(rows: &Value, id: &str) -> bool {
    rows.as_array()
        .expect("chat_list array")
        .iter()
        .any(|row| row["id"] == id)
}

fn find_row<'a>(rows: &'a Value, id: &str) -> &'a Value {
    rows.as_array()
        .expect("chat_list array")
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("missing task {id} in {rows}"))
}

struct MainRig {
    pending: Arc<Mutex<VecDeque<Vec<Content>>>>,
    results: Arc<Mutex<Vec<(String, bool, String)>>>,
    non_main_contexts: Arc<Mutex<Vec<(String, String)>>>,
    notify: Arc<Notify>,
}

impl MainRig {
    fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(VecDeque::new())),
            results: Arc::new(Mutex::new(Vec::new())),
            non_main_contexts: Arc::new(Mutex::new(Vec::new())),
            notify: Arc::new(Notify::new()),
        }
    }

    fn stream(&self, mode: WorkMode) -> StreamFn {
        let pending = self.pending.clone();
        let results = self.results.clone();
        let non_main = self.non_main_contexts.clone();
        let notify = self.notify.clone();
        let seq = AtomicUsize::new(0);
        stream_fn(move |m, ctx, opts| {
            let session = opts.session_id.clone().expect("session_id");
            let last = last_tool_result(ctx);
            if session.starts_with("chat/") {
                let content = match last {
                    None => pending
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("scripted main tool call"),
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
                };
                return emit_blocks(m, content, &seq, &notify);
            }

            non_main
                .lock()
                .unwrap()
                .push((session.clone(), context_text(ctx)));

            if session.starts_with("work/") {
                match &mode {
                    WorkMode::CompleteDoc => {
                        let content = match last
                            .as_ref()
                            .map(|(n, _, _)| n.as_str())
                        {
                            None => call(
                                "write",
                                json!({
                                    "name": "out.md",
                                    "content": format!("# 产出 {session}\n"),
                                }),
                            ),
                            Some("write") => call(
                                "execute_action",
                                json!({
                                    "action_name": "core:show_file",
                                    "json_args": {"path": "out.md"},
                                }),
                            ),
                            Some("execute_action") => {
                                vec![Content::text("文档已整理。")]
                            }
                            other => panic!(
                                "unexpected work step {other:?} in {session}"
                            ),
                        };
                        return emit_blocks(m, content, &seq, &notify);
                    }
                    WorkMode::HoldUntilCancelled {
                        starts,
                        cancelled,
                        cancel_notify,
                    } => {
                        starts.fetch_add(1, Ordering::SeqCst);
                        notify.notify_waiters();
                        let (tx, rx) = make_stream();
                        let sig = opts.signal.clone();
                        let cancelled = cancelled.clone();
                        let cancel_notify = cancel_notify.clone();
                        let wake = notify.clone();
                        tokio::spawn(async move {
                            sig.cancelled().await;
                            cancelled.store(true, Ordering::SeqCst);
                            cancel_notify.notify_waiters();
                            wake.notify_waiters();
                            drop(tx);
                        });
                        return rx;
                    }
                    WorkMode::AskTwice => {
                        let prompt = if session.ends_with("/1") {
                            "第一问：请确认出发日期？"
                        } else if session.ends_with("/2") {
                            "第二问：请确认座位偏好？"
                        } else {
                            panic!("unexpected ask session {session}");
                        };
                        let content = match last {
                            None => call(
                                "ask_question",
                                json!({"questions":[{"id":"q1","type":"text","question":prompt}]}),
                            ),
                            Some(_) => vec![Content::text("等待用户答复。")],
                        };
                        return emit_blocks(m, content, &seq, &notify);
                    }
                }
            }

            if session.starts_with("report/") {
                let content = match last {
                    None => call(
                        "say",
                        json!({"text": "请查收。", "complete": true}),
                    ),
                    Some(_) => vec![Content::text("done")],
                };
                return emit_blocks(m, content, &seq, &notify);
            }

            panic!("unexpected session {session}");
        })
    }

    async fn run_tool(
        &self,
        h: &Harness,
        prompt: &str,
        tool: &str,
        args: Value,
    ) -> Value {
        let before = self.results.lock().unwrap().len();
        self.pending.lock().unwrap().push_back(call(tool, args));
        let input_id = h.submit(prompt).unwrap();
        wait_snap(h, &self.notify, prompt, |s| {
            s.messages
                .iter()
                .any(|m| m.id == input_id && m.status == "done")
        })
        .await;
        let raw = self.results.lock().unwrap()[before..]
            .iter()
            .find(|(name, is_error, _)| name == tool && !*is_error)
            .map(|(_, _, raw)| raw.clone())
            .unwrap_or_else(|| {
                panic!("{prompt}: missing successful {tool} tool result")
            });
        serde_json::from_str(&raw).unwrap_or_else(|e| {
            panic!("{prompt}: invalid JSON from {tool} ({e}): {raw}")
        })
    }

    async fn expect_rejected(
        &self,
        h: &Harness,
        prompt: &str,
        tool: &str,
        args: Value,
    ) {
        self.pending.lock().unwrap().push_back(call(tool, args));
        let input_id = h.submit(prompt).unwrap();
        let snap = wait_snap(h, &self.notify, prompt, |s| {
            s.messages.iter().any(|m| {
                m.id == input_id
                    && matches!(m.status.as_str(), "done" | "interrupted")
            })
        })
        .await;
        let msg = snap
            .messages
            .iter()
            .find(|m| m.id == input_id)
            .expect("submitted input");
        assert_eq!(
            msg.status, "interrupted",
            "{prompt}: invalid {tool} must be rejected and settle as interrupted"
        );
        assert!(
            !snap
                .messages
                .iter()
                .any(|m| m.reply_to.as_deref() == Some(input_id.as_str())),
            "{prompt}: rejected {tool} must not publish a reply"
        );
        assert!(
            self.pending.lock().unwrap().is_empty(),
            "{prompt}: pending tool call must be consumed cleanly"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_update_targets_exact_duplicate_title_id_isolates_private_note_and_clears_with_null()
 {
    const OWNER: &str = "h23-update-dup-note";
    const DUP_TITLE: &str = "周报整理";
    const RENAMED: &str = "甲组周报-定稿";
    const SECRET_NOTE: &str = "仅供主聊参考-私注绝不外泄-9482";

    let dir = tempfile::tempdir().unwrap();
    let rig = MainRig::new();
    let h = Harness::open(
        dir.path(),
        OWNER,
        local_model(),
        rig.stream(WorkMode::CompleteDoc),
    )
    .unwrap();

    let start_a = rig
        .run_tool(
            &h,
            "交办甲组周报",
            "chat_start",
            json!({"title": DUP_TITLE, "brief": "整理甲组本周进展"}),
        )
        .await;
    let a_id = start_a["id"].as_str().unwrap().to_owned();
    wait_snap(&h, &rig.notify, "task A done", |s| {
        s.tasks.iter().any(|t| t.id == a_id && t.status == "done")
    })
    .await;

    let start_b = rig
        .run_tool(
            &h,
            "交办乙组周报",
            "chat_start",
            json!({"title": DUP_TITLE, "brief": "整理乙组本周进展"}),
        )
        .await;
    let b_id = start_b["id"].as_str().unwrap().to_owned();
    assert_ne!(a_id, b_id);
    let both_done = wait_snap(&h, &rig.notify, "task B done", |s| {
        s.tasks.len() == 2 && s.tasks.iter().all(|t| t.status == "done")
    })
    .await;
    assert!(both_done.tasks.iter().all(|t| t.title == DUP_TITLE));

    // Rename and annotate only task A by exact ID; duplicate-title task B stays untouched.
    let updated = rig
        .run_tool(
            &h,
            "按精确ID更新甲组名称和私注",
            "chat_update",
            json!({"chatId": a_id, "name": RENAMED, "note": SECRET_NOTE}),
        )
        .await;
    assert_eq!(updated["id"], json!(a_id));
    assert_eq!(updated["title"], json!(RENAMED));
    assert_eq!(updated["note"], json!(SECRET_NOTE));

    let live_snap = h.snapshot().unwrap();
    assert_eq!(
        live_snap.tasks.iter().find(|t| t.id == a_id).unwrap().title,
        RENAMED
    );
    assert_eq!(
        live_snap.tasks.iter().find(|t| t.id == b_id).unwrap().title,
        DUP_TITLE
    );
    let live_json = serde_json::to_string(&live_snap).unwrap();
    let live_debug = format!("{live_snap:?}");
    assert!(
        !live_json.contains(SECRET_NOTE),
        "public Snapshot JSON must never contain private note"
    );
    assert!(
        !live_json.contains("private_note"),
        "public Snapshot JSON must never expose private_note key"
    );
    assert!(
        !live_debug.contains(SECRET_NOTE),
        "public Snapshot Debug must never contain private note"
    );

    drop(h);
    let closed_snap = Harness::read_snapshot(dir.path(), OWNER).unwrap();
    assert!(
        !serde_json::to_string(&closed_snap)
            .unwrap()
            .contains(SECRET_NOTE)
    );
    assert!(!format!("{closed_snap:?}").contains(SECRET_NOTE));

    // Reopen: Main chat_read sees updated name & note only on task A.
    let h2 = Harness::open(
        dir.path(),
        OWNER,
        local_model(),
        rig.stream(WorkMode::CompleteDoc),
    )
    .unwrap();
    let read_a = rig
        .run_tool(&h2, "重开后读取甲组", "chat_read", json!({"chatId": a_id}))
        .await;
    assert_eq!(read_a["id"], json!(a_id));
    assert_eq!(read_a["title"], json!(RENAMED));
    assert_eq!(read_a["note"], json!(SECRET_NOTE));

    let read_b = rig
        .run_tool(&h2, "重开后读取乙组", "chat_read", json!({"chatId": b_id}))
        .await;
    assert_eq!(read_b["id"], json!(b_id));
    assert_eq!(read_b["title"], json!(DUP_TITLE));
    assert!(
        read_b.get("note").is_none(),
        "same-title sibling must not receive note: {read_b}"
    );

    // Run a real Work + Report revision on task A while note is set and prove Work never sees it.
    let non_main_before = rig.non_main_contexts.lock().unwrap().len();
    let amended = rig
        .run_tool(
            &h2,
            "甲组补充下周计划",
            "chat_send",
            json!({"chatId": a_id, "text": "补充下周重点安排"}),
        )
        .await;
    assert_eq!(amended["id"], json!(a_id));
    assert_eq!(amended["revision"], json!(2));
    wait_snap(&h2, &rig.notify, "task A rev 2 done", |s| {
        s.tasks.iter().any(|t| {
            t.id == a_id
                && t.revision == 2
                && t.received == 2
                && t.status == "done"
        })
    })
    .await;

    let observed =
        rig.non_main_contexts.lock().unwrap()[non_main_before..].to_vec();
    let work_session = format!("work/{a_id}/2");
    let report_session = format!("report/{a_id}/2");
    assert!(
        observed.iter().any(|(s, _)| s == &work_session),
        "expected Work turn {work_session}"
    );
    assert!(
        observed.iter().any(|(s, _)| s == &report_session),
        "expected Report turn {report_session}"
    );
    for (session, payload) in &observed {
        assert!(
            !payload.contains(SECRET_NOTE),
            "private note leaked into {session}"
        );
    }

    // Clear private note with null and verify persistence across reopen.
    let cleared = rig
        .run_tool(
            &h2,
            "清空甲组私注",
            "chat_update",
            json!({"chatId": a_id, "note": null}),
        )
        .await;
    assert_eq!(cleared["id"], json!(a_id));
    assert_eq!(cleared["title"], json!(RENAMED));
    assert!(
        cleared.get("note").is_none(),
        "note: null must clear note: {cleared}"
    );
    drop(h2);

    let h3 = Harness::open(
        dir.path(),
        OWNER,
        local_model(),
        rig.stream(WorkMode::CompleteDoc),
    )
    .unwrap();
    let read_cleared = rig
        .run_tool(
            &h3,
            "重开后确认甲组私注已清空",
            "chat_read",
            json!({"chatId": a_id}),
        )
        .await;
    assert_eq!(read_cleared["title"], json!(RENAMED));
    assert!(
        read_cleared.get("note").is_none(),
        "cleared note must stay absent after reopen: {read_cleared}"
    );
    drop(h3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_update_rejects_invalid_combinations_atomically_without_partial_writes()
 {
    const OWNER: &str = "h23-update-atomic-reject";
    const ORIGINAL: &str = "原任务名";

    let dir = tempfile::tempdir().unwrap();
    let rig = MainRig::new();
    let h = Harness::open(
        dir.path(),
        OWNER,
        local_model(),
        rig.stream(WorkMode::CompleteDoc),
    )
    .unwrap();

    let started = rig
        .run_tool(
            &h,
            "启动原子校验任务",
            "chat_start",
            json!({"title": ORIGINAL, "brief": "生成一份简短总结"}),
        )
        .await;
    let tid = started["id"].as_str().unwrap().to_owned();
    wait_snap(&h, &rig.notify, "task done before invalid updates", |s| {
        s.tasks.iter().any(|t| t.id == tid && t.status == "done")
    })
    .await;

    let invalid_cases = [
        (
            "无等待时同时改名并putOff",
            json!({
                "chatId": tid,
                "name": "不应生效的改名一",
                "note": "不应落盘的私注",
                "putOff": true,
            }),
        ),
        (
            "同时归档与putOff冲突",
            json!({
                "chatId": tid,
                "name": "不应生效的改名二",
                "archived": true,
                "putOff": true,
            }),
        ),
        (
            "单独传putOffUntil未开putOff",
            json!({
                "chatId": tid,
                "name": "不应生效的改名三",
                "putOffUntil": "2026-12-31T18:00:00+08:00",
            }),
        ),
        (
            "非法传putOff为false",
            json!({
                "chatId": tid,
                "name": "不应生效的改名四",
                "putOff": false,
            }),
        ),
    ];

    for (label, args) in invalid_cases {
        rig.expect_rejected(&h, label, "chat_update", args).await;
        let snap = h.snapshot().unwrap();
        let task = snap.tasks.iter().find(|t| t.id == tid).unwrap();
        assert_eq!(
            task.title, ORIGINAL,
            "{label}: original title must remain unchanged"
        );
        assert_eq!(task.status, "done");
    }

    let read = rig
        .run_tool(
            &h,
            "核对拒绝后的任务状态",
            "chat_read",
            json!({"chatId": tid}),
        )
        .await;
    assert_eq!(read["title"], json!(ORIGINAL));
    assert_eq!(read["archived"], json!(false));
    assert!(read.get("note").is_none());
    assert!(read.get("putOff").is_none());
    assert!(read.get("putOffUntil").is_none());
    drop(h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_update_archive_stops_active_work_hides_from_list_and_unarchive_stays_stopped()
 {
    const OWNER: &str = "h23-update-archive";

    let dir = tempfile::tempdir().unwrap();
    let rig = MainRig::new();
    let starts = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel_notify = Arc::new(Notify::new());
    let mode = || WorkMode::HoldUntilCancelled {
        starts: starts.clone(),
        cancelled: cancelled.clone(),
        cancel_notify: cancel_notify.clone(),
    };

    let h = Harness::open(dir.path(), OWNER, local_model(), rig.stream(mode()))
        .unwrap();
    let started = rig
        .run_tool(
            &h,
            "启动持续执行任务",
            "chat_start",
            json!({"title": "长耗时整理", "brief": "持续汇总资料"}),
        )
        .await;
    let tid = started["id"].as_str().unwrap().to_owned();

    wait_snap(&h, &rig.notify, "work actively running", |s| {
        starts.load(Ordering::SeqCst) == 1
            && s.tasks.iter().any(|t| {
                t.id == tid && t.status == "running" && t.received == 1
            })
    })
    .await;

    // Archive stops active work and cancels the live worker signal.
    let archived = rig
        .run_tool(
            &h,
            "归档活动任务",
            "chat_update",
            json!({"chatId": tid, "archived": true}),
        )
        .await;
    assert_eq!(archived["id"], json!(tid));
    assert_eq!(archived["archived"], json!(true));
    assert_eq!(archived["status"], json!("stopped"));
    assert_eq!(archived["state"], json!("ended"));

    tokio::time::timeout(Duration::from_secs(5), async {
        while !cancelled.load(Ordering::SeqCst) {
            let wake = cancel_notify.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if cancelled.load(Ordering::SeqCst) {
                break;
            }
            wake.await;
        }
    })
    .await
    .expect("archiving must cancel active Work stream");

    let snap_archived = h.snapshot().unwrap();
    let task_archived =
        snap_archived.tasks.iter().find(|t| t.id == tid).unwrap();
    assert_eq!(task_archived.status, "stopped");
    assert_eq!(task_archived.received, 1);

    // Archived tasks are excluded from every chat_list view, while chat_read still works.
    for (label, query) in [
        ("归档后默认列表", json!({})),
        ("归档后含结束列表", json!({"includeEnded": true})),
        ("归档后近期结束列表", json!({"recentlyEnded": true})),
        ("归档后ended分桶", json!({"status": "ended"})),
    ] {
        let listed = rig.run_tool(&h, label, "chat_list", query).await;
        assert!(
            !list_has(&listed, &tid),
            "{label}: archived task must be hidden from chat_list: {listed}"
        );
    }
    let read_archived = rig
        .run_tool(
            &h,
            "精确读取已归档任务",
            "chat_read",
            json!({"chatId": tid}),
        )
        .await;
    assert_eq!(read_archived["archived"], json!(true));
    assert_eq!(read_archived["status"], json!("stopped"));

    // Unarchive restores list visibility (under ended views) without restarting Work.
    let unarchived = rig
        .run_tool(
            &h,
            "取消归档任务",
            "chat_update",
            json!({"chatId": tid, "archived": false}),
        )
        .await;
    assert_eq!(unarchived["id"], json!(tid));
    assert_eq!(unarchived["archived"], json!(false));
    assert_eq!(unarchived["status"], json!("stopped"));
    assert_eq!(unarchived["state"], json!("ended"));

    let default_after = rig
        .run_tool(&h, "取消归档后默认列表", "chat_list", json!({}))
        .await;
    assert!(
        !list_has(&default_after, &tid),
        "stopped unarchived task must not rejoin active default list"
    );
    let ended_after = rig
        .run_tool(
            &h,
            "取消归档后含结束列表",
            "chat_list",
            json!({"includeEnded": true}),
        )
        .await;
    let row = find_row(&ended_after, &tid);
    assert_eq!(row["archived"], json!(false));
    assert_eq!(row["status"], json!("stopped"));

    tokio::time::sleep(Duration::from_millis(50)).await;
    let snap_after = h.snapshot().unwrap();
    let task_after = snap_after.tasks.iter().find(|t| t.id == tid).unwrap();
    assert_eq!(task_after.status, "stopped");
    assert_eq!(task_after.revision, 1);
    assert_eq!(task_after.received, 1);
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "unarchiving must not resume or relaunch Work"
    );
    drop(h);

    let h2 =
        Harness::open(dir.path(), OWNER, local_model(), rig.stream(mode()))
            .unwrap();
    let read_reopen = rig
        .run_tool(
            &h2,
            "重开后确认取消归档未恢复运行",
            "chat_read",
            json!({"chatId": tid}),
        )
        .await;
    assert_eq!(read_reopen["archived"], json!(false));
    assert_eq!(read_reopen["status"], json!("stopped"));
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "reopening after unarchive must not restart stopped task"
    );
    drop(h2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_update_put_off_binds_timezone_timestamp_to_wait_id_and_never_inherits_next_wait()
 {
    const OWNER: &str = "h23-update-putoff-wait";
    const TITLE: &str = "出差行程确认";
    const UNTIL: &str = "2026-12-31T18:00:00+08:00";

    let dir = tempfile::tempdir().unwrap();
    let rig = MainRig::new();
    let h = Harness::open(
        dir.path(),
        OWNER,
        local_model(),
        rig.stream(WorkMode::AskTwice),
    )
    .unwrap();

    let started = rig
        .run_tool(
            &h,
            "帮我确认出差行程",
            "chat_start",
            json!({"title": TITLE, "brief": "确认出差日期和座位偏好"}),
        )
        .await;
    let tid = started["id"].as_str().unwrap().to_owned();

    let waiting1 = wait_snap(&h, &rig.notify, "first wait", |s| {
        s.tasks.iter().any(|t| {
            t.id == tid && t.status == "waiting" && t.waiting.is_some()
        })
    })
    .await;
    let task1 = waiting1.tasks.iter().find(|t| t.id == tid).unwrap();
    let wait1 = task1.waiting.as_ref().unwrap().wait_id.clone();
    assert_eq!(task1.revision, 1);

    let needs1 = rig
        .run_tool(
            &h,
            "延后前查待你回复",
            "chat_list",
            json!({"status": "needs_you"}),
        )
        .await;
    let needs1_row = find_row(&needs1, &tid);
    assert_eq!(needs1_row["waiting"]["wait_id"], json!(wait1));
    assert!(needs1_row.get("putOff").is_none());
    let later1 = rig
        .run_tool(
            &h,
            "延后前查稍后处理",
            "chat_list",
            json!({"status": "later"}),
        )
        .await;
    assert!(!list_has(&later1, &tid));

    // Naive timestamp without timezone must be rejected atomically even while waiting.
    rig.expect_rejected(
        &h,
        "无时区日期延后",
        "chat_update",
        json!({
            "chatId": tid,
            "name": "无时区不应生效",
            "putOff": true,
            "putOffUntil": "2026-12-31T18:00:00",
        }),
    )
    .await;
    assert_eq!(
        h.snapshot()
            .unwrap()
            .tasks
            .iter()
            .find(|t| t.id == tid)
            .unwrap()
            .title,
        TITLE
    );

    // Valid timezone-qualified ISO-8601 binds putOff strictly to wait1.
    let deferred = rig
        .run_tool(
            &h,
            "延后当前等待至含时区时间",
            "chat_update",
            json!({"chatId": tid, "putOff": true, "putOffUntil": UNTIL}),
        )
        .await;
    assert_eq!(deferred["id"], json!(tid));
    assert_eq!(deferred["state"], json!("later"));
    assert_eq!(deferred["putOff"], json!(true));
    assert_eq!(deferred["putOffWaitId"], json!(wait1));
    assert_eq!(deferred["putOffUntil"], json!(UNTIL));
    assert_eq!(deferred["waiting"]["wait_id"], json!(wait1));

    let later_after = rig
        .run_tool(
            &h,
            "延后后查稍后处理",
            "chat_list",
            json!({"status": "later"}),
        )
        .await;
    let later_row = find_row(&later_after, &tid);
    assert_eq!(later_row["putOff"], json!(true));
    assert_eq!(later_row["putOffWaitId"], json!(wait1));
    assert_eq!(later_row["putOffUntil"], json!(UNTIL));
    let needs_after = rig
        .run_tool(
            &h,
            "延后后查待你回复",
            "chat_list",
            json!({"status": "needs_you"}),
        )
        .await;
    assert!(!list_has(&needs_after, &tid));

    // Reopen preserves wait1's putOff binding.
    drop(h);
    let h2 = Harness::open(
        dir.path(),
        OWNER,
        local_model(),
        rig.stream(WorkMode::AskTwice),
    )
    .unwrap();
    let read_deferred = rig
        .run_tool(
            &h2,
            "重开后读取延后绑定",
            "chat_read",
            json!({"chatId": tid}),
        )
        .await;
    assert_eq!(read_deferred["state"], json!("later"));
    assert_eq!(read_deferred["putOff"], json!(true));
    assert_eq!(read_deferred["putOffWaitId"], json!(wait1));
    assert_eq!(read_deferred["putOffUntil"], json!(UNTIL));

    // Answer wait1 via public input_submit; Work enters a fresh wait2 which must not inherit putOff.
    h2.input_submit(Input {
        input_id: uuid::Uuid::now_v7().to_string(),
        task_id: Some(tid.clone()),
        expected_revision: Some(task1.revision.to_string()),
        kind: InputKind::Message,
        text: "下周一上午出发".to_owned(),
        upload_ids: vec![],
        wait_id: Some(wait1.clone()),
    })
    .unwrap();

    let waiting2 = wait_snap(&h2, &rig.notify, "second wait", |s| {
        s.tasks.iter().any(|t| {
            t.id == tid
                && t.revision == 2
                && t.status == "waiting"
                && t.waiting.as_ref().is_some_and(|w| w.wait_id != wait1)
        })
    })
    .await;
    let task2 = waiting2.tasks.iter().find(|t| t.id == tid).unwrap();
    let wait2 = task2.waiting.as_ref().unwrap().wait_id.clone();
    assert_ne!(wait2, wait1, "second wait must allocate a fresh wait_id");

    let read2 = rig
        .run_tool(
            &h2,
            "读取新一轮等待状态",
            "chat_read",
            json!({"chatId": tid}),
        )
        .await;
    assert_eq!(read2["status"], json!("waiting"));
    assert_eq!(read2["state"], json!("needs_you"));
    assert_eq!(read2["waiting"]["wait_id"], json!(wait2));
    assert!(
        read2.get("putOff").is_none(),
        "new wait must not inherit putOff: {read2}"
    );
    assert!(read2.get("putOffWaitId").is_none());
    assert!(read2.get("putOffUntil").is_none());

    let needs2 = rig
        .run_tool(
            &h2,
            "新一轮等待查待你回复",
            "chat_list",
            json!({"status": "needs_you"}),
        )
        .await;
    let needs2_row = find_row(&needs2, &tid);
    assert_eq!(needs2_row["waiting"]["wait_id"], json!(wait2));
    assert!(needs2_row.get("putOff").is_none());
    let later2 = rig
        .run_tool(
            &h2,
            "新一轮等待查稍后处理",
            "chat_list",
            json!({"status": "later"}),
        )
        .await;
    assert!(!list_has(&later2, &tid));
    drop(h2);
}
