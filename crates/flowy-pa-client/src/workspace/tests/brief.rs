use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

mod usage;

#[tokio::test]
async fn cold_application_reads_leave_an_empty_workspace_absent() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) =
        super::catalog::signed_in(root.path(), &account, false).await;
    let before = root
        .path()
        .join(format!("{:x}", Sha256::digest(OWNER.as_bytes())));
    assert!(!before.exists());
    let prefs = data(
        pa.pa_brief_settings_get(request(&epoch, json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(prefs, json!({"enabled":true,"revision":"0"}));
    for reply in [
        pa.pa_schedules_get(request(
            &epoch,
            json!({"planId":null,"cursor":null}),
        ))
        .await,
        pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
            .await,
    ] {
        assert_eq!(data(reply.unwrap()), json!({"items":[],"nextCursor":null}));
    }
    let receipt = pa
        .pa_brief_get(request(&epoch, json!({"inputId":key()})))
        .await
        .unwrap();
    assert_eq!(receipt["error"]["code"], "NOT_FOUND");
    assert!(!before.exists(), "browsing created a workspace");
    assert!(
        pa.gate
            .running(epoch.as_str().unwrap())
            .is_ok_and(|x| x.is_none())
    );
}

#[tokio::test]
async fn cold_application_reads_do_not_recover_an_unrelated_conversation() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(path, OWNER, model, stream).unwrap();
    let message = h.submit("未开始的工作").unwrap();
    drop(h);
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(path, &account, false).await;
    let status = |s: Snapshot| {
        s.messages
            .into_iter()
            .find(|m| m.id == message)
            .unwrap()
            .status
    };
    let before = status(Harness::read_snapshot(path, OWNER).unwrap());
    assert!(
        matches!(before.as_str(), "queued" | "running"),
        "initial state {before}"
    );
    let reply = data(
        pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
            .await
            .unwrap(),
    );
    assert_eq!(reply["items"], json!([]));
    let (_, after) = pa
        .gate
        .workspace
        .snapshot(&pa.gate, epoch.as_str().unwrap())
        .unwrap_or_else(|_| panic!("snapshot failed"));
    assert_eq!(status(after), before);
}

#[tokio::test]
async fn cold_application_reads_preserve_settings_and_reject_writes_or_a_second_owner()
 {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(path, OWNER, model, stream).unwrap();
    crate::due::set_enabled(&h, false).unwrap();
    let inspect = || {
        Harness::read_closed_app(path, OWNER, "due", crate::due::read_settings)
    };
    assert!(inspect().is_err());
    drop(h);
    assert_eq!(inspect().unwrap(), Some((false, 1)));
    assert!(
        Harness::read_closed_app(path, OWNER, "due", |tx| tx
            .put("brief/enabled", "1"))
        .is_err()
    );
    assert_eq!(inspect().unwrap(), Some((false, 1)));
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(path, &account, false).await;
    let prefs = data(
        pa.pa_brief_settings_get(request(&epoch, json!({})))
            .await
            .unwrap(),
    );
    assert_eq!(prefs, json!({"enabled":false,"revision":"1"}));
    let history = pa
        .pa_brief_history(request(&epoch, json!({"cursor":null})))
        .await
        .unwrap();
    assert_eq!(history["error"]["code"], "FORBIDDEN");
    assert_eq!(inspect().unwrap(), Some((false, 1)));
}

pub(super) async fn wait_for_question(h: &Harness) -> String {
    h.submit("受控询问").unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(task) = h
                .snapshot()
                .unwrap()
                .tasks
                .into_iter()
                .find(|t| t.status == "waiting")
            {
                return task.id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_brief_reaches_history_after_window_close_without_replaying_a_lost_reply()
 {
    scenario(Change::CloseWindow).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_brief_cannot_reuse_settings_after_disable_and_enable() {
    scenario(Change::DuringCatalog).await;
    scenario(Change::DuringInference).await;
}

#[derive(Clone, Copy)]
enum Change {
    CloseWindow,
    DuringCatalog,
    DuringInference,
}

pub(super) async fn toggle(pa: &PaIpc, epoch: &Value) {
    for (enabled, revision, next) in
        [(false, "0", "1"), (false, "1", "1"), (true, "1", "2")]
    {
        let updated = data(
            pa.pa_brief_settings_save(request(
                epoch,
                json!({"enabled":enabled,"expectedRevision":revision}),
            ))
            .await
            .unwrap(),
        );
        assert_eq!(updated, json!({"enabled":enabled,"revision":next}));
    }
}

async fn scenario(change: Change) {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("manual");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    let source = wait_for_question(&h).await;
    let expected_id = source.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let hold = Arc::new(tokio::sync::Notify::new());
    let (count, barrier) = (attempts.clone(), hold.clone());
    h.register_work_resolver(Arc::new(move |_, _, _| {
        let result = json!([source]).to_string();
        let (count, barrier) = (count.clone(), barrier.clone());
        Ok((
            crate::fixture::sample().0,
            rpi_agent::stream_fn(move |m, c, _| {
                assert!(c.tools.is_empty());
                count.fetch_add(1, Ordering::SeqCst);
                crate::fixture::reply(
                    m,
                    rpi_ai::Content::text(result.clone()),
                    Some(barrier.clone()),
                )
            }),
        ))
    }))
    .unwrap();
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("bind failed"));
    for _ in 0..2 {
        let result = data(
            pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
                .await
                .unwrap(),
        );
        assert_eq!(result, json!({"items":[],"nextCursor":null}));
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    let input = key();
    let generate =
        || request(&epoch, json!({"inputId":input,"expectedRevision":"0"}));
    let call = generate();
    let ipc = pa.clone();
    let original =
        tokio::spawn(async move { ipc.pa_brief_generate(call).await.unwrap() });
    let held = account_request(&account).await.unwrap();
    if matches!(change, Change::DuringCatalog) {
        toggle(&pa, &epoch).await;
    }
    super::catalog::catalog_reply(held, Some(1));
    let lost = tokio::time::timeout(Duration::from_secs(4), original)
        .await
        .unwrap()
        .unwrap();
    if matches!(change, Change::DuringCatalog) {
        assert_eq!(lost["error"]["code"], "UNCONFIRMED");
        let missing = pa
            .pa_brief_get(request(&epoch, json!({"inputId":input})))
            .await
            .unwrap();
        assert_eq!(missing["error"]["code"], "NOT_FOUND");
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
        return;
    }
    assert_eq!(data(lost)["state"], "pending");
    if matches!(change, Change::DuringInference) {
        tokio::time::timeout(Duration::from_secs(4), async {
            while attempts.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        toggle(&pa, &epoch).await;
        hold.notify_one();
        tokio::time::sleep(Duration::from_millis(1700)).await;
        let page = data(
            pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
                .await
                .unwrap(),
        );
        assert_eq!(page["items"], json!([]));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert!(
            running
                .harness
                .notice_get(&format!("morning-brief/manual/{input}"))
                .unwrap()
                .is_none()
        );
        return;
    }
    let read = data(
        pa.pa_brief_get(request(&epoch, json!({"inputId":input})))
            .await
            .unwrap(),
    );
    assert_eq!(read["state"], "pending");
    let duplicate = data(pa.pa_brief_generate(generate()).await.unwrap());
    assert_eq!(duplicate, read);
    pa.window_closed();
    hold.notify_one();
    let published = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let page =
                crate::due::history(&running.harness, &running.work, None)
                    .unwrap();
            if let Some(brief) = page.items.first() {
                assert_eq!(page.items.len(), 1);
                break brief.clone();
            }
            tokio::time::sleep(Duration::from_millis(45)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(published.sources.len(), 1);
    assert_eq!(published.sources[0].task_id, expected_id);
    let stale = pa
        .pa_brief_get(request(&epoch, json!({"inputId":input})))
        .await
        .unwrap();
    assert_eq!(stale["error"]["code"], "STALE_EPOCH");
    let epoch = confirm(&pa, &account).await;
    let query = request(&epoch, json!({"inputId":input}));
    let result = data(pa.pa_brief_get(query).await.unwrap());
    assert_eq!(result["state"], "published");
    assert_eq!(result["brief"]["messageId"], published.message_id);
    assert_eq!(result["brief"]["sources"][0]["revision"], "1");
    let page = data(
        pa.pa_brief_history(request(&epoch, json!({"cursor":null})))
            .await
            .unwrap(),
    );
    assert_eq!(page["items"], json!([result["brief"]]));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    account.set_nonblocking(true).unwrap();
    assert_eq!(
        account.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn manual_brief_ipc_isolates_approval_and_put_off_from_model_input_and_notice()
 {
    const APPROVAL_TARGET: &str = "ipc-recipient-placeholder@example.invalid";
    const APPROVAL_BODY: &str = "IPC_APPROVAL_BODY_DO_NOT_LEAK";
    const APPROVAL_FEE: &str = "IPC_APPROVAL_FEE_321_POINTS";
    const DEFERRED_PROMPT: &str = "已搁置问题：下周再确认印刷数量？";
    const NORMAL_PROMPT: &str = "正常信息问题：请确认最终收件城市？";

    let assert_clean = |text: &str| {
        assert!(
            !text.contains(APPROVAL_TARGET),
            "approval target leaked into brief or main surface"
        );
        assert!(
            !text.contains(APPROVAL_BODY),
            "approval body leaked into brief or main surface"
        );
        assert!(
            !text.contains(APPROVAL_FEE),
            "approval fee leaked into brief or main surface"
        );
        assert!(
            !text.contains("mail:send"),
            "approval action name leaked into brief or main surface"
        );
    };

    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("brief-isolation");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;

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
                    "unexpected tool error in brief isolation fixture"
                );
                Some(r.tool_name.as_str())
            }
            _ => None,
        };
        let action = if c.tools.iter().any(|t| t.name == "chat_start") {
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
            } else if let Some(tid) = user.strip_prefix("PUTOFF:") {
                match last {
                    None => rpi_ai::Content::tool_call(
                        "hold",
                        "chat_update",
                        json!({"chatId": tid, "putOff": true}),
                    ),
                    Some("chat_update") => rpi_ai::Content::tool_call(
                        "ack",
                        "say",
                        json!({"text": "已搁置", "kind": "acknowledgement"}),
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
                rpi_ai::Content::text("done")
            }
        } else {
            rpi_ai::Content::text("done")
        };
        crate::fixture::reply(m, action, None)
    });

    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    let executed = Arc::new(AtomicUsize::new(0));
    let exec_ref = executed.clone();
    h.register_action(flowy_pa_harness::ApprovedAction {
        name: "mail:send".into(),
        scope: "mail".into(),
        authorize: Arc::new(|_| true),
        execute: Arc::new(move |_| {
            exec_ref.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    })
    .unwrap();

    async fn wait_reply(h: &Harness, msg_id: &str, want: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snap = h.snapshot().unwrap();
                let done = snap
                    .messages
                    .iter()
                    .any(|m| m.id == msg_id && m.status == "done");
                let replied = snap.messages.iter().any(|m| {
                    m.reply_to.as_deref() == Some(msg_id)
                        && m.origin == "main"
                        && m.text == want
                });
                if done && replied {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn start_wait(
        h: &Harness,
        title: &str,
        brief: &str,
        kind: &str,
    ) -> String {
        let msg_id = h.submit(&format!("START:{title}|{brief}")).unwrap();
        wait_reply(h, &msg_id, "已受理").await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(task) =
                    h.snapshot().unwrap().tasks.into_iter().find(|t| {
                        t.source == msg_id
                            && t.status == "waiting"
                            && t.waiting
                                .as_ref()
                                .is_some_and(|w| w.kind == kind)
                    })
                {
                    return task.id;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap()
    }

    let approval_id =
        start_wait(&h, "外发审批", "PROPOSE_APPROVAL", "approval").await;
    let deferred_id = start_wait(
        &h,
        "搁置核对",
        &format!("ASK:{DEFERRED_PROMPT}"),
        "information",
    )
    .await;
    let normal_id = start_wait(
        &h,
        "正常核对",
        &format!("ASK:{NORMAL_PROMPT}"),
        "information",
    )
    .await;
    let hold_msg = h.submit(&format!("PUTOFF:{deferred_id}")).unwrap();
    wait_reply(&h, &hold_msg, "已搁置").await;

    let attempts = Arc::new(AtomicUsize::new(0));
    let model_inputs = Arc::new(Mutex::new(Vec::<String>::new()));
    let (count, recorded) = (attempts.clone(), model_inputs.clone());
    h.register_work_resolver(Arc::new(move |_, _, _| {
        let (count, recorded) = (count.clone(), recorded.clone());
        Ok((
            crate::fixture::sample().0,
            rpi_agent::stream_fn(move |m, c, _| {
                assert!(c.tools.is_empty());
                let raw = c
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
                recorded.lock().unwrap().push(raw.clone());
                let items: Vec<Value> = serde_json::from_str(&raw).unwrap();
                let ids: Vec<&str> = items
                    .iter()
                    .map(|item| item["taskId"].as_str().unwrap())
                    .collect();
                count.fetch_add(1, Ordering::SeqCst);
                crate::fixture::reply(
                    m,
                    rpi_ai::Content::text(json!(ids).to_string()),
                    None,
                )
            }),
        ))
    }))
    .unwrap();

    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("bind failed"));

    let input_id = key();
    let call = request(
        &epoch,
        json!({"inputId": input_id, "expectedRevision": "0"}),
    );
    let ipc = pa.clone();
    let generate =
        tokio::spawn(async move { ipc.pa_brief_generate(call).await.unwrap() });
    let held = account_request(&account).await.unwrap();
    super::catalog::catalog_reply(held, Some(1));
    let initial = tokio::time::timeout(Duration::from_secs(4), generate)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(data(initial)["state"], "pending");

    let published = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let page =
                crate::due::history(&running.harness, &running.work, None)
                    .unwrap();
            if let Some(brief) = page.items.first() {
                assert_eq!(page.items.len(), 1);
                break brief.clone();
            }
            tokio::time::sleep(Duration::from_millis(45)).await;
        }
    })
    .await
    .unwrap();

    // 1. Model input contains only the normal information question; approval & deferred are absent.
    let inputs = model_inputs.lock().unwrap().clone();
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(inputs.len(), 1);
    assert_clean(&inputs[0]);
    assert!(inputs[0].contains(NORMAL_PROMPT));
    assert!(!inputs[0].contains(DEFERRED_PROMPT));
    assert!(!inputs[0].contains(&deferred_id));
    assert!(!inputs[0].contains(&approval_id));
    let model_sources: Vec<Value> = serde_json::from_str(&inputs[0]).unwrap();
    assert_eq!(model_sources.len(), 1);
    assert_eq!(model_sources[0]["taskId"], normal_id);

    // 2. Published brief, IPC brief/history, and main messages carry only the safe question.
    assert_eq!(published.sources.len(), 1);
    assert_eq!(published.sources[0].task_id, normal_id);
    assert!(published.text.contains(NORMAL_PROMPT));
    assert!(!published.text.contains(DEFERRED_PROMPT));
    assert_clean(&published.text);

    let got = data(
        pa.pa_brief_get(request(&epoch, json!({"inputId": input_id})))
            .await
            .unwrap(),
    );
    assert_eq!(got["state"], "published");
    assert_eq!(got["brief"]["messageId"], published.message_id);
    assert_eq!(got["brief"]["sources"].as_array().unwrap().len(), 1);
    assert_eq!(got["brief"]["sources"][0]["taskId"], normal_id);
    assert_clean(got["brief"]["text"].as_str().unwrap());

    let hist = data(
        pa.pa_brief_history(request(&epoch, json!({"cursor": null})))
            .await
            .unwrap(),
    );
    assert_eq!(hist["items"], json!([got["brief"]]));

    let main_msgs = data(
        pa.pa_messages_get(request(
            &epoch,
            json!({"taskId": null, "cursor": null}),
        ))
        .await
        .unwrap(),
    );
    let mut saw_brief_notice = false;
    for msg in main_msgs["items"].as_array().unwrap() {
        let text = msg["text"].as_str().unwrap();
        assert_clean(text);
        if msg["origin"] == "notice" {
            assert!(!text.contains(DEFERRED_PROMPT));
            if msg["messageId"] == published.message_id {
                assert!(text.contains(NORMAL_PROMPT));
                saw_brief_notice = true;
            }
        }
    }
    assert!(saw_brief_notice);

    // 3. IPC snapshot stays unchanged: no private fields leaked, approval stays on original task.
    let snap = data(
        pa.pa_snapshot_get(request(&epoch, json!({})))
            .await
            .unwrap(),
    );
    let snap_tasks = snap["tasks"].as_array().unwrap();
    for row in snap_tasks {
        assert!(row.get("putOff").is_none());
        assert!(row.get("put_off").is_none());
        assert!(row.get("private_action").is_none());
        assert!(row.get("private_note").is_none());
    }
    let approval_row = snap_tasks
        .iter()
        .find(|t| t["taskId"] == approval_id)
        .unwrap();
    assert_eq!(approval_row["state"], "waiting");
    assert_eq!(approval_row["waiting"]["kind"], "approval");
    assert_eq!(executed.load(Ordering::SeqCst), 0);

    // 4. Deferring normal_id later preserves manual idempotency and turns a fresh request silent.
    let hold_normal = running
        .harness
        .submit(&format!("PUTOFF:{normal_id}"))
        .unwrap();
    wait_reply(&running.harness, &hold_normal, "已搁置").await;

    let replay = data(
        pa.pa_brief_generate(request(
            &epoch,
            json!({"inputId": input_id, "expectedRevision": "0"}),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(replay, got);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);

    let fresh_id = key();
    let silent = data(
        pa.pa_brief_generate(request(
            &epoch,
            json!({"inputId": fresh_id, "expectedRevision": "0"}),
        ))
        .await
        .unwrap(),
    );
    assert_eq!(silent["state"], "noNewSources");
    assert!(silent["brief"].is_null());
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(executed.load(Ordering::SeqCst), 0);

    account.set_nonblocking(true).unwrap();
    assert_eq!(
        account.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
