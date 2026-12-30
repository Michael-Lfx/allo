use super::*;
use flowy_pa_harness::{Input, UploadBinding};

const ALL: &str =
    "附件与任务无关。请分别整理五份计划，主题为甲、乙、丙、丁、戊。";
const WRONG: &str = "五项都已创建。";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_batch_cannot_announce_five_starts_before_receiving_the_limit() {
    overflow(Some(json!({"text":WRONG})), false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_prepared_answer_cannot_override_the_limit_notice() {
    overflow(Some(json!({"text":WRONG,"kind":"answer"})), false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_prepared_clarification_cannot_override_the_limit_notice() {
    overflow(Some(json!({"text":WRONG,"kind":"clarification"})), false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_private_limit_receipt_must_survive_a_silent_main_turn() {
    overflow(None, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resolving_an_attachment_at_capacity_and_refusing_twice_yields_one_notice()
 {
    overflow(Some(json!({"text":WRONG})), true).await;
}

async fn overflow(premature: Option<Value>, late_selection: bool) {
    let (_dir, root, trace) = Trace::new("batch-");
    let workers: Arc<[Arc<Pause>; 5]> = Arc::default();
    let busy = workers.clone();
    let log = trace.clone();
    let seen = Arc::new(AtomicUsize::new(0));
    let results = seen.clone();
    let topics = ["甲", "乙", "丙", "丁", "戊"];
    let stream = stream_fn(move |model, ctx, opts| {
        let mut hold = None;
        let steps = if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last_tool(ctx) {
                None => {
                    // One assistant message, including a repeated goal and an
                    // effect-free start with an unresolved attachment selection.
                    let mut calls = vec![];
                    for (i, n) in [0, 0, 1, 2, 3, 4].into_iter().enumerate() {
                        if i == if late_selection { 5 } else { 0 } {
                            calls.push(Content::tool_call(
                                "incomplete",
                                "chat_start",
                                json!({"title":"计划","brief":topics[n]}),
                            ));
                        }
                        calls.push(Content::tool_call(format!("start-{i}"), "chat_start",
                            json!({"title":"计划","brief":topics[n],"upload_ids":[],"uploads_unrelated":true})));
                    }
                    if late_selection {
                        calls.push(Content::tool_call("sixth","chat_start",json!({"title":"计划","brief":"己","upload_ids":[],"uploads_unrelated":true})));
                        calls.push(Content::tool_call(
                            "duplicate",
                            "say",
                            json!({"text":WRONG,"kind":"acknowledgement"}),
                        ));
                    }
                    if let Some(args) = &premature {
                        calls.push(Content::tool_call(
                            "premature",
                            "say",
                            args.clone(),
                        ));
                    }
                    calls
                }
                Some(_) => {
                    let starts: Vec<Value> = ctx
                        .messages
                        .iter()
                        .filter_map(|m| match m {
                            Message::ToolResult(r)
                                if r.tool_name == "chat_start" =>
                            {
                                Some(
                                    serde_json::from_str(&Content::text_only(
                                        &r.content, "",
                                    ))
                                    .unwrap(),
                                )
                            }
                            _ => None,
                        })
                        .collect();
                    assert_eq!(
                        starts.len(),
                        if late_selection { 8 } else { 7 }
                    );
                    let index = if late_selection { 0 } else { 1 };
                    assert_eq!(
                        starts[if late_selection { 5 } else { 0 }]["error"],
                        "upload_selection_required"
                    );
                    assert!(starts[index]["id"].is_string());
                    assert_eq!(starts[index]["id"], starts[index + 1]["id"]);
                    for receipt in &starts[6..] {
                        assert_eq!(receipt["error"], "task_limit");
                        assert_eq!(receipt["applied"], false);
                    }
                    results.fetch_add(1, Ordering::SeqCst);
                    vec![Content::text("done")]
                }
            }
        } else {
            let original = prompt(ctx);
            let index = topics
                .iter()
                .position(|&t| t == original)
                .expect("one of the five topics");
            hold = Some(busy[index].enter());
            vec![Content::text("done")]
        };
        respond_batch(model, steps, log.clone(), hold, opts.signal.clone())
    });
    let h = open(&root, stream);
    let upload = UploadBinding {
        upload_id: uuid::Uuid::now_v7().to_string(),
        name: "unused.md".to_owned(),
        text: "unused".to_owned(),
        sha256: format!("{:x}", Sha256::digest(b"unused")),
    };
    let input:Input=serde_json::from_value(json!({
        "inputId":uuid::Uuid::now_v7().to_string(),"taskId":null,"expectedRevision":null,
        "kind":"message","text":ALL,"uploadIds":[upload.upload_id],"waitId":null
    })).unwrap();
    let key = input.input_id.clone();
    h.input_submit_with_uploads(input.clone(), std::slice::from_ref(&upload))
        .unwrap();
    let s = trace
        .wait(&h, "batch settled", |s| {
            s.messages.iter().any(|m| {
                m.id == key
                    && (m.status == "interrupted"
                        || (m.status == "done"
                            && (s.tasks.len() != 4
                                || workers[..4].iter().all(|w| w.entered()))))
            })
        })
        .await;
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert_eq!(s.messages[0].status, "done");
    assert_eq!(s.tasks.len(), 4);
    assert_eq!(
        s.tasks
            .iter()
            .map(|t| t.requests[0].brief.as_str())
            .collect::<Vec<_>>(),
        topics[..4]
    );
    assert!(!workers[4].entered());
    let receipt = h.input_submit_with_uploads(input, &[upload]).unwrap();
    assert_eq!(receipt.links.len(), 4);
    let replies = s
        .messages
        .iter()
        .filter(|m| m.reply_to.as_deref() == Some(key.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        replies.len(),
        1,
        "the fifth refusal must reach the user exactly once"
    );
    assert_ne!(replies[0].text, WRONG);
    assert!(replies[0].text.contains("未创建"));
    assert!(replies[0].turn_id.is_some());
    assert_eq!(replies[0].turn_id, s.messages[0].turn_id);
    let reply_id = replies[0].id.clone();
    drop(h);
    for w in workers.iter() {
        w.release.notify_one();
    }
    let reopened = open(
        &root,
        stream_fn(|_, _, _| panic!("must not replay an accepted start")),
    );
    let cold = reopened.snapshot().unwrap();
    assert_eq!(cold.tasks.len(), 4);
    assert_eq!(reopened.input_get(&key).unwrap().links.len(), 4);
    assert_eq!(
        cold.messages
            .iter()
            .filter(|m| m.reply_to.as_ref() == Some(&key))
            .map(|m| &m.id)
            .collect::<Vec<_>>(),
        [&reply_id]
    );
}
