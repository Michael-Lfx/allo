use super::*;

#[path = "intent.rs"]
mod intent;

const GOAL: &str =
    "请独立比较高铁、飞机和自驾三个方案，只在主聊回复，不创建文件。";
const QUOTE: &str = "只在主聊回复，不创建文件";
const ANSWER: &str = "高铁方便市区往返，飞机适合远程，自驾可以随时停靠。";

fn request(ctx: &Context, goal: &str, message: bool) -> Content {
    delegate(ctx, goal, message, "delegate")
}
fn delegate(ctx: &Context, goal: &str, message: bool, id: &str) -> Content {
    let tool = ctx.tools.iter().find(|t| t.name == "chat_start").unwrap();
    let mut args = json!({"title":"出行比较","brief":goal});
    assert!(
        tool.parameters.as_value()["properties"]["reply_in_chat"].is_object()
    );
    if message {
        args["reply_in_chat"] = json!(QUOTE);
    }
    Content::tool_call(id, "chat_start", args)
}

fn terminal(s: &Snapshot) -> bool {
    !s.tasks.is_empty()
        && s.tasks.iter().all(|t| {
            matches!(
                t.status.as_str(),
                "done" | "interrupted" | "unreported" | "incomplete"
            )
        })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_result_is_delivered_once_and_reopens_without_creating_a_file() {
    let (_dir, root, trace) = Trace::new("chat-answer-");
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let content = if last == Some("say") {
            Content::text("done")
        } else if input.starts_with("<task_events>") {
            assert!(input.contains(ANSWER));
            Content::tool_call(
                "report",
                "say",
                json!({"text":ANSWER,"complete":true}),
            )
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => request(ctx, GOAL, true),
                Some("chat_start") => Content::tool_call(
                    "ack",
                    "say",
                    json!({"text":"已交给出行比较。"}),
                ),
                _ => panic!("unexpected main call"),
            }
        } else {
            assert!(input.contains(GOAL));
            assert_read_only(ctx);
            Content::text(ANSWER)
        };
        respond(model, content, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    let parent = trace.submit(&h, GOAL);
    let end = trace.wait(&h, "text delivered", terminal).await;
    let [task] = end.tasks.as_slice() else {
        panic!("one task expected")
    };
    assert_eq!(task.received, 1);
    assert_eq!(task.report.as_deref(), Some(ANSWER));
    assert_eq!(
        task.status, "done",
        "review of a requested chat-only result"
    );
    let check = |s: &Snapshot| {
        assert!(s.messages.iter().all(|m| m.assets.is_empty()));
        let reports = s
            .messages
            .iter()
            .filter(|m| m.origin == "report" && m.task_id.is_none())
            .collect::<Vec<_>>();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].reply_to.as_ref(), Some(&parent));
        assert_eq!(reports[0].text, ANSWER);
        let work = s
            .messages
            .iter()
            .filter(|m| m.origin == "work")
            .collect::<Vec<_>>();
        assert_eq!(work.len(), 1);
        assert_eq!(work[0].task_id.as_deref(), Some(task.id.as_str()));
        assert_eq!(work[0].reply_to.as_ref(), Some(&parent));
        assert_eq!(work[0].text, ANSWER);
        assert_ne!(work[0].id, reports[0].id);
        assert!(work[0].turn_id.is_some());
        assert_eq!(work[0].turn_id, reports[0].turn_id);
        assert_ne!(
            work[0].turn_id,
            s.messages.iter().find(|m| m.id == parent).unwrap().turn_id
        );
        reports[0].id.clone()
    };
    let id = check(&end);
    drop(h);
    let reopened = open(&root, stream_fn(|_, _, _| panic!("must not rerun")));
    assert_eq!(check(&reopened.snapshot().unwrap()), id);
}

fn assert_read_only(ctx: &Context) {
    assert!(ctx.tools.iter().any(|t| t.name == "ask_question"));
    assert!(ctx.tools.iter().all(|t| matches!(
        t.name.as_str(),
        "ask_question" | "progress_report" | "TodoWrite"
    )));
}

fn acknowledge() -> Content {
    Content::tool_call("ack", "say", json!({"text":"已记录出行要求。"}))
}

fn task_event(input: &str) -> Value {
    let raw = input
        .strip_prefix("<task_events>")
        .unwrap()
        .strip_suffix("</task_events>")
        .unwrap();
    serde_json::from_str(raw).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_document_a_private_draft_and_a_changed_answer_all_stay_private()
 {
    for (message, write) in [(false, false), (false, true), (true, false)] {
        let (_dir, root, trace) = Trace::new("no-release-");
        let log = trace.clone();
        let goal = if message {
            GOAL
        } else {
            "请比较出行方式，交付一份 Markdown 文件。"
        };
        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let last = last_tool(ctx).map(|x| x.tool_name.as_str());
            let c = if last == Some("say") {
                Content::text("done")
            } else if input.starts_with("<task_events>") {
                let event = task_event(&input);
                assert_eq!(event["answer"], ANSWER);
                assert_eq!(event["files"], json!([]));
                assert_eq!(event.get("reply_in_chat").is_some(), message);
                Content::tool_call(
                    "review",
                    "say",
                    json!({"text":"已发文件","complete":true}),
                )
            } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                match last {
                    None => request(ctx, goal, message),
                    Some("chat_start") => acknowledge(),
                    _ => panic!("unexpected call"),
                }
            } else if write && last.is_none() {
                make_file(None, "private.md", ANSWER)
            } else {
                if write {
                    assert_eq!(last, Some("write"));
                }
                Content::text(ANSWER)
            };
            respond(model, c, log.clone(), None, opts.signal.clone())
        });
        let h = open(&root, stream);
        trace.submit(&h, goal);
        let end = trace.wait(&h, "refused", terminal).await;
        assert_eq!(end.tasks[0].status, "interrupted");
        assert!(end.tasks[0].staged.is_empty());
        assert_eq!(end.tasks[0].report.as_deref(), Some(ANSWER));
        assert!(!end.messages.iter().any(|m| matches!(
            m.origin.as_str(),
            "work" | "report"
        ) || !m.assets.is_empty()
            || m.text == ANSWER));
    }
}

const ROUTES: [&str; 2] = [
    "比较高铁和飞机，只在主聊回复，不创建文件。",
    "比较自驾和骑行，只在主聊回复，不创建文件。",
];
const RESULTS: [&str; 2] = [
    "高铁进城方便，飞机适合远程。",
    "自驾方便带行李，骑行适合短途。",
];
const SHORTER: &str = "第二项保留短途的建议，精简为一句。";
const FINAL: &str = "短途建议骑行。";

fn approve_current(event: &Value) -> Content {
    let current = &event["reply_in_chat"]["update"]["for_input"];
    if current.is_string() {
        return Content::tool_call(
            "publish",
            "say",
            json!({"complete":true,"reply_for":current}),
        );
    }
    approve()
}

fn approve() -> Content {
    Content::tool_call("publish", "say", json!({"complete":true}))
}

fn amend(h: &Harness, task: &Task, text: &str) -> String {
    let id = uuid::Uuid::now_v7().to_string();
    let input=serde_json::from_value(json!({
        "inputId":id,"taskId":task.id,"expectedRevision": task.revision.to_string(),
        "kind":"message","text":text,"uploadIds":[],"waitId":null
    })).unwrap();
    let landed = h.input_submit(input).unwrap();
    assert_eq!(landed.intake, "accepted");
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_title_reverse_order_then_one_side_revision_keeps_the_other_task()
{
    for change in [
        SHORTER,
        "请把刚才的答案缩短，不要生成文件。",
        "请把刚才的答案缩短，不要生成文件！",
        "Shorten the answer, no files!",
    ] {
        exercise_pair_revision(change).await;
    }
}

async fn exercise_pair_revision(change: &'static str) {
    let (_dir, root, trace) = Trace::new("chat-pair-");
    let log = trace.clone();
    let first = Arc::new(Pause::default());
    let gate = first.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let mut wait = None;
        let contents = if last == Some("say") {
            vec![Content::text("done")]
        } else if input.starts_with("<task_events>") {
            let facts = task_event(&input);
            assert!(
                facts["reply_in_chat"]["request"]
                    .as_str()
                    .unwrap()
                    .contains(QUOTE)
            );
            if let Some(update) = facts["reply_in_chat"].get("update") {
                if update["allow_reply"] != true {
                    return respond(
                        model,
                        Content::tool_call(
                            "gap",
                            "say",
                            json!({"complete":false,"text":"","gap":"confirmation"}),
                        ),
                        log.clone(),
                        None,
                        opts.signal.clone(),
                    );
                }
                assert_eq!(update["allow_document"], false);
                assert!(
                    ctx.tools.iter().filter(|t| t.name == "chat_send").all(
                        |t| t.parameters.as_value()["properties"]
                            .get("document_for")
                            .is_none()
                    )
                );
            }
            vec![approve_current(&facts)]
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => vec![
                    delegate(ctx, ROUTES[0], true, "a"),
                    delegate(ctx, ROUTES[1], true, "b"),
                ],
                Some("chat_start") => vec![acknowledge()],
                _ => panic!("unexpected call"),
            }
        } else {
            assert_read_only(ctx);
            let result = if input.contains(change) {
                let history = serde_json::to_string(&ctx.messages).unwrap();
                assert!(
                    history.contains(RESULTS[1]),
                    "previous published B is missing"
                );
                assert!(
                    !history.contains(RESULTS[0]),
                    "sibling answer contaminated B"
                );
                FINAL
            } else if input.contains(ROUTES[0]) {
                wait = Some(gate.enter());
                RESULTS[0]
            } else {
                assert!(input.contains(ROUTES[1]));
                RESULTS[1]
            };
            vec![Content::text(result)]
        };
        respond_batch(model, contents, log.clone(), wait, opts.signal.clone())
    });
    let h = open(&root, stream);
    let main = trace.submit(&h, &ROUTES.join(""));
    let half = trace
        .wait(&h, "second ready", |s| {
            first.entered()
                && s.tasks.len() == 2
                && s.messages
                    .iter()
                    .any(|m| m.origin == "report" && m.text == RESULTS[1])
        })
        .await;
    assert_eq!(half.tasks.iter().filter(|t| t.status == "done").count(), 1);
    first.release.notify_one();
    let both = trace.wait(&h, "both done", terminal).await;
    assert!(
        both.tasks
            .iter()
            .all(|t| t.title == "出行比较" && t.status == "done")
    );
    let b = both
        .tasks
        .iter()
        .find(|t| t.report.as_deref() == Some(RESULTS[1]))
        .unwrap();
    let side = amend(&h, b, change);
    let end = trace
        .wait(&h, "side revised", |s| {
            terminal(s) && s.tasks.iter().any(|t| t.revision == 2)
        })
        .await;
    let verify = |s: &Snapshot| {
        let main_replies = s
            .messages
            .iter()
            .filter(|m| m.origin == "report")
            .collect::<Vec<_>>();
        assert_eq!(
            main_replies
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            [RESULTS[1], RESULTS[0]]
        );
        for report in &main_replies {
            let copies = s
                .messages
                .iter()
                .filter(|m| m.origin == "work" && m.turn_id == report.turn_id)
                .collect::<Vec<_>>();
            assert_eq!(copies.len(), 1);
            assert_eq!(copies[0].text, report.text);
            assert_eq!(
                copies[0].task_id.as_ref() == Some(&b.id),
                report.text == RESULTS[1]
            );
            assert_eq!(copies[0].reply_to.as_ref(), Some(&main));
            assert_eq!(report.reply_to.as_ref(), Some(&main));
        }
        let done = s
            .messages
            .iter()
            .filter(|m| m.text == FINAL)
            .collect::<Vec<_>>();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].origin, "work");
        assert_eq!(done[0].reply_to.as_ref(), Some(&side));
        assert_eq!(done[0].task_id.as_ref(), Some(&b.id));
        assert!(main_replies.iter().all(|r| r.turn_id != done[0].turn_id));
        assert_eq!(s.tasks.iter().find(|t| t.id != b.id).unwrap().revision, 1);
        assert_eq!(s.tasks.iter().find(|t| t.id == b.id).unwrap().received, 2);
    };
    verify(&end);
    drop(h);
    let reopened = open(&root, stream_fn(|_, _, _| panic!("must not rerun")));
    verify(&reopened.snapshot().unwrap());
}

const RESEND: &str = "把上一项的核对继续完，给我原来的答案。";
const REPLACE: &str = "改成只推荐一种适合中短途的方案。";
const FIXED: &str = "中短途建议选高铁。";

#[derive(Default)]
struct Review {
    first: Arc<Pause>,
    work: AtomicUsize,
    checks: AtomicUsize,
    resumes: AtomicUsize,
    queued: Notify,
}

fn review_stream(log: Arc<Trace>, review: Arc<Review>) -> StreamFn {
    stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx);
        let mut gate = None;
        let content = if let Some(tool) = last {
            match tool.tool_name.as_str() {
                "chat_start" => acknowledge(),
                "chat_list" => {
                    let raw = Content::text_only(&tool.content, "");
                    assert!(
                        !raw.contains(ANSWER),
                        "unreviewed Work text entered Main"
                    );
                    let tasks: Vec<Value> = serde_json::from_str(&raw).unwrap();
                    assert_eq!(tasks.len(), 1);
                    assert!(tasks[0]["report"].is_null());
                    Content::tool_call(
                        "resume",
                        "chat_resume",
                        json!({"task":tasks[0]["id"]}),
                    )
                }
                "chat_resume" => {
                    assert!(
                        !Content::text_only(&tool.content, "").contains(ANSWER)
                    );
                    review.resumes.fetch_add(1, Ordering::SeqCst);
                    acknowledge()
                }
                "say" => Content::text("done"),
                _ => panic!("unexpected tool"),
            }
        } else if input.starts_with("<task_events>") {
            let current = task_event(&input);
            if review.checks.fetch_add(1, Ordering::SeqCst) == 0 {
                assert_eq!(current["answer"], ANSWER);
                gate = Some(review.first.enter());
                let token = opts.signal.clone();
                let received = review.clone();
                tokio::spawn(async move {
                    token.cancelled().await;
                    received.queued.notify_one();
                });
            }
            approve_current(&current)
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            if input == QUESTION {
                Content::tool_call(
                    "fence",
                    "say",
                    json!({"text":SHORT,"kind":"answer"}),
                )
            } else if input == RESEND {
                Content::tool_call("lookup", "chat_list", json!({}))
            } else {
                assert_eq!(input, GOAL);
                request(ctx, GOAL, true)
            }
        } else {
            assert_read_only(ctx);
            review.work.fetch_add(1, Ordering::SeqCst);
            Content::text(if input.contains(REPLACE) {
                FIXED
            } else {
                ANSWER
            })
        };
        respond(model, content, log.clone(), gate, opts.signal.clone())
    })
}

async fn wait_review(h: &Harness, trace: &Trace, review: &Review) -> Snapshot {
    trace.submit(h, GOAL);
    let locked = trace
        .wait(h, "pending approval", |s| {
            review.first.entered()
                && s.tasks.len() == 1
                && s.tasks[0].status == "pending_report"
                && s.messages
                    .iter()
                    .any(|m| m.id == s.tasks[0].source && m.status == "done")
        })
        .await;
    assert!(locked.messages.iter().all(|m| m.text != ANSWER));
    locked
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_then_explicit_resend_reviews_the_same_answer_and_never_repeats_work()
 {
    let (_dir, root, trace) = Trace::new("chat-resume-");
    let review = Arc::new(Review::default());
    let h = open(&root, review_stream(trace.clone(), review.clone()));
    let pending = wait_review(&h, &trace, &review).await;
    let task = &pending.tasks[0];
    drop(h);
    let h = open(&root, review_stream(trace.clone(), review.clone()));
    review.first.release.notify_one();
    let cold = h.snapshot().unwrap();
    assert_eq!(cold.tasks[0].status, "interrupted");
    assert_eq!(cold.tasks[0].report.as_deref(), Some(ANSWER));
    assert!(cold.messages.iter().all(|m| m.text != ANSWER));
    assert_eq!(review.checks.load(Ordering::SeqCst), 1);
    let resume = trace.submit(&h, RESEND);
    let done = trace
        .wait(&h, "repeated review", |s| {
            s.tasks[0].status == "done"
                && s.messages
                    .iter()
                    .any(|m| m.id == resume && m.status == "done")
        })
        .await;
    assert_eq!(done.tasks[0].revision, 1);
    assert_eq!(review.resumes.load(Ordering::SeqCst), 1);
    assert_eq!(review.work.load(Ordering::SeqCst), 1);
    assert_eq!(review.checks.load(Ordering::SeqCst), 2);
    let sent = done
        .messages
        .iter()
        .filter(|m| m.text == ANSWER)
        .collect::<Vec<_>>();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].reply_to.as_ref(), Some(&task.source));
    assert_eq!(sent[1].task_id.as_ref(), Some(&task.id));
    assert_eq!(sent[0].turn_id, sent[1].turn_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_after_side_amendment_cannot_publish_the_old_answer() {
    let (_dir, root, trace) = Trace::new("late-chat-");
    let review = Arc::new(Review::default());
    let h = open(&root, review_stream(trace.clone(), review.clone()));
    let pending = wait_review(&h, &trace, &review).await;
    let side = amend(&h, &pending.tasks[0], REPLACE);
    let revised_pending = trace
        .wait(&h, "revised answer pending review", |s| {
            s.tasks[0].revision == 2
                && s.tasks[0].received == 2
                && s.tasks[0].status == "pending_report"
                && s.tasks[0].report.as_deref() == Some(FIXED)
        })
        .await;
    assert_eq!(review.work.load(Ordering::SeqCst), 2);
    assert_eq!(review.checks.load(Ordering::SeqCst), 1);
    assert!(
        revised_pending
            .messages
            .iter()
            .all(|m| m.text != ANSWER && m.text != FIXED)
    );
    review.first.release.notify_one();
    tokio::time::timeout(STEP, review.queued.notified())
        .await
        .expect("Pi finished first review");
    assert_eq!(*review.first.accepted.lock().unwrap(), Some(true));
    let fence = trace.submit(&h, QUESTION);
    let after_old = trace
        .wait(&h, "after late verdict", |s| {
            s.messages
                .iter()
                .any(|m| m.id == fence && m.status == "done")
        })
        .await;
    assert_eq!(after_old.tasks[0].revision, 2);
    assert_eq!(after_old.tasks[0].received, 2);
    assert_eq!(after_old.tasks[0].status, "pending_report");
    assert!(after_old.messages.iter().all(|m| m.text != ANSWER));
    assert_eq!(review.checks.load(Ordering::SeqCst), 1);
    let done = trace
        .wait(&h, "revised answer delivered", |s| {
            s.tasks[0].revision == 2
                && s.tasks[0].received == 2
                && s.tasks[0].status == "done"
        })
        .await;
    assert_eq!(done.tasks.len(), 1);
    assert_eq!(done.tasks[0].id, pending.tasks[0].id);
    assert_eq!(done.tasks[0].source, pending.tasks[0].source);
    assert_eq!(done.tasks[0].requests.len(), 2);
    assert_eq!(done.tasks[0].requests[0].parent, pending.tasks[0].source);
    assert_eq!(done.tasks[0].requests[0].brief, GOAL);
    assert_eq!(done.tasks[0].requests[1].parent, side);
    assert_eq!(done.tasks[0].requests[1].brief, REPLACE);
    assert_eq!(review.work.load(Ordering::SeqCst), 2);
    assert_eq!(review.checks.load(Ordering::SeqCst), 2);
    assert!(done.messages.iter().all(|m| m.text != ANSWER));
    assert!(done.messages.iter().all(|m| m.assets.is_empty()));
    let latest = done
        .messages
        .iter()
        .filter(|m| m.text == FIXED)
        .collect::<Vec<_>>();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].origin, "work");
    assert_eq!(latest[0].reply_to.as_ref(), Some(&side));
    assert_eq!(latest[0].task_id.as_ref(), Some(&pending.tasks[0].id));
}

const FILE_REQUEST: &str = "请比较出行方式，交付一份 Markdown 文件。";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_quote_from_a_document_request_cannot_change_the_delivery_kind() {
    for (original, quote) in [
        (FILE_REQUEST, "交付一份 Markdown 文件"),
        (FILE_REQUEST, "请比较出行方式"),
        ("不要只在主聊回复，必须交付文件。", "不要只在主聊回复"),
        ("请交付 Markdown 文件，只在主聊回复。", "只在主聊回复"),
        ("只在主聊回复，同时请提供 PDF 文件。", "只在主聊回复"),
    ] {
        let (_dir, root, trace) = Trace::new("chat-denied-");
        let log = trace.clone();
        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let c = if let Some(Message::ToolResult(r)) = ctx.messages.last() {
                if r.tool_name == "say" || r.is_error {
                    Content::text("done")
                } else {
                    acknowledge()
                }
            } else if input.starts_with("<task_events>") {
                approve()
            } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"出行比较","brief":original,"reply_in_chat":quote}),
                )
            } else {
                Content::text(ANSWER)
            };
            respond(model, c, log.clone(), None, opts.signal.clone())
        });
        let h = open(&root, stream);
        let parent = trace.submit(&h, original);
        let end = trace
            .wait(&h, "misclassified", |s| {
                s.messages.iter().any(|m| {
                    m.id == parent
                        && matches!(m.status.as_str(), "interrupted" | "done")
                }) && (s.tasks.is_empty() || terminal(s))
            })
            .await;
        assert!(
            end.tasks.is_empty(),
            "the phrase {quote} authorized a text-only task"
        );
        assert!(!end.messages.iter().any(|m| m.text == ANSWER));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_explicit_document_amendment_cannot_reuse_chat_delivery_permission()
{
    for change in [
        FILE_REQUEST,
        "别忘了把对比结果生成一份 Markdown 文件。",
        "请附一份 PDF。",
        "请创建一份 Markdown 文件。",
        "Export it as a document.",
    ] {
        require_file(change).await;
    }
}

async fn require_file(change: &'static str) {
    let (_dir, root, trace) = Trace::new("chat-to-file-");
    let log = trace.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let c = if let Some(tool) = last_tool(ctx) {
            if tool.tool_name == "say" {
                Content::text("done")
            } else {
                acknowledge()
            }
        } else if input.starts_with("<task_events>") {
            let answer = task_event(&input)["answer"].clone();
            Content::tool_call(
                "review",
                "say",
                json!({"text":answer,"complete":true}),
            )
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            request(ctx, GOAL, true)
        } else {
            Content::text(if input.contains(change) {
                WORK_REPLY
            } else {
                ANSWER
            })
        };
        respond(model, c, log.clone(), None, opts.signal.clone())
    });
    let h = open(&root, stream);
    trace.submit(&h, GOAL);
    let first = trace.wait(&h, "first done", terminal).await;
    assert_eq!(first.tasks[0].status, "done");
    let side = amend(&h, &first.tasks[0], change);
    let end = trace
        .wait(&h, "document requested", |s| {
            terminal(s) && s.tasks[0].revision == 2
        })
        .await;
    assert_ne!(
        end.tasks[0].status, "done",
        "there was no staged document for {change}"
    );
    assert!(
        !end.messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&side))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reissuing_the_same_goal_with_changed_delivery_cannot_create_another_work()
 {
    for first_chat in [true, false] {
        let (_dir, root, trace) = Trace::new("chat-conflict-");
        let log = trace.clone();
        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let replies =
                if let Some(Message::ToolResult(r)) = ctx.messages.last() {
                    if r.tool_name == "say" || r.is_error {
                        vec![Content::text("done")]
                    } else {
                        vec![acknowledge()]
                    }
                } else if input.starts_with("<task_events>") {
                    vec![Content::tool_call(
                        "hold",
                        "say",
                        json!({"complete":false,"text":"","gap":"conflict"}),
                    )]
                } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                    vec![
                        delegate(ctx, GOAL, first_chat, "a"),
                        delegate(ctx, GOAL, !first_chat, "b"),
                    ]
                } else {
                    vec![Content::text(ANSWER)]
                };
            respond_batch(
                model,
                replies,
                log.clone(),
                None,
                opts.signal.clone(),
            )
        });
        let h = open(&root, stream);
        let id = trace.submit(&h, GOAL);
        let end = trace
            .wait(&h, "same goal", |s| {
                s.messages.iter().any(|m| {
                    m.id == id
                        && matches!(m.status.as_str(), "interrupted" | "done")
                }) && terminal(s)
            })
            .await;
        assert_eq!(end.tasks.len(), 1);
        assert_eq!(h.input_get(&id).unwrap().links.len(), 1);
    }
}

const DOC_GOAL: &str = "另写一份骑行攻略 Markdown 文件。";
const DOCUMENT: &str = "# 骑行要点\n\n出发前核对路线，保留休息时间。";
const CHANGE_TO_FILE: &str = "请创建一份 Markdown 文件。";

fn answer_or_document(
    input: &str,
    last: Option<&str>,
    ctx: &Context,
) -> Content {
    if last == Some("say") {
        return Content::text("done");
    }
    if input.starts_with("<task_events>") {
        let event = task_event(input);
        if let Some(chat) = event.get("reply_in_chat") {
            let update = &chat["update"];
            if update.is_object() {
                assert_eq!(update["allow_document"], true);
                assert_eq!(update["allow_reply"], false);
                assert_eq!(event["files"], json!([]));
                return Content::tool_call(
                    "revise",
                    "chat_send",
                    json!({
                        "chatId":event["task"],"document_for":update["for_input"],
                        "text":"按本次要求将比较结果整理成 Markdown 文件。"
                    }),
                );
            }
            return approve();
        }
        assert_eq!(event["files"].as_array().unwrap().len(), 1);
        return Content::tool_call(
            "publish",
            "say",
            json!({"text":"请查看文档。","complete":true}),
        );
    }
    if last == Some("execute_action") {
        assert!(ctx.tools.iter().any(|t| t.name == "edit"));
        return Content::text(WORK_REPLY);
    }
    if ctx.tools.iter().any(|t| t.name == "write") {
        if input.contains(CHANGE_TO_FILE) {
            assert!(
                serde_json::to_string(&ctx.messages)
                    .unwrap()
                    .contains(ANSWER)
            );
            return make_file(last, "comparison.md", ANSWER);
        }
        assert!(input.contains(DOC_GOAL));
        return make_file(last, "cycling.md", DOCUMENT);
    }
    assert_read_only(ctx);
    if input.contains(CHANGE_TO_FILE) {
        return Content::text("当前需要以文件形式交付，尚未生成文件。");
    }
    Content::text(ANSWER)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mixed_delivery_uses_the_goal_and_only_an_explicit_revision_can_switch_to_a_file()
 {
    for (mixed, during_review) in [(true, false), (false, false), (false, true)]
    {
        let (_dir, root, trace) = Trace::new("chat-scope-");
        let first_review = Arc::new(Pause::default());
        let hold = first_review.clone();
        let log = trace.clone();
        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let last = last_tool(ctx).map(|r| r.tool_name.as_str());
            let steps = if ctx.tools.iter().any(|t| t.name == "chat_start") {
                match last {
                    None if mixed => vec![
                        delegate(ctx, GOAL, true, "a"),
                        delegate(ctx, DOC_GOAL, false, "b"),
                    ],
                    None => vec![request(ctx, GOAL, true)],
                    Some("chat_start") => vec![acknowledge()],
                    Some("say") => vec![Content::text("done")],
                    _ => panic!("unexpected main step"),
                }
            } else {
                vec![answer_or_document(&input, last, ctx)]
            };
            let wait = (during_review
                && input.starts_with("<task_events>")
                && last.is_none()
                && task_event(&input)["requests"].as_array().unwrap().len()
                    == 2
                && task_event(&input)["reply_in_chat"]["update"].is_object())
            .then(|| hold.enter());
            respond_batch(model, steps, log.clone(), wait, opts.signal.clone())
        });
        let h = open(&root, stream);
        let parent = trace.submit(
            &h,
            &if mixed {
                format!("{GOAL}{DOC_GOAL}")
            } else {
                GOAL.to_owned()
            },
        );
        let first = trace
            .wait(&h, "first deliveries", |s| {
                s.tasks.len() == if mixed { 2 } else { 1 }
                    && terminal(s)
                    && s.messages
                        .iter()
                        .any(|m| m.id == parent && m.status == "done")
            })
            .await;
        assert!(first.tasks.iter().all(|t| t.status == "done"));
        let original = first
            .tasks
            .iter()
            .find(|t| t.report.as_deref() == Some(ANSWER))
            .unwrap();
        let (source, final_state, expected) = if mixed {
            (parent.clone(), first, DOCUMENT)
        } else {
            let mut side = amend(&h, original, CHANGE_TO_FILE);
            if during_review {
                let pending = trace
                    .wait(&h, "file change awaiting review", |s| {
                        first_review.entered()
                            && s.tasks[0].revision == 2
                            && s.tasks[0].status == "pending_report"
                    })
                    .await;
                side = amend(&h, &pending.tasks[0], "标题改短一点。");
                first_review.release.notify_one();
            }
            let state = trace
                .wait(&h, "file after revision", |s| {
                    terminal(s) && s.tasks[0].revision >= 2
                })
                .await;
            assert_eq!(state.tasks[0].id, original.id);
            assert_eq!(
                state.tasks[0].received,
                if during_review { 4 } else { 3 }
            );
            assert_eq!(state.tasks[0].feedback.len(), 1);
            assert_eq!(state.tasks[0].status, "done");
            (side, state, ANSWER)
        };
        assert_eq!(
            final_state
                .messages
                .iter()
                .filter(|m| m.text == ANSWER
                    && m.origin == "report"
                    && m.reply_to.as_ref() == Some(&parent))
                .count(),
            1
        );
        let assets = final_state
            .messages
            .iter()
            .filter(|m| m.reply_to.as_ref() == Some(&source))
            .flat_map(|m| &m.assets)
            .collect::<Vec<_>>();
        assert_eq!(assets.len(), 1);
        assert_eq!(
            h.open_asset(&source, &assets[0].id).unwrap(),
            expected.as_bytes()
        );
        let file_task = final_state
            .tasks
            .iter()
            .find(|t| t.id == assets[0].task)
            .unwrap();
        assert_eq!(file_task.revision, assets[0].revision);
        if mixed {
            assert_eq!(file_task.requests[0].brief, DOC_GOAL);
        }
        drop(h);
        let reopened =
            open(&root, stream_fn(|_, _, _| panic!("no new model turn")));
        assert_eq!(
            reopened.open_asset(&source, &assets[0].id).unwrap(),
            expected.as_bytes()
        );
    }
}
