use super::*;

const SENTINEL: &str = "ORIGINAL_DRAFT_SENTINEL_9f2a";

fn work_file(root: &Path, task_id: &str, rev: u64, name: &str) -> PathBuf {
    root.join(format!("{:x}", Sha256::digest(OWNER.as_bytes())))
        .join("work")
        .join(task_id)
        .join(rev.to_string())
        .join(name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_draft_recovers_from_unmatched_and_ambiguous_edit_before_show() {
    let draft = format!(
        "{MD}\r\n{SENTINEL}\r\n示例一：命中 0 条。\r\n示例二：命中 0 条。\r\n"
    );
    let expected =
        draft.replacen("示例一：命中 0 条。", "示例一：命中 1 条。", 1);
    assert_ne!(draft, expected);
    let work_draft = draft.clone();
    let work_expected = expected.clone();
    let rejections = Arc::new(Mutex::new(Vec::<Value>::new()));
    let observed = Arc::clone(&rejections);

    exercise_single(&expected, move |context| {
        let Some(tool) = last_tool(context) else {
            return make_file(None, "fts5.md", &work_draft);
        };
        let read =
            |id| Content::tool_call(id, "read", json!({"name": "fts5.md"}));
        match tool.tool_call_id.as_str() {
            "write" => read("read-initial"),
            "read-initial" => {
                assert_eq!(Content::text_only(&tool.content, ""), work_draft);
                Content::tool_call(
                    "edit-missing",
                    "edit",
                    json!({"edits": [{
                        "old_string": "不存在的原稿片段",
                        "new_string": "示例一：命中 1 条。"
                    }]}),
                )
            }
            "edit-missing" => {
                let raw = Content::text_only(&tool.content, "");
                let receipt: Value =
                    serde_json::from_str(&raw).expect("structured receipt");
                assert_eq!(receipt["applied"], false);
                assert_eq!(receipt["error"], "old_string_not_found");
                assert_eq!(receipt["edit_number"], 1);
                assert!(
                    receipt["next"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
                );
                assert!(receipt.get("path").is_none());
                assert!(receipt.get("corrected").is_none());
                assert!(!raw.contains(SENTINEL), "leaked draft text: {raw}");
                assert!(!raw.contains("fts5.md"), "leaked path: {raw}");
                assert!(
                    !raw.contains("不存在的原稿片段"),
                    "echoed old_string: {raw}"
                );
                assert!(
                    context.tools.iter().any(|t| t.name == "write"),
                    "rejected edit must not mark draft corrected"
                );
                observed.lock().unwrap().push(receipt);
                read("read-after-missing")
            }
            "read-after-missing" => {
                assert_eq!(Content::text_only(&tool.content, ""), work_draft);
                Content::tool_call(
                    "edit-ambiguous",
                    "edit",
                    json!({"edits": [{
                        "old_string": "命中 0 条",
                        "new_string": "命中 1 条"
                    }]}),
                )
            }
            "edit-ambiguous" => {
                let raw = Content::text_only(&tool.content, "");
                let receipt: Value =
                    serde_json::from_str(&raw).expect("structured receipt");
                assert_eq!(receipt["applied"], false);
                assert_eq!(receipt["error"], "old_string_not_unique");
                assert_eq!(receipt["edit_number"], 1);
                assert!(
                    receipt["next"]
                        .as_str()
                        .is_some_and(|s| !s.trim().is_empty())
                );
                assert!(receipt.get("path").is_none());
                assert!(receipt.get("corrected").is_none());
                assert!(!raw.contains(SENTINEL), "leaked draft text: {raw}");
                assert!(!raw.contains("fts5.md"), "leaked path: {raw}");
                assert!(!raw.contains("命中 0 条"), "echoed old_string: {raw}");
                assert!(
                    context.tools.iter().any(|t| t.name == "write"),
                    "rejected edit must not mark draft corrected"
                );
                observed.lock().unwrap().push(receipt);
                read("read-after-ambiguous")
            }
            "read-after-ambiguous" => {
                assert_eq!(Content::text_only(&tool.content, ""), work_draft);
                Content::tool_call(
                    "edit-valid",
                    "edit",
                    json!({"edits": [{
                        "old_string": "示例一：命中 0 条。",
                        "new_string": "示例一：命中 1 条。"
                    }]}),
                )
            }
            "edit-valid" => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .expect("valid edit receipt");
                assert_eq!(receipt["path"], "fts5.md");
                assert_eq!(receipt["corrected"], true);
                assert!(receipt.get("applied").is_none());
                assert!(context.tools.iter().any(|t| t.name == "write"));
                make_file(Some("write"), "fts5.md", &work_expected)
            }
            "show" => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .expect("show receipt");
                assert_eq!(receipt["status"], "ok");
                assert_eq!(receipt["data"]["document"], work_expected);
                Content::text(WORK_REPLY)
            }
            other => panic!("unexpected work step {other}"),
        }
    })
    .await;

    let recorded = rejections.lock().unwrap();
    assert_eq!(recorded.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_draft_multi_edit_reports_second_mismatch_index_and_recovers() {
    let draft = format!(
        "{MD}\r\n{SENTINEL}\r\n示例一：命中 0 条。\r\n示例二：命中 0 条。\r\n"
    );
    let expected = draft
        .replacen("示例一：命中 0 条。", "示例一：命中 1 条。", 1)
        .replacen("示例二：命中 0 条。", "示例二：命中 2 条。", 1);
    assert_ne!(draft, expected);
    let work_draft = draft.clone();
    let work_expected = expected.clone();
    let rejections = Arc::new(Mutex::new(Vec::<Value>::new()));
    let observed = Arc::clone(&rejections);

    exercise_single(&expected, move |context| {
        let Some(tool) = last_tool(context) else {
            return make_file(None, "fts5.md", &work_draft);
        };
        match tool.tool_call_id.as_str() {
            "write" => Content::tool_call(
                "edit-batch-second-missing",
                "edit",
                json!({"edits": [
                    {
                        "old_string": "示例一：命中 0 条。",
                        "new_string": "示例一：命中 1 条。"
                    },
                    {
                        "old_string": "示例二：不存在的原稿片段",
                        "new_string": "示例二：命中 2 条。"
                    }
                ]}),
            ),
            "edit-batch-second-missing" => {
                let raw = Content::text_only(&tool.content, "");
                let receipt: Value =
                    serde_json::from_str(&raw).expect("structured receipt");
                assert_eq!(receipt["applied"], false);
                assert_eq!(receipt["error"], "old_string_not_found");
                assert_eq!(receipt["edit_number"], 2);
                let next = receipt["next"]
                    .as_str()
                    .expect("nonempty corrective guidance");
                assert!(!next.trim().is_empty());
                assert!(
                    next.contains("#2"),
                    "expected failing edit number in next: {next}"
                );
                assert!(receipt.get("path").is_none());
                assert!(receipt.get("corrected").is_none());
                assert!(!raw.contains(SENTINEL), "leaked draft text: {raw}");
                assert!(!raw.contains("fts5.md"), "leaked path: {raw}");
                assert!(
                    !raw.contains("示例一：命中 0 条。"),
                    "echoed first old_string: {raw}"
                );
                assert!(
                    !raw.contains("示例一：命中 1 条。"),
                    "echoed first new_string: {raw}"
                );
                assert!(
                    !raw.contains("示例二：不存在的原稿片段"),
                    "echoed second old_string: {raw}"
                );
                assert!(
                    !raw.contains("示例二：命中 2 条。"),
                    "echoed second new_string: {raw}"
                );
                assert!(
                    context.tools.iter().any(|t| t.name == "write"),
                    "rejected batch edit must not mark draft corrected"
                );
                observed.lock().unwrap().push(receipt);
                Content::tool_call(
                    "read-after-batch-missing",
                    "read",
                    json!({"name": "fts5.md"}),
                )
            }
            "read-after-batch-missing" => {
                assert_eq!(Content::text_only(&tool.content, ""), work_draft);
                Content::tool_call(
                    "edit-batch-valid",
                    "edit",
                    json!({"edits": [
                        {
                            "old_string": "示例一：命中 0 条。",
                            "new_string": "示例一：命中 1 条。"
                        },
                        {
                            "old_string": "示例二：命中 0 条。",
                            "new_string": "示例二：命中 2 条。"
                        }
                    ]}),
                )
            }
            "edit-batch-valid" => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .expect("valid edit receipt");
                assert_eq!(receipt["path"], "fts5.md");
                assert_eq!(receipt["corrected"], true);
                assert!(receipt.get("applied").is_none());
                assert!(context.tools.iter().any(|t| t.name == "write"));
                make_file(Some("write"), "fts5.md", &work_expected)
            }
            "show" => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .expect("show receipt");
                assert_eq!(receipt["status"], "ok");
                assert_eq!(receipt["data"]["document"], work_expected);
                Content::text(WORK_REPLY)
            }
            other => panic!("unexpected work step {other}"),
        }
    })
    .await;

    let recorded = rejections.lock().unwrap();
    assert_eq!(recorded.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revision_edit_recovers_from_mismatch_without_writing_until_valid_edit()
{
    const AMEND: &str = "只把示例一改成命中 1 条，其余保持原样。";
    let v1 = format!(
        "{MD}\r\n{SENTINEL}\r\n示例一：命中 0 条。\r\n示例二：命中 0 条。\r\n"
    );
    let v2 = v1.replacen("示例一：命中 0 条。", "示例一：命中 1 条。", 1);
    let (_dir, root, trace) = Trace::new("rev-edit-recover-");
    let log = Arc::clone(&trace);
    let v1_work = v1.clone();
    let v2_work = v2.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        log.record(json!({"model_request": ctx}));
        let input = prompt(ctx);
        let last = last_tool(ctx);
        let content = if input.starts_with("<task_events>") {
            report_response(ctx, &input, last.map(|r| r.tool_name.as_str()))
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last.map(|r| r.tool_name.as_str()) {
                None => Content::tool_call(
                    "create",
                    "chat_start",
                    json!({"title": TITLE, "brief": RESEARCH}),
                ),
                Some("chat_start") => Content::tool_call(
                    "ack",
                    "say",
                    json!({"text": "已接收 FTS5 调研。"}),
                ),
                Some("say") => Content::text("已受理。"),
                other => panic!("unexpected main step {other:?}"),
            }
        } else if !input.contains(AMEND) {
            make_file(last.map(|r| r.tool_name.as_str()), "fts5.md", &v1_work)
        } else {
            match last {
                None => Content::tool_call(
                    "rev-missing",
                    "edit",
                    json!({"edits": [{
                        "old_string": "二版不存在的片段",
                        "new_string": "示例一：命中 1 条。"
                    }]}),
                ),
                Some(tool) => match tool.tool_call_id.as_str() {
                    "rev-missing" => {
                        let raw = Content::text_only(&tool.content, "");
                        let receipt: Value = serde_json::from_str(&raw)
                            .expect("structured receipt");
                        assert_eq!(receipt["applied"], false);
                        assert_eq!(receipt["error"], "old_string_not_found");
                        assert_eq!(receipt["edit_number"], 1);
                        assert!(receipt.get("path").is_none());
                        assert!(!raw.contains(SENTINEL));
                        assert!(!raw.contains("fts5.md"));
                        assert!(!raw.contains("二版不存在的片段"));
                        Content::tool_call(
                            "rev-check-empty",
                            "read",
                            json!({"name": "fts5.md"}),
                        )
                    }
                    "rev-check-empty" => {
                        let receipt: Value = serde_json::from_str(
                            &Content::text_only(&tool.content, ""),
                        )
                        .expect("missing read receipt");
                        assert_eq!(receipt["status"], "error");
                        Content::tool_call(
                            "rev-overlap",
                            "edit",
                            json!({"edits": [
                                {"old_string": "示例一：命中 0", "new_string": "A"},
                                {"old_string": "一：命中 0 条。", "new_string": "B"}
                            ]}),
                        )
                    }
                    "rev-overlap" => {
                        let raw = Content::text_only(&tool.content, "");
                        let receipt: Value = serde_json::from_str(&raw)
                            .expect("overlap receipt");
                        assert_eq!(receipt["applied"], false);
                        assert_eq!(receipt["error"], "overlapping_edits");
                        assert!(receipt.get("edit_number").is_none());
                        assert!(receipt.get("path").is_none());
                        assert!(!raw.contains(SENTINEL));
                        assert!(!raw.contains("fts5.md"));
                        Content::tool_call(
                            "rev-valid",
                            "edit",
                            json!({"edits": [{
                                "old_string": "示例一：命中 0 条。",
                                "new_string": "示例一：命中 1 条。"
                            }]}),
                        )
                    }
                    "rev-valid" => {
                        let receipt: Value = serde_json::from_str(
                            &Content::text_only(&tool.content, ""),
                        )
                        .expect("valid rev2 edit receipt");
                        assert_eq!(receipt["path"], "fts5.md");
                        assert!(receipt.get("applied").is_none());
                        make_file(Some("write"), "fts5.md", &v2_work)
                    }
                    "show" => {
                        let receipt: Value = serde_json::from_str(
                            &Content::text_only(&tool.content, ""),
                        )
                        .expect("show receipt");
                        assert_eq!(receipt["status"], "ok");
                        assert_eq!(receipt["data"]["document"], v2_work);
                        Content::text(WORK_REPLY)
                    }
                    other => panic!("unexpected rev2 step {other}"),
                },
            }
        };
        respond(model, content, Arc::clone(&log), None, opts.signal.clone())
    });

    let h = open(&root, stream);
    let source = trace.submit(&h, RESEARCH);
    let first = trace
        .wait(&h, "v1 done", |s| {
            assert!(!s.tasks.iter().any(|t| t.status == "interrupted"));
            s.tasks.len() == 1 && s.tasks[0].status == "done"
        })
        .await;
    let v1_asset = trace.open(&h, &source, RESEARCH, "fts5.md", &v1);

    let amend_id = uuid::Uuid::now_v7().to_string();
    let input = serde_json::from_value(json!({
        "inputId": amend_id,
        "taskId": first.tasks[0].id,
        "expectedRevision": first.tasks[0].revision.to_string(),
        "kind": "message",
        "text": AMEND,
        "uploadIds": [],
        "waitId": null
    }))
    .unwrap();
    assert_eq!(h.input_submit(input).unwrap().intake, "accepted");

    trace
        .wait(&h, "v2 done", |s| {
            assert!(!s.tasks.iter().any(|t| t.status == "interrupted"));
            s.tasks.len() == 1
                && s.tasks[0].revision == 2
                && s.tasks[0].status == "done"
        })
        .await;
    let v2_asset = trace.open(&h, &amend_id, AMEND, "fts5.md", &v2);
    assert_ne!(v1_asset, v2_asset);
    assert_eq!(h.open_asset(&source, &v1_asset).unwrap(), v1.as_bytes());
    drop(h);

    let reopened =
        open(&root, stream_fn(|_, _, _| panic!("reopen must not rerun")));
    assert_eq!(
        reopened.open_asset(&source, &v1_asset).unwrap(),
        v1.as_bytes()
    );
    assert_eq!(
        reopened.open_asset(&amend_id, &v2_asset).unwrap(),
        v2.as_bytes()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edit_recovery_is_bounded_and_stops_on_third_mismatch() {
    let (_dir, root, trace) = Trace::new("edit-bound-");
    let log = Arc::clone(&trace);
    let edit_calls = Arc::new(AtomicUsize::new(0));
    let turns_after_limit = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&edit_calls);
    let extra = Arc::clone(&turns_after_limit);
    let draft = format!("{MD}\r\n{SENTINEL}\r\n");

    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let content = if input.starts_with("<task_events>") {
            panic!("interrupted work must never reach review");
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last_tool(ctx).map(|r| r.tool_name.as_str()) {
                None => Content::tool_call(
                    "create",
                    "chat_start",
                    json!({"title": TITLE, "brief": RESEARCH}),
                ),
                Some("chat_start") => Content::tool_call(
                    "ack",
                    "say",
                    json!({"text": "已接收 FTS5 调研。"}),
                ),
                Some("say") => Content::text("已受理。"),
                other => panic!("unexpected main step {other:?}"),
            }
        } else {
            match ctx.messages.last() {
                Some(Message::User(_)) => make_file(None, "fts5.md", &draft),
                Some(Message::ToolResult(r)) if r.tool_name == "write" => {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Content::tool_call(
                        "bad-1",
                        "edit",
                        json!({"edits": [{"old_string": "missing-1", "new_string": "x"}]}),
                    )
                }
                Some(Message::ToolResult(r)) if r.tool_name == "edit" => {
                    assert!(
                        !r.is_error,
                        "fatal error must not reach next turn"
                    );
                    let receipt: Value = serde_json::from_str(
                        &Content::text_only(&r.content, ""),
                    )
                    .unwrap();
                    assert_eq!(receipt["applied"], false);
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    if n >= 3 {
                        extra.fetch_add(1, Ordering::SeqCst);
                    }
                    Content::tool_call(
                        format!("bad-{}", n + 1),
                        "edit",
                        json!({"edits": [{"old_string": format!("missing-{}", n + 1), "new_string": "x"}]}),
                    )
                }
                other => panic!("unexpected work state {other:?}"),
            }
        };
        respond(model, content, Arc::clone(&log), None, opts.signal.clone())
    });

    let h = open(&root, stream);
    trace.submit(&h, RESEARCH);
    let end = trace
        .wait(&h, "bounded edit interrupted", |s| {
            s.tasks.len() == 1
                && matches!(
                    s.tasks[0].status.as_str(),
                    "done" | "interrupted" | "unreported" | "incomplete"
                )
        })
        .await;
    assert_eq!(end.tasks[0].status, "interrupted");
    assert_eq!(edit_calls.load(Ordering::SeqCst), 3);
    assert_eq!(turns_after_limit.load(Ordering::SeqCst), 0);
    assert!(end.tasks[0].staged.is_empty());
    assert!(end.messages.iter().all(|m| m.assets.is_empty()));
    let disk = std::fs::read_to_string(work_file(
        &root,
        &end.tasks[0].id,
        1,
        "fts5.md",
    ))
    .unwrap();
    assert_eq!(disk, format!("{MD}\r\n{SENTINEL}\r\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unapplied_edit_cannot_stage_in_same_batch_or_deliver_without_show() {
    for same_batch_show in [true, false] {
        let (_dir, root, trace) = Trace::new("edit-no-false-success-");
        let log = Arc::clone(&trace);
        let draft = format!("{MD}\r\n{SENTINEL}\r\n");
        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let batch = if input.starts_with("<task_events>") {
                vec![Content::tool_call(
                    "report",
                    "say",
                    json!({"text": PUBLIC_REPLY, "complete": true}),
                )]
            } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                match last_tool(ctx).map(|r| r.tool_name.as_str()) {
                    None => vec![Content::tool_call(
                        "create",
                        "chat_start",
                        json!({"title": TITLE, "brief": RESEARCH}),
                    )],
                    Some("chat_start") => vec![Content::tool_call(
                        "ack",
                        "say",
                        json!({"text": "已接收。"}),
                    )],
                    Some("say") => vec![Content::text("已受理。")],
                    other => panic!("unexpected main step {other:?}"),
                }
            } else {
                match last_tool(ctx).map(|r| r.tool_name.as_str()) {
                    None => vec![make_file(None, "fts5.md", &draft)],
                    Some("write") if same_batch_show => vec![
                        Content::tool_call(
                            "bad-edit",
                            "edit",
                            json!({"edits": [{"old_string": "absent", "new_string": "fixed"}]}),
                        ),
                        make_file(Some("write"), "fts5.md", &draft),
                    ],
                    Some("write") => vec![Content::tool_call(
                        "bad-edit",
                        "edit",
                        json!({"edits": [{"old_string": "absent", "new_string": "fixed"}]}),
                    )],
                    Some("edit") => {
                        assert!(!same_batch_show);
                        vec![Content::text(WORK_REPLY)]
                    }
                    other => panic!("unexpected work step {other:?}"),
                }
            };
            respond_batch(
                model,
                batch,
                Arc::clone(&log),
                None,
                opts.signal.clone(),
            )
        });

        let h = open(&root, stream);
        trace.submit(&h, RESEARCH);
        let end = trace
            .wait(&h, "no false success", |s| {
                s.tasks.len() == 1
                    && matches!(
                        s.tasks[0].status.as_str(),
                        "done" | "interrupted" | "unreported" | "incomplete"
                    )
            })
            .await;
        assert_eq!(end.tasks[0].status, "interrupted");
        assert!(end.tasks[0].staged.is_empty());
        assert!(end.messages.iter().all(|m| m.assets.is_empty()));
    }
}

#[derive(Clone, Copy)]
enum FatalEditCase {
    BeforeWrite,
    CoercedReplaceAll,
    ExtraField,
    BlankOldString,
    NulByte,
    InvalidLargeField,
    OverMatchLimit,
    WholeDocumentRewrite,
    DuplicateAppliedEdit,
    ReplayInLaterBatch,
    TamperedBeforeMissingEdit,
    AfterShowSealed,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fatal_edit_failures_still_interrupt_immediately_without_next_turn() {
    for case in [
        FatalEditCase::BeforeWrite,
        FatalEditCase::CoercedReplaceAll,
        FatalEditCase::ExtraField,
        FatalEditCase::BlankOldString,
        FatalEditCase::NulByte,
        FatalEditCase::InvalidLargeField,
        FatalEditCase::OverMatchLimit,
        FatalEditCase::WholeDocumentRewrite,
        FatalEditCase::DuplicateAppliedEdit,
        FatalEditCase::ReplayInLaterBatch,
        FatalEditCase::TamperedBeforeMissingEdit,
        FatalEditCase::AfterShowSealed,
    ] {
        let (_dir, root, trace) = Trace::new("edit-fatal-");
        let log = Arc::clone(&trace);
        let work_root = root.clone();
        let after_fatal = Arc::new(AtomicUsize::new(0));
        let leaked_turn = Arc::clone(&after_fatal);
        let applied = AtomicUsize::new(0);
        let base_draft = match case {
            FatalEditCase::OverMatchLimit => format!("{}end", "x".repeat(65)),
            _ => format!("{MD}\r\n{SENTINEL}\r\nline\r\n"),
        };

        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let content = if input.starts_with("<task_events>") {
                panic!("fatal edit must never reach review");
            } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                match last_tool(ctx).map(|r| r.tool_name.as_str()) {
                    None => Content::tool_call(
                        "create",
                        "chat_start",
                        json!({"title": TITLE, "brief": RESEARCH}),
                    ),
                    Some("chat_start") => Content::tool_call(
                        "ack",
                        "say",
                        json!({"text": "已接收。"}),
                    ),
                    Some("say") => Content::text("已受理。"),
                    other => panic!("unexpected main step {other:?}"),
                }
            } else {
                match ctx.messages.last() {
                    Some(Message::User(_))
                        if matches!(case, FatalEditCase::BeforeWrite) =>
                    {
                        Content::tool_call(
                            "fatal-edit",
                            "edit",
                            json!({"edits": [{"old_string": "x", "new_string": "y"}]}),
                        )
                    }
                    Some(Message::User(_)) => {
                        make_file(None, "fts5.md", &base_draft)
                    }
                    Some(Message::ToolResult(r))
                        if r.tool_call_id == "fatal-edit"
                            || (r.tool_call_id == "apply-once"
                                && applied.fetch_add(1, Ordering::SeqCst)
                                    > 0) =>
                    {
                        leaked_turn.fetch_add(1, Ordering::SeqCst);
                        Content::text("must never run")
                    }
                    Some(Message::ToolResult(r)) if r.tool_name == "write" => {
                        match case {
                            FatalEditCase::DuplicateAppliedEdit
                            | FatalEditCase::ReplayInLaterBatch => {
                                Content::tool_call(
                                    "apply-once",
                                    "edit",
                                    json!({"edits": [{
                                        "old_string": "line",
                                        "new_string": "first line"
                                    }]}),
                                )
                            }
                            FatalEditCase::AfterShowSealed => {
                                make_file(Some("write"), "fts5.md", &base_draft)
                            }
                            FatalEditCase::TamperedBeforeMissingEdit => {
                                let task_id = opts
                                    .session_id
                                    .as_deref()
                                    .unwrap()
                                    .split('/')
                                    .nth(1)
                                    .unwrap();
                                std::fs::write(
                                    work_file(
                                        &work_root, task_id, 1, "fts5.md",
                                    ),
                                    "TAMPERED",
                                )
                                .unwrap();
                                Content::tool_call(
                                    "fatal-edit",
                                    "edit",
                                    json!({"edits": [{
                                        "old_string": "absent",
                                        "new_string": "fixed"
                                    }]}),
                                )
                            }
                            FatalEditCase::CoercedReplaceAll => {
                                Content::tool_call(
                                    "fatal-edit",
                                    "edit",
                                    json!({"edits": [{
                                        "old_string": "line",
                                        "new_string": "next",
                                        "replace_all": "true"
                                    }]}),
                                )
                            }
                            FatalEditCase::ExtraField => Content::tool_call(
                                "fatal-edit",
                                "edit",
                                json!({"edits": [{
                                    "old_string": "line",
                                    "new_string": "next",
                                    "path": "fts5.md"
                                }]}),
                            ),
                            FatalEditCase::BlankOldString => {
                                Content::tool_call(
                                    "fatal-edit",
                                    "edit",
                                    json!({"edits": [{
                                        "old_string": "   ",
                                        "new_string": "next"
                                    }]}),
                                )
                            }
                            FatalEditCase::NulByte => Content::tool_call(
                                "fatal-edit",
                                "edit",
                                json!({"edits": [{
                                    "old_string": "line",
                                    "new_string": "bad\0text"
                                }]}),
                            ),
                            FatalEditCase::InvalidLargeField => {
                                Content::tool_call(
                                    "fatal-edit",
                                    "edit",
                                    json!({"edits": [{
                                        "old_string": "line",
                                        "new_string": "x", "unexpected": "x".repeat(64 * 1024)
                                    }]}),
                                )
                            }
                            FatalEditCase::OverMatchLimit => {
                                Content::tool_call(
                                    "fatal-edit",
                                    "edit",
                                    json!({"edits": [{
                                        "old_string": "x",
                                        "new_string": "y",
                                        "replace_all": true
                                    }]}),
                                )
                            }
                            FatalEditCase::WholeDocumentRewrite => {
                                Content::tool_call(
                                    "fatal-edit",
                                    "edit",
                                    json!({"edits": [{
                                        "old_string": &base_draft,
                                        "new_string": "rewritten"
                                    }]}),
                                )
                            }
                            FatalEditCase::BeforeWrite => unreachable!(),
                        }
                    }
                    Some(Message::ToolResult(r))
                        if r.tool_call_id == "apply-once"
                            && matches!(
                                case,
                                FatalEditCase::ReplayInLaterBatch
                            ) =>
                    {
                        Content::tool_call(
                            "middle",
                            "edit",
                            json!({"edits": [
                                {"old_string": SENTINEL, "new_string": "replacement"}
                            ]}),
                        )
                    }
                    Some(Message::ToolResult(r))
                        if r.tool_call_id == "middle" =>
                    {
                        Content::tool_call(
                            "apply-once",
                            "edit",
                            json!({"edits": [
                                {"old_string": "replacement", "new_string": "changed"},
                                {"old_string": "line", "new_string": "first line", "replace_all": false}
                            ]}),
                        )
                    }
                    Some(Message::ToolResult(r))
                        if r.tool_call_id == "apply-once" =>
                    {
                        Content::tool_call(
                            "apply-once",
                            "edit",
                            json!({"edits": [{
                                "old_string": "line",
                                "new_string": "first line"
                            }]}),
                        )
                    }
                    Some(Message::ToolResult(r))
                        if r.tool_name == "execute_action" =>
                    {
                        assert!(ctx.tools.iter().any(|t| t.name == "edit"));
                        Content::tool_call(
                            "fatal-edit",
                            "edit",
                            json!({"edits": [{
                                "old_string": "line",
                                "new_string": "fixed", "replace_all":"true"
                            }]}),
                        )
                    }
                    other => panic!("unexpected work state {other:?}"),
                }
            };
            respond(model, content, Arc::clone(&log), None, opts.signal.clone())
        });

        let h = open(&root, stream);
        let source = trace.submit(&h, RESEARCH);
        let end = trace
            .wait(&h, "fatal edit interrupted", |s| {
                s.tasks.len() == 1
                    && matches!(
                        s.tasks[0].status.as_str(),
                        "done" | "interrupted" | "unreported" | "incomplete"
                    )
            })
            .await;
        assert_eq!(end.tasks[0].status, "interrupted");
        assert_eq!(after_fatal.load(Ordering::SeqCst), 0);
        assert!(end.messages.iter().all(|m| m.assets.is_empty()));
        if matches!(case, FatalEditCase::AfterShowSealed) {
            assert_eq!(end.tasks[0].staged.len(), 1);
            assert!(h.open_asset(&source, &end.tasks[0].staged[0].id).is_err());
        } else {
            assert!(end.tasks[0].staged.is_empty());
        }
    }
}

const DUP_SENTINEL: &str = "DUPLICATE_DRAFT_SENTINEL_7b1c";

fn assert_duplicate_write_receipt(tool: &ToolResultMessage) -> Value {
    assert!(
        !tool.is_error,
        "unapplied duplicate write must return a recoverable receipt"
    );
    let raw = Content::text_only(&tool.content, "");
    let receipt: Value =
        serde_json::from_str(&raw).expect("structured duplicate write receipt");
    assert_eq!(receipt["applied"], false);
    assert_eq!(receipt["error"], "draft_already_exists");
    let next = receipt["next"]
        .as_str()
        .expect("corrective next guidance")
        .to_ascii_lowercase();
    assert!(
        next.contains("read") && next.contains("edit"),
        "next must guide read then edit: {next}"
    );
    assert!(receipt.get("corrected").is_none());
    assert!(!raw.contains(SENTINEL), "leaked draft content: {raw}");
    assert!(
        !raw.contains(DUP_SENTINEL),
        "leaked duplicate content: {raw}"
    );
    assert!(!raw.contains("命中 99 条"), "echoed duplicate text: {raw}");
    receipt
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplicate_draft_write_recovers_via_read_edit_and_show() {
    let draft = format!(
        "{MD}\r\n{SENTINEL}\r\n示例一：命中 0 条。\r\n示例二：命中 0 条。\r\n"
    );
    let expected =
        draft.replacen("示例一：命中 0 条。", "示例一：命中 1 条。", 1);
    let duplicate =
        format!("{MD}\r\n{DUP_SENTINEL}\r\n示例一：命中 99 条。\r\n");
    assert_ne!(draft, duplicate);
    assert_ne!(duplicate, expected);
    let work_draft = draft.clone();
    let work_expected = expected.clone();
    let rejections = Arc::new(Mutex::new(Vec::<Value>::new()));
    let observed = Arc::clone(&rejections);

    exercise_single(&expected, move |context| {
        let Some(tool) = last_tool(context) else {
            return make_file(None, "fts5.md", &work_draft);
        };
        match tool.tool_call_id.as_str() {
            "write" => Content::tool_call(
                "dup-write",
                "write",
                json!({"name": "fts5.md", "content": duplicate}),
            ),
            "dup-write" => {
                let receipt = assert_duplicate_write_receipt(tool);
                observed.lock().unwrap().push(receipt);
                Content::tool_call(
                    "read-after-dup",
                    "read",
                    json!({"name": "fts5.md"}),
                )
            }
            "read-after-dup" => {
                assert_eq!(
                    Content::text_only(&tool.content, ""),
                    work_draft,
                    "rejected duplicate write must not change first draft bytes"
                );
                assert!(
                    !Content::text_only(&tool.content, "")
                        .contains(DUP_SENTINEL)
                );
                Content::tool_call(
                    "edit-after-dup",
                    "edit",
                    json!({"edits": [{
                        "old_string": "示例一：命中 0 条。",
                        "new_string": "示例一：命中 1 条。"
                    }]}),
                )
            }
            "edit-after-dup" => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .expect("valid edit receipt");
                assert_eq!(receipt["path"], "fts5.md");
                assert_eq!(receipt["corrected"], true);
                make_file(Some("write"), "fts5.md", &work_expected)
            }
            "show" => {
                let receipt: Value = serde_json::from_str(&Content::text_only(
                    &tool.content,
                    "",
                ))
                .expect("show receipt");
                assert_eq!(receipt["status"], "ok");
                assert_eq!(receipt["data"]["document"], work_expected);
                Content::text(WORK_REPLY)
            }
            other => panic!("unexpected work step {other}"),
        }
    })
    .await;

    assert_eq!(rejections.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplicate_draft_write_replayed_tool_id_interrupts_without_delivery() {
    let draft = format!("{MD}\r\n{SENTINEL}\r\n");
    let work_draft = draft.clone();
    let duplicate_one =
        format!("{MD}\r\n{DUP_SENTINEL}\r\n示例一：命中 99 条。\r\n");
    let duplicate_two = format!("{MD}\r\n第二份未生效重写。\r\n");
    let (_dir, root, trace) = Trace::new("dup-write-bound-");
    let log = Arc::clone(&trace);
    let recoveries = Arc::new(AtomicUsize::new(0));
    let after_limit = Arc::new(AtomicUsize::new(0));
    let seen_recovery = Arc::clone(&recoveries);
    let leaked = Arc::clone(&after_limit);

    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let content = if input.starts_with("<task_events>") {
            panic!("interrupted duplicate write must never reach review");
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last_tool(ctx).map(|r| r.tool_name.as_str()) {
                None => Content::tool_call(
                    "create",
                    "chat_start",
                    json!({"title": TITLE, "brief": RESEARCH}),
                ),
                Some("chat_start") => Content::tool_call(
                    "ack",
                    "say",
                    json!({"text": "已接收 FTS5 调研。"}),
                ),
                Some("say") => Content::text("已受理。"),
                other => panic!("unexpected main step {other:?}"),
            }
        } else {
            match ctx.messages.last() {
                Some(Message::User(_)) => {
                    make_file(None, "fts5.md", &work_draft)
                }
                Some(Message::ToolResult(r)) if r.tool_call_id == "write" => {
                    Content::tool_call(
                        "dup-write-1",
                        "write",
                        json!({"name": "fts5.md", "content": duplicate_one}),
                    )
                }
                Some(Message::ToolResult(r))
                    if r.tool_call_id == "dup-write-1"
                        && seen_recovery.load(Ordering::SeqCst) == 0 =>
                {
                    assert_duplicate_write_receipt(r);
                    seen_recovery.fetch_add(1, Ordering::SeqCst);
                    Content::tool_call(
                        "dup-write-1",
                        "write",
                        json!({"name": "fts5.md", "content": duplicate_two}),
                    )
                }
                Some(Message::ToolResult(r))
                    if r.tool_call_id == "dup-write-1" =>
                {
                    leaked.fetch_add(1, Ordering::SeqCst);
                    Content::text(WORK_REPLY)
                }
                other => panic!("unexpected work state {other:?}"),
            }
        };
        respond(model, content, Arc::clone(&log), None, opts.signal.clone())
    });

    let h = open(&root, stream);
    trace.submit(&h, RESEARCH);
    let end = trace
        .wait(&h, "second duplicate write interrupted", |s| {
            s.tasks.len() == 1
                && matches!(
                    s.tasks[0].status.as_str(),
                    "done" | "interrupted" | "unreported" | "incomplete"
                )
        })
        .await;
    assert_eq!(end.tasks[0].status, "interrupted");
    assert_eq!(recoveries.load(Ordering::SeqCst), 1);
    assert_eq!(after_limit.load(Ordering::SeqCst), 0);
    assert!(end.tasks[0].staged.is_empty());
    assert!(end.messages.iter().all(|m| m.assets.is_empty()));
    let disk = std::fs::read(work_file(&root, &end.tasks[0].id, 1, "fts5.md"))
        .unwrap();
    assert_eq!(disk, draft.as_bytes());
}
