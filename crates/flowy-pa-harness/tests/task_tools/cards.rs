//! Controlled Pi-Rust `StreamFn` behavioral tests for Main `card_forward`
//! (#895 H3 T18): restricted-turn isolation, approval-card refusal preserving
//! the original `taskId + expectedRevision + waitId` approval flow, and
//! forged/extra-field refusal with zero side effects.

use super::*;
use flowy_pa_harness::{ApprovedAction, Input, InputKind, Reminders};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn card_forward_is_blocked_in_restricted_reminder_and_routine_turns() {
    let dir = tempfile::tempdir().unwrap();
    let captured = Arc::new(Mutex::new(Vec::<CapturedTurn>::new()));
    let notify = Arc::new(Notify::new());
    let main_steps = Arc::new(Mutex::new(VecDeque::from(vec![
        // Turn 1: private text outside `say` triggers the speak-only <reminder> turn.
        vec![Content::text("这是未通过 say 发出的私密文本")],
        call(
            "say",
            json!({"text": "已改由 say 回复。", "kind": "answer"}),
        ),
        vec![Content::text("done")],
        // Turn 2: `search_routine` restricts subsequent tools to say/update_routine/delete_routine.
        call("search_routine", json!({"query": ""})),
        call("say", json!({"text": "暂无提醒。", "kind": "answer"})),
        vec![Content::text("done")],
    ])));
    let seq = AtomicUsize::new(0);
    let stream = {
        let captured = captured.clone();
        let notify = notify.clone();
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
                session,
                system: ctx.system_prompt.clone().unwrap_or_default(),
                tools,
            });
            let content = main_steps
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| vec![Content::text("done")]);
            emit_blocks(m, content, &seq, &notify)
        })
    };
    let h =
        Harness::open(dir.path(), "h3-card-restricted", local_model(), stream)
            .unwrap();
    h.register_reminders(Arc::new(|_| {
        Some(Reminders {
            clock: "Current local time: 2026-12-31T10:00 (Asia/Shanghai)."
                .into(),
            execute: Box::new(|_| Ok(json!([]))),
        })
    }))
    .unwrap();

    let first = h.submit("普通问候").unwrap();
    wait_snap(&h, &notify, "reminder turn settled", |s| {
        s.messages
            .iter()
            .any(|m| m.id == first && m.status == "done")
    })
    .await;

    let second = h.submit("查一下我的提醒").unwrap();
    wait_snap(&h, &notify, "routine turn settled", |s| {
        s.messages
            .iter()
            .any(|m| m.id == second && m.status == "done")
    })
    .await;
    drop(h);

    let turns = captured.lock().unwrap();
    // Turn 1 call 0: normal Main turn has card_forward; call 1: speak-only reminder has ONLY say.
    let first_turns: Vec<&CapturedTurn> = turns
        .iter()
        .filter(|t| t.session == format!("chat/{first}"))
        .collect();
    assert!(
        first_turns.len() >= 2,
        "expected initial + reminder turns for {first}"
    );
    assert!(tool_cap(first_turns[0], "card_forward").is_some());
    assert_eq!(first_turns[1].tools.len(), 1);
    assert_eq!(first_turns[1].tools[0].0, "say");
    assert!(tool_cap(first_turns[1], "card_forward").is_none());

    // Turn 2 call 0: normal Main turn has card_forward; call 1: post-search_routine drops card_forward.
    let second_turns: Vec<&CapturedTurn> = turns
        .iter()
        .filter(|t| t.session == format!("chat/{second}"))
        .collect();
    assert!(
        second_turns.len() >= 2,
        "expected initial + post-search_routine turns for {second}"
    );
    assert!(tool_cap(second_turns[0], "card_forward").is_some());
    assert!(
        tool_cap(second_turns[1], "card_forward").is_none(),
        "post-search_routine restricted turn must not expose card_forward"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn card_forward_refuses_approval_card_and_preserves_original_approval_flow()
 {
    let dir = tempfile::tempdir().unwrap();
    let notify = Arc::new(Notify::new());
    let main_queue = Arc::new(Mutex::new(VecDeque::<Vec<Content>>::new()));
    let results = Arc::new(Mutex::new(Vec::<(String, bool, String)>::new()));
    let executed = Arc::new(AtomicUsize::new(0));
    let seq = AtomicUsize::new(0);

    let stream = {
        let main_queue = main_queue.clone();
        let results = results.clone();
        let notify = notify.clone();
        stream_fn(move |m, ctx, opts| {
            let session = opts.session_id.clone().expect("session_id");
            let last = last_tool_result(ctx);
            if session.starts_with("chat/") {
                let content = match last {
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
                                json!({"text": "请前往原任务处理该审批请求。", "kind": "answer"}),
                            )
                        }
                    }
                };
                return emit_blocks(m, content, &seq, &notify);
            }
            if session.starts_with("work/") {
                let content = match last {
                    None => call(
                        "execute_action",
                        json!({
                            "action_name": "mail:send_notice",
                            "json_args": {
                                "target": "team@example.invalid",
                                "content": "发送会议提醒",
                                "fee": "0",
                            }
                        }),
                    ),
                    Some(_) => vec![Content::text("等待审批。")],
                };
                return emit_blocks(m, content, &seq, &notify);
            }
            panic!("unexpected session {session}");
        })
    };

    let h =
        Harness::open(dir.path(), "h3-card-approval", local_model(), stream)
            .unwrap();
    let executed_clone = executed.clone();
    h.register_action(ApprovedAction {
        name: "mail:send_notice".into(),
        scope: "team-mail".into(),
        authorize: Arc::new(|_| true),
        execute: Arc::new(move |_| {
            executed_clone.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    })
    .unwrap();

    // Start task -> Work proposes protected approval action -> status == waiting (kind == approval).
    main_queue.lock().unwrap().push_back(call(
        "chat_start",
        json!({"title": "发送通知邮件", "brief": "帮我给团队发一封会议提醒邮件"}),
    ));
    let start_id = h.submit("帮我给团队发一封会议提醒邮件").unwrap();
    let waiting_snap = wait_snap(&h, &notify, "approval waiting", |s| {
        s.messages
            .iter()
            .any(|m| m.id == start_id && m.status == "done")
            && s.tasks.iter().any(|t| {
                t.status == "waiting"
                    && t.waiting.as_ref().is_some_and(|w| w.kind == "approval")
            })
    })
    .await;
    let task = &waiting_snap.tasks[0];
    let tid = task.id.clone();
    let approval_wait = task.waiting.as_ref().unwrap().wait_id.clone();

    // 1. chat_read exposes waiting.wait_id + kind=approval, and NEVER advertises a forwardable cardId.
    let before_read = results.lock().unwrap().len();
    main_queue
        .lock()
        .unwrap()
        .push_back(call("chat_read", json!({"chatId": tid})));
    let read_input = h.submit("看看邮件任务现在等什么").unwrap();
    wait_snap(&h, &notify, "chat_read approval", |s| {
        s.messages
            .iter()
            .any(|m| m.id == read_input && m.status == "done")
    })
    .await;
    let read_raw = results.lock().unwrap()[before_read..]
        .iter()
        .find(|(n, err, _)| n == "chat_read" && !*err)
        .map(|(_, _, raw)| raw.clone())
        .expect("chat_read result");
    let read_json: Value = serde_json::from_str(&read_raw).unwrap();
    assert_eq!(read_json["waiting"]["wait_id"], json!(approval_wait));
    assert_eq!(read_json["waiting"]["kind"], json!("approval"));
    assert!(
        read_json["waiting"].get("cardId").is_none(),
        "approval wait must never expose cardId: {read_json}"
    );

    // 2. card_forward refuses approval card with applied:false and zero side effects.
    let before_fwd = results.lock().unwrap().len();
    main_queue
        .lock()
        .unwrap()
        .push_back(call("card_forward", json!({"cardId": approval_wait})));
    let fwd_input = h.submit("把审批卡转到主聊").unwrap();
    let after_refusal =
        wait_snap(&h, &notify, "approval forward refused", |s| {
            s.messages
                .iter()
                .any(|m| m.id == fwd_input && m.status == "done")
        })
        .await;
    let fwd_raw = results.lock().unwrap()[before_fwd..]
        .iter()
        .find(|(n, err, _)| n == "card_forward" && !*err)
        .map(|(_, _, raw)| raw.clone())
        .expect("card_forward applied:false result");
    let fwd_json: Value = serde_json::from_str(&fwd_raw).unwrap();
    assert_eq!(fwd_json["applied"], json!(false));
    assert_eq!(fwd_json["error"], json!("unsupported_card_kind"));
    assert_eq!(fwd_json["kind"], json!("approval"));
    assert!(
        !after_refusal.messages.iter().any(|m| m.origin == "forward"),
        "refused approval card must not emit any forward message"
    );
    let unchanged = after_refusal.tasks.iter().find(|t| t.id == tid).unwrap();
    assert_eq!(unchanged.status, "waiting");
    assert_eq!(unchanged.revision, 1);
    assert_eq!(
        unchanged.waiting.as_ref().map(|w| w.wait_id.as_str()),
        Some(approval_wait.as_str())
    );
    assert_eq!(executed.load(Ordering::SeqCst), 0);

    // 3. Original approval flow (taskId + expectedRevision + waitId) remains strictly intact.
    h.input_submit(Input {
        input_id: uuid::Uuid::now_v7().to_string(),
        task_id: Some(tid.clone()),
        expected_revision: Some("1".into()),
        kind: InputKind::Approve,
        text: String::new(),
        upload_ids: vec![],
        wait_id: Some(approval_wait),
    })
    .unwrap();
    wait_snap(&h, &notify, "approved action done", |s| {
        s.tasks.iter().any(|t| t.id == tid && t.status == "done")
    })
    .await;
    assert_eq!(executed.load(Ordering::SeqCst), 1);
    drop(h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn card_forward_refuses_forged_card_and_rejects_body_or_decision_fields()
{
    let dir = tempfile::tempdir().unwrap();
    let notify = Arc::new(Notify::new());
    let main_queue = Arc::new(Mutex::new(VecDeque::<Vec<Content>>::new()));
    let results = Arc::new(Mutex::new(Vec::<(String, bool, String)>::new()));
    let seq = AtomicUsize::new(0);

    let stream = {
        let main_queue = main_queue.clone();
        let results = results.clone();
        let notify = notify.clone();
        stream_fn(move |m, ctx, _opts| {
            let last = last_tool_result(ctx);
            let content = match last {
                None => main_queue
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("scripted main call"),
                Some((tool, is_error, raw)) => {
                    results.lock().unwrap().push((tool.clone(), is_error, raw));
                    if tool == "say" {
                        vec![Content::text("done")]
                    } else {
                        call(
                            "say",
                            json!({"text": "未找到可转发问题，请查看原任务。", "kind": "answer"}),
                        )
                    }
                }
            };
            emit_blocks(m, content, &seq, &notify)
        })
    };

    let h = Harness::open(dir.path(), "h3-card-forged", local_model(), stream)
        .unwrap();

    // 1. Forged cardId returns applied:false without writing any forward message.
    main_queue.lock().unwrap().push_back(call(
        "card_forward",
        json!({"cardId": "01950000-0000-7000-8000-ffffffffffff"}),
    ));
    let forged_in = h.submit("转发不存在的卡片").unwrap();
    let after_forged = wait_snap(&h, &notify, "forged card refused", |s| {
        s.messages
            .iter()
            .any(|m| m.id == forged_in && m.status == "done")
    })
    .await;
    let raw = results
        .lock()
        .unwrap()
        .iter()
        .find(|(n, err, _)| n == "card_forward" && !*err)
        .map(|(_, _, raw)| raw.clone())
        .expect("forged card_forward result");
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["applied"], json!(false));
    assert_eq!(parsed["error"], json!("card_not_found"));
    assert!(!after_forged.messages.iter().any(|m| m.origin == "forward"));

    // 2. Extra body text or approval decision fields are rejected with zero messages posted.
    for (label, args) in [
        (
            "带正文参数",
            json!({"cardId": "fake-id", "text": "擅自改写的正文"}),
        ),
        (
            "带审批决策参数",
            json!({"cardId": "fake-id", "decision": "approve"}),
        ),
    ] {
        main_queue
            .lock()
            .unwrap()
            .push_back(call("card_forward", args));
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
            "{label}: forbidden card_forward field must reject turn"
        );
        assert!(
            !snap
                .messages
                .iter()
                .any(|m| m.reply_to.as_deref() == Some(bad_in.as_str())),
            "{label}: rejected card_forward must not post any reply"
        );
    }
    drop(h);
}
