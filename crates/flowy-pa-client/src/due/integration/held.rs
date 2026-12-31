use super::*;
use flowy_morning_brief::run::Silence;
use flowy_pa_harness::{ApprovedAction, Input, InputKind};
use serde_json::json;
use std::{sync::Arc, time::Duration};

const APPROVAL_TARGET: &str = "recipient-placeholder@example.invalid";
const APPROVAL_BODY: &str = "SYNTHETIC_APPROVAL_BODY_DO_NOT_LEAK";
const APPROVAL_FEE: &str = "SYNTHETIC_FEE_998_POINTS";

fn assert_no_approval_leak(text: &str) {
    assert!(
        !text.contains(APPROVAL_TARGET),
        "approval target leaked into public brief surface"
    );
    assert!(
        !text.contains(APPROVAL_BODY),
        "approval body leaked into public brief surface"
    );
    assert!(
        !text.contains(APPROVAL_FEE),
        "approval fee leaked into public brief surface"
    );
    assert!(
        !text.contains("mail:send"),
        "approval action name leaked into public brief surface"
    );
}

fn assert_messages_clean(h: &Harness) {
    for msg in &h.snapshot().unwrap().messages {
        assert_no_approval_leak(&msg.text);
    }
}

fn open_harness(root: &std::path::Path) -> (Harness, Arc<AtomicUsize>) {
    let (model, _) = crate::fixture::sample();
    let stream = rpi_agent::stream_fn(move |m, c, _| {
        let user = c
            .messages
            .iter()
            .rev()
            .find_map(|msg| match msg {
                rpi_ai::Message::User(u) => Some(match &u.content {
                    rpi_ai::UserContent::Text(s) => s.clone(),
                    rpi_ai::UserContent::Blocks(b) => {
                        rpi_ai::Content::text_only(b, "")
                    }
                }),
                _ => None,
            })
            .unwrap_or_default();
        let last = match c.messages.last() {
            Some(rpi_ai::Message::ToolResult(r)) => {
                assert!(
                    !r.is_error,
                    "unexpected tool error in controlled harness fixture"
                );
                Some(r.tool_name.as_str())
            }
            _ => None,
        };
        let action = if user.starts_with("<task_events>") {
            if last.is_none() {
                rpi_ai::Content::tool_call(
                    "deliver",
                    "say",
                    json!({"text": "已完成", "complete": true}),
                )
            } else {
                rpi_ai::Content::text("done")
            }
        } else if c.tools.iter().any(|t| t.name == "chat_start") {
            if let Some(rest) = user.strip_prefix("START:") {
                let (title, brief) = rest.split_once('|').unwrap();
                match last {
                    None => rpi_ai::Content::tool_call(
                        "start",
                        "chat_start",
                        json!({"title": title, "brief": brief}),
                    ),
                    Some("chat_start") => rpi_ai::Content::tool_call(
                        "ack",
                        "say",
                        json!({"text": "已受理", "kind": "acknowledgement"}),
                    ),
                    _ => rpi_ai::Content::text("done"),
                }
            } else if let Some(rest) = user.strip_prefix("PUTOFF:") {
                match last {
                    None => {
                        let args = match rest.split_once('|') {
                            Some((tid, until)) => json!({
                                "chatId": tid,
                                "putOff": true,
                                "putOffUntil": until,
                            }),
                            None => json!({"chatId": rest, "putOff": true}),
                        };
                        rpi_ai::Content::tool_call("hold", "chat_update", args)
                    }
                    Some("chat_update") => rpi_ai::Content::tool_call(
                        "ack",
                        "say",
                        json!({"text": "已搁置", "kind": "acknowledgement"}),
                    ),
                    _ => rpi_ai::Content::text("done"),
                }
            } else if let Some(tid) = user.strip_prefix("ARCHIVE:") {
                match last {
                    None => rpi_ai::Content::tool_call(
                        "arch",
                        "chat_update",
                        json!({"chatId": tid, "archived": true}),
                    ),
                    Some("chat_update") => rpi_ai::Content::tool_call(
                        "ack",
                        "say",
                        json!({"text": "已归档", "kind": "acknowledgement"}),
                    ),
                    _ => rpi_ai::Content::text("done"),
                }
            } else {
                rpi_ai::Content::text("done")
            }
        } else if c.tools.iter().any(|t| t.name == "ask_question") {
            if user.contains("PROPOSE_APPROVAL") {
                rpi_ai::Content::tool_call(
                    "act",
                    "execute_action",
                    json!({
                        "action_name": "mail:send",
                        "json_args": {
                            "target": APPROVAL_TARGET,
                            "content": APPROVAL_BODY,
                            "fee": APPROVAL_FEE,
                        }
                    }),
                )
            } else if user.contains("FOLLOW_UP_REASK") {
                rpi_ai::Content::tool_call(
                    "q2",
                    "ask_question",
                    json!({"questions": [{
                        "id": "q2",
                        "question": "新问题：请确认改期后的交付城市？",
                        "type": "text",
                    }]}),
                )
            } else if user.contains("FINISH_AFTER_ANSWER") {
                match last {
                    None => rpi_ai::Content::tool_call(
                        "draft",
                        "write",
                        json!({"name": "done.md", "content": "# 已完成"}),
                    ),
                    Some("write") => rpi_ai::Content::tool_call(
                        "show",
                        "execute_action",
                        json!({
                            "action_name": "core:show_file",
                            "json_args": {"path": "done.md"}
                        }),
                    ),
                    _ => rpi_ai::Content::text("已完成"),
                }
            } else if let Some(prompt) = user.strip_prefix("ASK:") {
                rpi_ai::Content::tool_call(
                    "q1",
                    "ask_question",
                    json!({"questions": [{
                        "id": "q1",
                        "question": prompt,
                        "type": "text",
                    }]}),
                )
            } else {
                rpi_ai::Content::text("已完成")
            }
        } else {
            rpi_ai::Content::text("已完成")
        };
        crate::fixture::reply(m, action, None)
    });

    let h = Harness::open(root, "local-workspace", model, stream).unwrap();
    let executed = Arc::new(AtomicUsize::new(0));
    let counter = executed.clone();
    h.register_action(ApprovedAction {
        name: "mail:send".into(),
        scope: "mail".into(),
        authorize: Arc::new(|_| true),
        execute: Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    })
    .unwrap();
    (h, executed)
}

async fn wait_main_reply(h: &Harness, msg_id: &str, want_reply: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = h.snapshot().unwrap();
            let settled = snap
                .messages
                .iter()
                .any(|m| m.id == msg_id && m.status == "done");
            let replied = snap.messages.iter().any(|m| {
                m.reply_to.as_deref() == Some(msg_id)
                    && m.origin == "main"
                    && m.text == want_reply
            });
            if settled && replied {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn submit_wait_task(
    h: &Harness,
    title: &str,
    brief: &str,
    want_kind: &str,
) -> (String, String) {
    let msg_id = h.submit(&format!("START:{title}|{brief}")).unwrap();
    wait_main_reply(h, &msg_id, "已受理").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = h.snapshot().unwrap();
            if let Some(task) = snap.tasks.iter().find(|t| {
                t.source == msg_id
                    && t.status == "waiting"
                    && t.waiting.as_ref().is_some_and(|w| w.kind == want_kind)
            }) {
                let wait_id = task.waiting.as_ref().unwrap().wait_id.clone();
                return (task.id.clone(), wait_id);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn put_off_task(h: &Harness, task_id: &str, until: Option<&str>) {
    let cmd = match until {
        Some(ts) => format!("PUTOFF:{task_id}|{ts}"),
        None => format!("PUTOFF:{task_id}"),
    };
    let msg_id = h.submit(&cmd).unwrap();
    wait_main_reply(h, &msg_id, "已搁置").await;
}

async fn archive_task(h: &Harness, task_id: &str) {
    let msg_id = h.submit(&format!("ARCHIVE:{task_id}")).unwrap();
    wait_main_reply(h, &msg_id, "已归档").await;
}

fn answer_wait(
    h: &Harness,
    task_id: &str,
    expected_revision: u64,
    wait_id: &str,
    text: &str,
) {
    h.input_submit(Input {
        input_id: uuid::Uuid::now_v7().to_string(),
        task_id: Some(task_id.into()),
        expected_revision: Some(expected_revision.to_string()),
        kind: InputKind::Message,
        text: text.into(),
        upload_ids: vec![],
        wait_id: Some(wait_id.into()),
    })
    .unwrap();
}

fn stop_task(h: &Harness, task_id: &str, expected_revision: u64) {
    h.input_submit(Input {
        input_id: uuid::Uuid::now_v7().to_string(),
        task_id: Some(task_id.into()),
        expected_revision: Some(expected_revision.to_string()),
        kind: InputKind::Stop,
        text: String::new(),
        upload_ids: vec![],
        wait_id: None,
    })
    .unwrap();
}

struct RecordingWork {
    grant: Mutex<Option<Grant>>,
    clock: Mutex<Timestamp>,
    seen_sources: Mutex<Vec<Vec<Source>>>,
    calls: AtomicUsize,
    alerts: AtomicUsize,
}

impl RecordingWork {
    fn new(now: Timestamp) -> Self {
        Self {
            grant: Mutex::new(Some(owner("first"))),
            clock: Mutex::new(now),
            seen_sources: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            alerts: AtomicUsize::new(0),
        }
    }

    fn set_now(&self, now: Timestamp) {
        *self.clock.lock().unwrap() = now;
    }

    fn last_sources(&self) -> Vec<Source> {
        self.seen_sources
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }
}

impl BriefWork for RecordingWork {
    fn current(&self) -> Option<Grant> {
        self.grant.lock().unwrap().clone()
    }

    fn now(&self) -> Timestamp {
        *self.clock.lock().unwrap()
    }

    async fn start(&self, input: WorkInput) -> WorkResult {
        assert_eq!(Some(input.grant), self.current());
        self.seen_sources
            .lock()
            .unwrap()
            .push(input.sources.clone());
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        WorkResult::Complete {
            task_id: format!("run-{n}"),
            revision: 1,
            order: input.sources.into_iter().map(|s| s.task_id).collect(),
        }
    }

    async fn lookup(&self, _: WorkInput) -> WorkResult {
        WorkResult::Pending
    }
}

impl Notifications for RecordingWork {
    fn send(&self, _: &str) -> Result<bool, String> {
        self.alerts.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

#[tokio::test]
async fn approval_and_put_off_are_isolated_from_brief_sources_and_notices() {
    let dir = tempfile::tempdir().unwrap();
    let (h, executed) = open_harness(dir.path());
    let t_before = timestamp("2026-12-31T09:59:59.999Z");
    let t_due = timestamp("2026-12-31T10:00:00Z");
    let t_far = timestamp("2027-06-01T00:00:00Z");
    let w = RecordingWork::new(t_before);

    let (approval_id, _) =
        submit_wait_task(&h, "审批任务", "PROPOSE_APPROVAL", "approval").await;
    let (no_date_id, _) = submit_wait_task(
        &h,
        "无日期搁置",
        "ASK:无日期搁置问题：请确认归档目录？",
        "information",
    )
    .await;
    let (until_id, until_wait) = submit_wait_task(
        &h,
        "定时搁置",
        "ASK:定时搁置问题：请确认会议议程？",
        "information",
    )
    .await;
    let (active_id, active_wait) = submit_wait_task(
        &h,
        "正常问题",
        "ASK:当前正常问题：请确认参会城市？",
        "information",
    )
    .await;

    put_off_task(&h, &no_date_id, None).await;
    put_off_task(&h, &until_id, Some("2026-12-31T18:00:00+08:00")).await;

    // 1. Before +08:00 due instant: only active normal info question enters model and notice.
    let State::Published(first) =
        manual(&h, &w, "m-before", t_before, "Asia/Shanghai")
            .await
            .unwrap()
    else {
        panic!("expected published manual brief for active info question");
    };
    assert_eq!(first.sources.len(), 1);
    assert_eq!(first.sources[0].task_id, active_id);
    assert_eq!(first.sources[0].wait_id, active_wait);
    assert_eq!(w.last_sources(), first.sources);
    assert!(first.text.contains("当前正常问题：请确认参会城市？"));
    assert!(!first.text.contains("无日期搁置问题"));
    assert!(!first.text.contains("定时搁置问题"));
    assert_no_approval_leak(&first.text);
    for src in w.last_sources() {
        assert_no_approval_leak(&src.prompt);
    }
    assert_messages_clean(&h);
    assert_eq!(executed.load(Ordering::SeqCst), 0);

    // 2. Deferring active_id afterwards must not break manual idempotency or history.
    put_off_task(&h, &active_id, None).await;
    assert_eq!(
        manual(&h, &w, "m-before", t_before, "Asia/Shanghai")
            .await
            .unwrap(),
        State::Published(first.clone())
    );
    assert_eq!(w.calls.load(Ordering::SeqCst), 1);
    assert_eq!(history(&h, &w, None).unwrap().items, vec![first]);

    // 3. With only approval + deferred waits remaining before deadline, a new brief is silent with zero model calls.
    assert_eq!(
        manual(&h, &w, "m-silent", t_before, "Asia/Shanghai")
            .await
            .unwrap(),
        State::Silent(Silence::NoNewSources)
    );
    assert_eq!(w.calls.load(Ordering::SeqCst), 1);
    assert!(
        h.notice_get("morning-brief/manual/m-silent")
            .unwrap()
            .is_none()
    );

    // 4. At exact +08:00 due instant, next legal scheduled brief surfaces only until_id.
    w.set_now(t_due);
    let mut daily = plan();
    daily.start_date = "2026-12-31".into();
    daily.time = "18:00:00".into();
    daily.time_zone = "Asia/Shanghai".into();
    let saved_plan = save(&h, daily, 0).unwrap();
    let since = timestamp("2026-12-31T00:00:00Z");
    let check_res = check(&h, &w, &w, &saved_plan, t_due, since).await.unwrap();
    assert!(matches!(
        check_res,
        Check::Recorded(Effect::Delivered {
            notification: Notification::Accepted,
            ..
        })
    ));
    assert_eq!(w.calls.load(Ordering::SeqCst), 2);
    let due_sources = w.last_sources();
    assert_eq!(due_sources.len(), 1);
    assert_eq!(due_sources[0].task_id, until_id);
    assert_eq!(due_sources[0].wait_id, until_wait);
    let daily_notice = h
        .notice_get("morning-brief/daily/daily/2026-12-31")
        .unwrap()
        .unwrap();
    assert!(daily_notice.text.contains("定时搁置问题：请确认会议议程？"));
    assert!(!daily_notice.text.contains("无日期搁置问题"));
    assert!(!daily_notice.text.contains("当前正常问题"));
    assert_no_approval_leak(&daily_notice.text);
    assert_messages_clean(&h);

    // 5. Even after deferring approval_id with a past timestamp and advancing to far future,
    // indefinite deferrals and approval waits stay excluded and approval stays untouched.
    stop_task(&h, &until_id, 1);
    put_off_task(&h, &approval_id, Some("2026-12-31T10:00:00Z")).await;
    w.set_now(t_far);
    assert_eq!(
        manual(&h, &w, "m-far", t_far, "UTC").await.unwrap(),
        State::Silent(Silence::NoNewSources)
    );
    assert_eq!(w.calls.load(Ordering::SeqCst), 2);
    assert_eq!(executed.load(Ordering::SeqCst), 0);
    let approval_task = h
        .snapshot()
        .unwrap()
        .tasks
        .into_iter()
        .find(|t| t.id == approval_id)
        .unwrap();
    assert_eq!(approval_task.status, "waiting");
    assert_eq!(
        approval_task.waiting.as_ref().map(|w| w.kind.as_str()),
        Some("approval")
    );
}

#[tokio::test]
async fn new_question_does_not_inherit_old_put_off_and_resolved_or_archived_tasks_drop_out()
 {
    let dir = tempfile::tempdir().unwrap();
    let (h, executed) = open_harness(dir.path());
    let t_before = timestamp("2026-12-31T09:59:59Z");
    let t_due = timestamp("2026-12-31T10:00:00Z");
    let w = RecordingWork::new(t_before);

    let (reask_id, w1) = submit_wait_task(
        &h,
        "换题任务",
        "ASK:旧问题：请确认初版范围？",
        "information",
    )
    .await;
    let (tz_neg_id, tz_wait) = submit_wait_task(
        &h,
        "跨时区任务",
        "ASK:美东定时问题：请确认发布时间？",
        "information",
    )
    .await;
    let (arch_id, _) = submit_wait_task(
        &h,
        "待归档任务",
        "ASK:归档前问题：请确认模板？",
        "information",
    )
    .await;

    put_off_task(&h, &reask_id, None).await;
    put_off_task(&h, &tz_neg_id, Some("2026-12-31T05:00:00-05:00")).await;
    archive_task(&h, &arch_id).await;

    // Before due instant: indefinite putOff, not-yet-due -05:00 putOff, and archived task are all excluded.
    assert_eq!(
        manual(&h, &w, "m-all-held", t_before, "UTC").await.unwrap(),
        State::Silent(Silence::NoNewSources)
    );
    assert_eq!(w.calls.load(Ordering::SeqCst), 0);

    // Answering w1 triggers a brand-new question w2 on the same task; w2 must NOT inherit old putOff.
    answer_wait(&h, &reask_id, 1, &w1, "FOLLOW_UP_REASK");
    let w2 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = h.snapshot().unwrap();
            if let Some(task) = snap.tasks.iter().find(|t| {
                t.id == reask_id
                    && t.revision == 2
                    && t.status == "waiting"
                    && t.waiting.as_ref().is_some_and(|w| {
                        w.kind == "information" && w.wait_id != w1
                    })
            }) {
                break task.waiting.as_ref().unwrap().wait_id.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let State::Published(reasked) =
        manual(&h, &w, "m-reask", t_before, "UTC").await.unwrap()
    else {
        panic!(
            "new question on same task must be visible without inheriting old putOff"
        );
    };
    assert_eq!(reasked.sources.len(), 1);
    assert_eq!(reasked.sources[0].task_id, reask_id);
    assert_eq!(reasked.sources[0].revision, 2);
    assert_eq!(reasked.sources[0].wait_id, w2);
    assert!(reasked.text.contains("新问题：请确认改期后的交付城市？"));

    // Stop reask_id and advance to 10:00:00Z (= 05:00:00-05:00): tz_neg_id becomes visible, archived stays out.
    stop_task(&h, &reask_id, 2);
    w.set_now(t_due);
    let State::Published(due_brief) =
        manual(&h, &w, "m-tz-due", t_due, "UTC").await.unwrap()
    else {
        panic!(
            "explicit -05:00 putOffUntil must become visible at exact UTC instant"
        );
    };
    assert_eq!(due_brief.sources.len(), 1);
    assert_eq!(due_brief.sources[0].task_id, tz_neg_id);
    assert_eq!(due_brief.sources[0].wait_id, tz_wait);
    assert!(!due_brief.text.contains("归档前问题"));

    // Answering tz_neg_id to completion removes it from future summaries.
    answer_wait(&h, &tz_neg_id, 1, &tz_wait, "FINISH_AFTER_ANSWER");
    let deadline = flowy_platform::test_wait_timeout(Duration::from_secs(5));
    tokio::time::timeout(deadline, async {
        loop {
            if h.snapshot()
                .unwrap()
                .tasks
                .iter()
                .any(|t| t.id == tz_neg_id && t.status == "done")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("answered task did not reach done before the test deadline");
    assert_eq!(
        manual(&h, &w, "m-after-done", t_due, "UTC").await.unwrap(),
        State::Silent(Silence::NoNewSources)
    );
    assert_eq!(executed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn put_off_during_generation_or_before_publish_blocks_stale_brief_without_notice()
 {
    struct DeferDuringStart<'a> {
        harness: &'a Harness,
        target_task: String,
        until: Option<String>,
        work: &'a RecordingWork,
    }

    impl BriefWork for DeferDuringStart<'_> {
        fn current(&self) -> Option<Grant> {
            self.work.current()
        }

        fn now(&self) -> Timestamp {
            self.work.now()
        }

        async fn start(&self, input: WorkInput) -> WorkResult {
            put_off_task(
                self.harness,
                &self.target_task,
                self.until.as_deref(),
            )
            .await;
            self.work.start(input).await
        }

        async fn lookup(&self, input: WorkInput) -> WorkResult {
            self.work.lookup(input).await
        }
    }

    // 1. Post-generation gate (`finish`): task deferred while Work is running.
    let dir1 = tempfile::tempdir().unwrap();
    let (h1, _) = open_harness(dir1.path());
    let now = timestamp("2026-12-31T09:00:00Z");
    let (mid_id, _) = submit_wait_task(
        &h1,
        "生成中搁置",
        "ASK:生成中将被搁置的问题？",
        "information",
    )
    .await;
    let base1 = RecordingWork::new(now);
    let defer_work = DeferDuringStart {
        harness: &h1,
        target_task: mid_id,
        until: Some("2026-12-31T18:00:00+08:00".into()),
        work: &base1,
    };
    let mid_state = manual(&h1, &defer_work, "m-mid-gen", now, "Asia/Shanghai")
        .await
        .unwrap();
    assert_eq!(mid_state, State::Silent(Silence::SourcesChanged));
    assert_eq!(base1.calls.load(Ordering::SeqCst), 1);
    assert!(
        h1.notice_get("morning-brief/manual/m-mid-gen")
            .unwrap()
            .is_none()
    );
    assert!(history(&h1, &base1, None).unwrap().items.is_empty());

    // 2. Pre-publish gate (`before_publish`): draft already ready, then task deferred before publish.
    let dir2 = tempfile::tempdir().unwrap();
    let (h2, _) = open_harness(dir2.path());
    let (pre_id, _) = submit_wait_task(
        &h2,
        "发布前搁置",
        "ASK:发布前将被搁置的问题？",
        "information",
    )
    .await;
    let base2 = RecordingWork::new(now);
    let grant = base2.current().unwrap();
    let op = Operation::Manual {
        input_id: "m-pre-pub".into(),
        day: "2026-12-31".into(),
    };
    let visible = sources_at(&h2, now).unwrap();
    assert_eq!(visible.len(), 1);
    let store = h2.app_store("morning-brief").unwrap();
    let Step::Start(input) = store
        .transaction(|tx| run::begin(&Rows(tx), &op, &grant, &visible))
        .unwrap()
    else {
        panic!("expected start step for ready draft setup");
    };
    let work_res = base2.start(input).await;
    let ready = store
        .transaction(|tx| {
            run::finish(&Rows(tx), &op, &grant, &visible, work_res)
        })
        .unwrap();
    assert!(matches!(ready, State::Ready(_)));

    put_off_task(&h2, &pre_id, None).await;
    let pre_state = manual(&h2, &base2, "m-pre-pub", now, "Asia/Shanghai")
        .await
        .unwrap();
    assert_eq!(pre_state, State::Silent(Silence::SourcesChanged));
    assert_eq!(base2.calls.load(Ordering::SeqCst), 1);
    assert!(
        h2.notice_get("morning-brief/manual/m-pre-pub")
            .unwrap()
            .is_none()
    );
    assert!(history(&h2, &base2, None).unwrap().items.is_empty());
}
