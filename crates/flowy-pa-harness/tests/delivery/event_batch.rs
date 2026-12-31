use super::*;
use tokio_util::sync::CancellationToken;

const MILESTONE_MARKER: &str = "FTS5_MILESTONE_A2_895";
const MILESTONE_TEXT: &str =
    "已完成 FTS5 语法与索引机制整理 [FTS5_MILESTONE_A2_895]";
const OLD_REVIEW_REPLY: &str = "旧版深圳三日游已整理好，第三天去盐田吃海鲜。";
const TOTAL_WAIT: Duration = Duration::from_secs(35);

struct ReviewCall {
    input: String,
    overlapped: bool,
    signal: CancellationToken,
}

struct ReleaseOnDrop(Vec<Arc<Pause>>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        for gate in &self.0 {
            gate.release.notify_one();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn event_batch_preserves_progress_and_rejects_late_review() {
    tokio::time::timeout(TOTAL_WAIT, run_event_batch_case())
        .await
        .expect("event batch scenario exceeded total wait budget");
}

async fn run_event_batch_case() {
    let (_dir, root, trace) = Trace::new("event-batch-");
    let pair = Arc::new(Pair {
        intervention: Some(EDIT),
        ..Pair::default()
    });
    let v1_review = Arc::new(Pause::default());
    let a_after_progress = Arc::new(Pause::default());
    let release = ReleaseOnDrop(vec![
        Arc::clone(&pair.first),
        Arc::clone(&pair.work[0]),
        Arc::clone(&pair.work[1]),
        Arc::clone(&pair.old_reply),
        Arc::clone(&pair.revised),
        Arc::clone(&v1_review),
        Arc::clone(&a_after_progress),
    ]);
    let reviews = Arc::new(Mutex::new(Vec::<ReviewCall>::new()));
    let b_v2_contexts = Arc::new(Mutex::new(Vec::<String>::new()));

    let base = pair_stream(Arc::clone(&trace), Arc::clone(&pair), 0);
    let log = Arc::clone(&trace);
    let work_a_gate = Arc::clone(&pair.work[0]);
    let hold_a = Arc::clone(&a_after_progress);
    let hold_v1_review = Arc::clone(&v1_review);
    let review_log = Arc::clone(&reviews);
    let v2_ctx_log = Arc::clone(&b_v2_contexts);

    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx);
        let is_main = ctx.tools.iter().any(|t| t.name == "chat_start");

        if input.starts_with("<task_events>") {
            log.record(json!({"model_request": ctx}));
            if let Some(tool) = last {
                assert_eq!(tool.tool_name, "say");
                return respond(
                    model,
                    Content::text("done"),
                    Arc::clone(&log),
                    None,
                    opts.signal.clone(),
                );
            }
            assert!(ctx.tools.iter().any(|t| t.name == "say"));
            assert!(!is_main);
            let idx = {
                let mut recorded = review_log.lock().expect("review log lock");
                let overlapped =
                    recorded.iter().any(|call| !call.signal.is_cancelled());
                let idx = recorded.len();
                recorded.push(ReviewCall {
                    input: input.clone(),
                    overlapped,
                    signal: opts.signal.clone(),
                });
                idx
            };
            let (content, gate) = if idx == 0 {
                (
                    Content::tool_call(
                        "report-v1",
                        "say",
                        json!({"text": OLD_REVIEW_REPLY, "complete": true}),
                    ),
                    Some(hold_v1_review.enter()),
                )
            } else if input.contains(EDIT) || input.contains(WORK_REPLY) {
                (
                    Content::tool_call(
                        "report-v2",
                        "say",
                        json!({"text": PUBLIC_REPLY, "complete": true}),
                    ),
                    None,
                )
            } else {
                (Content::text("done"), None)
            };
            return respond(
                model,
                content,
                Arc::clone(&log),
                gate,
                opts.signal.clone(),
            );
        }

        if is_main
            && input == EDIT
            && let Some(tool) = last
            && tool.tool_name == "chat_list"
        {
            log.record(json!({"model_request": ctx}));
            let rows: Vec<Value> =
                serde_json::from_str(&Content::text_only(&tool.content, ""))
                    .expect("task inventory");
            assert_eq!(rows.len(), 2);
            let research = rows
                .iter()
                .find(|t| t["title"] == TITLE)
                .expect("listed research task");
            assert_eq!(research["status"], "running");
            let guide = rows
                .iter()
                .find(|t| t["title"] == "深圳攻略")
                .expect("listed guide task");
            assert_eq!(guide["status"], "pending_report");
            assert!(
                guide["report"].is_null(),
                "unreviewed report leaked to chat_list"
            );
            return respond(
                model,
                Content::tool_call(
                    "revise",
                    "chat_send",
                    json!({"chatId": guide["id"], "text": EDIT}),
                ),
                Arc::clone(&log),
                None,
                opts.signal.clone(),
            );
        }

        if !is_main && input.contains(RESEARCH) {
            log.record(json!({"model_request": ctx}));
            assert!(!input.contains(TRAVEL) && !input.contains(EDIT));
            let (content, gate) = match last {
                None => {
                    assert!(
                        ctx.tools.iter().any(|t| t.name == "progress_report")
                    );
                    (
                        Content::tool_call(
                            "milestone",
                            "progress_report",
                            json!({
                                "kind": "phase_done",
                                "text": MILESTONE_TEXT,
                            }),
                        ),
                        Some(work_a_gate.enter()),
                    )
                }
                Some(tool) if tool.tool_name == "progress_report" => {
                    let receipt: Value = serde_json::from_str(
                        &Content::text_only(&tool.content, ""),
                    )
                    .expect("progress_report receipt");
                    assert_eq!(receipt["reported"], "phase_done");
                    (Content::text(WORK_REPLY), Some(hold_a.enter()))
                }
                other => panic!("unexpected task A work step: {other:?}"),
            };
            return respond(
                model,
                content,
                Arc::clone(&log),
                gate,
                opts.signal.clone(),
            );
        }

        if !is_main
            && input.contains(TRAVEL)
            && input.contains(EDIT)
            && last.is_none()
        {
            let serialized = serde_json::to_string(&ctx.messages)
                .expect("serialize B v2 context");
            v2_ctx_log
                .lock()
                .expect("v2 context log lock")
                .push(serialized);
        }

        base(model, ctx, opts)
    });

    let h = open(&root, stream);
    let ([a, b], ids) = start_pair(&trace, &h, &pair, 0).await;

    // 1. Force B v1 into pending_report and hold its first <task_events> output.
    pair.work[1].release.notify_one();
    trace
        .wait(&h, "B v1 old reply ready", |_| pair.old_reply.entered())
        .await;
    pair.old_reply.release.notify_one();
    let v1_pending = trace
        .wait(&h, "B v1 pending_report review held", |s| {
            v1_review.entered()
                && by_source(s, &b).status == "pending_report"
                && by_source(s, &b).staged.len() == 1
        })
        .await;
    assert!(v1_pending.messages.iter().all(|m| m.assets.is_empty()));
    let v1_guide = by_source(&v1_pending, &b);
    assert_eq!(v1_guide.id, ids[1].0);
    assert_eq!((v1_guide.revision, v1_guide.received), (1, 1));
    assert_eq!(v1_guide.report.as_deref(), Some(OLD_REPLY));
    let v1_asset = v1_guide.staged[0].id.clone();
    assert_eq!(v1_guide.staged[0].revision, 1);
    assert_eq!(
        v1_guide.staged[0].sha256,
        format!("{:x}", Sha256::digest(HTML.as_bytes()))
    );
    assert!(h.open_asset(&b, &v1_asset).is_err());

    // 2. While B v1 review is in flight, amend B via Main chat_send(chatId, text).
    let edit = trace.submit(&h, EDIT);
    let after_edit = trace
        .wait(&h, "main edit ack and B v2 received", |s| {
            has_reply(s, &edit, EDIT_ACK)
                && s.messages
                    .iter()
                    .any(|m| m.id == edit && m.status == "done")
                && pair.revised.entered()
                && by_source(s, &b).revision == 2
                && by_source(s, &b).received == 2
        })
        .await;
    assert!(after_edit.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(by_source(&after_edit, &b).status, "running");

    // 3. Let A emit a real progress_report milestone and stay parked in working state.
    let expected_progress = format!("phase_done: {MILESTONE_TEXT}");
    pair.work[0].release.notify_one();
    let after_progress = trace
        .wait(&h, "A reported milestone and stayed running", |s| {
            let research = by_source(s, &a);
            a_after_progress.entered()
                && research.status == "running"
                && research.progress.as_deref()
                    == Some(expected_progress.as_str())
        })
        .await;
    assert!(after_progress.messages.iter().all(|m| m.assets.is_empty()));
    assert!(by_source(&after_progress, &a).staged.is_empty());

    // 4. Let B v2 finish Work into pending_report before releasing the late v1 review.
    pair.revised.release.notify_one();
    let before_release = trace
        .wait(&h, "B v2 ready for review before releasing v1", |s| {
            let guide = by_source(s, &b);
            guide.revision == 2
                && guide.received == 2
                && matches!(guide.status.as_str(), "pending_report" | "done")
        })
        .await;
    let b_status_before_release = by_source(&before_release, &b).status.clone();
    let b_staged_before_release = by_source(&before_release, &b).staged.len();
    let reviews_before_release = reviews.lock().expect("review log lock").len();

    // 5. Release old B v1 review and wait for both late v1 rejection and B v2 delivery.
    v1_review.release.notify_one();
    trace
        .wait(&h, "late v1 settled and B v2 delivered", |s| {
            let v1_done = v1_review.accepted.lock().unwrap().is_some()
                && reviews
                    .lock()
                    .unwrap()
                    .first()
                    .is_some_and(|call| call.signal.is_cancelled());
            v1_done && by_source(s, &b).status == "done"
        })
        .await;

    // 6. Drain the Main FIFO with a standalone question to verify no late v1 publication.
    let q = trace.submit(&h, QUESTION);
    let end = trace
        .wait(&h, "main fence after review settlement", |s| {
            has_reply(s, &q, SHORT)
                && s.messages.iter().any(|m| m.id == q && m.status == "done")
        })
        .await;

    // Assert non-overlapping reviews.
    assert_eq!(
        reviews_before_release, 1,
        "B v2 review must not start while B v1 review is still in flight"
    );
    assert_eq!(
        b_status_before_release, "pending_report",
        "B v2 must stay pending_report until old B v1 review finishes"
    );
    assert_eq!(
        b_staged_before_release, 1,
        "B v2 must keep its staged file private until reviewed"
    );
    let recorded_reviews: Vec<(String, bool)> = reviews
        .lock()
        .expect("review log lock")
        .iter()
        .map(|call| (call.input.clone(), call.overlapped))
        .collect();
    assert_eq!(
        recorded_reviews.len(),
        2,
        "expected exactly two <task_events> reviews (B v1 then B v2)"
    );
    assert!(
        !recorded_reviews[0].1 && !recorded_reviews[1].1,
        "task reviews must not overlap"
    );

    // Assert next <task_events> B v2 review carries A's progress_report milestone exactly once.
    let (v1_events, _) = &recorded_reviews[0];
    let (v2_events, _) = &recorded_reviews[1];
    assert!(
        v1_events.contains(OLD_REPLY) && !v1_events.contains(EDIT),
        "first <task_events> must be B v1 review"
    );
    assert_eq!(
        v1_events.matches(MILESTONE_MARKER).count(),
        0,
        "first <task_events> must not contain later A milestone"
    );
    assert!(
        v2_events.contains(EDIT)
            && v2_events.contains(WORK_REPLY)
            && !v2_events.contains(OLD_REPLY),
        "second <task_events> must be B v2 review without stale B v1 reply"
    );
    assert_eq!(
        v2_events.matches(MILESTONE_MARKER).count(),
        1,
        "B v2 <task_events> must carry A's progress_report milestone exactly once: {v2_events}"
    );
    assert!(
        v2_events.contains(MILESTONE_TEXT),
        "B v2 <task_events> must preserve A's milestone text: {v2_events}"
    );
    assert!(
        v2_events.contains(&ids[0].0) || v2_events.contains(TITLE),
        "B v2 <task_events> must identify A for its milestone: {v2_events}"
    );

    // Assert old B v1 is not published and B v2 target result is published once without cross-files.
    let revised_html = HTML.replace("去盐田吃海鲜。", "去盐田吃海鲜粥。");
    no_old_guide(&end, &b);
    assert!(
        end.messages.iter().all(|m| m.text != OLD_REVIEW_REPLY),
        "late B v1 review published its reply"
    );
    assert_eq!(
        end.messages.iter().map(|m| m.assets.len()).sum::<usize>(),
        1,
        "only B v2 deliverable should be published"
    );
    assert_eq!(
        end.messages.iter().filter(|m| m.origin == "report").count(),
        1,
        "expected exactly one published report message"
    );
    assert_eq!(
        end.messages
            .iter()
            .filter(|m| m.reply_to.as_deref() == Some(edit.as_str())
                && m.text == EDIT_ACK)
            .count(),
        1
    );
    let guide = by_source(&end, &b);
    assert_eq!(guide.id, ids[1].0);
    assert_eq!(
        (
            guide.status.as_str(),
            guide.revision,
            guide.received,
            guide.requests.len()
        ),
        ("done", 2, 2, 2)
    );
    assert_eq!(guide.requests[0].parent, b);
    assert_eq!(guide.requests[0].brief, TRAVEL);
    assert_eq!(guide.requests[1].parent, edit);
    assert_eq!(guide.requests[1].brief, EDIT);
    let html = trace.open(&h, &edit, EDIT, "shenzhen.html", &revised_html);
    assert_ne!(html, v1_asset);
    assert!(h.open_asset(&b, &html).is_err());
    assert!(h.open_asset(&a, &html).is_err());
    assert!(h.open_asset(&q, &html).is_err());
    assert!(h.open_asset(&b, &v1_asset).is_err());
    assert!(h.open_asset(&edit, &v1_asset).is_err());
    assert!(h.open_asset(&a, &v1_asset).is_err());

    // Assert no cross-history pollution into B v2 Work.
    let v2_history = b_v2_contexts.lock().expect("v2 context log lock");
    assert_eq!(v2_history.len(), 1, "B v2 work must run once");
    assert!(
        v2_history[0].contains(TRAVEL)
            && v2_history[0].contains(EDIT)
            && v2_history[0].contains("shenzhen.html")
    );
    assert!(
        !v2_history[0].contains(RESEARCH)
            && !v2_history[0].contains("fts5.md")
            && !v2_history[0].contains(MD)
            && !v2_history[0].contains(MILESTONE_MARKER)
            && !v2_history[0].contains(OLD_REVIEW_REPLY),
        "cross-task history leaked into B v2 work"
    );
    drop(v2_history);

    // Assert A remains in working state and its progress is never treated as a delivery.
    let research = by_source(&end, &a);
    assert_eq!(research.id, ids[0].0);
    assert_eq!(
        (
            research.status.as_str(),
            research.revision,
            research.received,
            research.requests.len()
        ),
        ("running", 1, 1, 1)
    );
    assert_eq!(research.requests[0].parent, a);
    assert_eq!(research.requests[0].brief, RESEARCH);
    assert!(research.staged.is_empty() && research.report.is_none());
    assert!(a_after_progress.entered());
    let a_replies: Vec<_> = end
        .messages
        .iter()
        .filter(|m| m.reply_to.as_deref() == Some(a.as_str()))
        .collect();
    assert_eq!(
        a_replies.len(),
        1,
        "A must only have its initial acknowledgement"
    );
    assert_eq!(a_replies[0].text, DOCUMENTS[0].ack);
    assert!(a_replies[0].assets.is_empty() && a_replies[0].origin != "report");
    assert!(
        end.messages
            .iter()
            .all(|m| !m.text.contains(MILESTONE_MARKER)
                && m.task_id.as_deref() != Some(ids[0].0.as_str())),
        "A's milestone must never be published as a delivery"
    );

    drop(h);
    drop(release);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn event_batch_dual_pending_revises_waiting_task_without_old_delivery() {
    tokio::time::timeout(TOTAL_WAIT, run_dual_pending_batch_case())
        .await
        .expect("dual pending batch scenario exceeded total wait budget");
}

async fn run_dual_pending_batch_case() {
    let (_dir, root, trace) = Trace::new("event-batch-dual-");
    let pair = Arc::new(Pair {
        intervention: Some(EDIT),
        ..Pair::default()
    });
    let first_review = Arc::new(Pause::default());
    let release = ReleaseOnDrop(vec![
        pair.first.clone(),
        pair.work[0].clone(),
        pair.work[1].clone(),
        pair.old_reply.clone(),
        pair.revised.clone(),
        first_review.clone(),
    ]);
    type ReviewRec = (String, String, bool, CancellationToken);
    let reviews = Arc::new(Mutex::new(Vec::<ReviewRec>::new()));
    let works = Arc::new(Mutex::new(Vec::<String>::new()));
    let base = pair_stream(trace.clone(), pair.clone(), 0);
    let (log, hold) = (trace.clone(), first_review.clone());
    let (rlog, wlog) = (reviews.clone(), works.clone());
    let stream = stream_fn(move |model, ctx, opts| {
        let (input, last) = (prompt(ctx), last_tool(ctx));
        let is_main = ctx.tools.iter().any(|t| t.name == "chat_start");
        let session = opts.session_id.clone().expect("session_id");
        if session.starts_with("work/") && last.is_none() {
            wlog.lock().unwrap().push(session.clone());
        }
        if input.starts_with("<task_events>") {
            log.record(json!({"model_request": ctx}));
            assert!(last.is_none() && !is_main);
            assert!(ctx.tools.iter().any(|t| t.name == "say"));
            assert!(ctx.tools.iter().any(|t| t.name == "chat_send"));
            let raw = input
                .strip_prefix("<task_events>")
                .and_then(|s| s.strip_suffix("</task_events>"))
                .unwrap();
            let ev: Value = serde_json::from_str(raw).unwrap();
            let f = ev["files"].as_array().unwrap();
            assert_eq!((f.len(), &f[0]["task"]), (1, &ev["task"]));
            let tid = ev["task"].as_str().unwrap();
            let rev = f[0]["revision"].as_u64().unwrap();
            assert_eq!(session, format!("report/{tid}/{rev}"));
            let mut rec = rlog.lock().unwrap();
            let (ov, idx) =
                (rec.iter().any(|c| !c.3.is_cancelled()), rec.len());
            rec.push((session, input, ov, opts.signal.clone()));
            drop(rec);
            let call = Content::tool_call(
                format!("r-{idx}"),
                "say",
                json!({"text": PUBLIC_REPLY, "complete": true}),
            );
            let gate = (idx == 0).then(|| hold.enter());
            return respond(
                model,
                call,
                log.clone(),
                gate,
                opts.signal.clone(),
            );
        }
        if is_main
            && input == EDIT
            && let Some(t) = last
            && t.tool_name == "chat_list"
        {
            log.record(json!({"model_request": ctx}));
            let rows: Vec<Value> =
                serde_json::from_str(&Content::text_only(&t.content, ""))
                    .unwrap();
            assert_eq!(rows.len(), 2);
            assert!(
                rows.iter().all(|r| r["status"] == "pending_report"
                    && r["report"].is_null())
            );
            let b_id =
                &rows.iter().find(|r| r["title"] == "深圳攻略").unwrap()["id"];
            let call = Content::tool_call(
                "revise",
                "chat_send",
                json!({"chatId": b_id, "text": EDIT}),
            );
            return respond(
                model,
                call,
                log.clone(),
                None,
                opts.signal.clone(),
            );
        }
        base(model, ctx, opts)
    });

    let h = open(&root, stream);
    let guard = h.attempt_guard();
    let ([a, b], ids) = start_pair(&trace, &h, &pair, 0).await;
    let (a_id, b_id) = (&ids[0].0, &ids[1].0);
    let a_rep = format!("report/{a_id}/1");
    let b1_rep = format!("report/{b_id}/1");
    let b2_rep = format!("report/{b_id}/2");
    let pending = |s: &Snapshot, k: &str| {
        let t = by_source(s, k);
        t.status == "pending_report" && t.staged.len() == 1
    };
    let done_msg = |s: &Snapshot, id: &str| {
        s.messages.iter().any(|m| m.id == id && m.status == "done")
    };
    let sessions = || {
        reviews
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.0.clone())
            .collect::<Vec<_>>()
    };

    // 1. Both A and B enter pending_report before the first 2s batch fires.
    pair.work[1].release.notify_one();
    trace
        .wait(&h, "B v1 staged", |s| {
            pair.old_reply.entered() && by_source(s, &b).staged.len() == 1
        })
        .await;
    pair.work[0].release.notify_one();
    trace.wait(&h, "A v1 pending", |s| pending(s, &a)).await;
    pair.old_reply.release.notify_one();
    trace
        .wait(&h, "both pending", |s| pending(s, &a) && pending(s, &b))
        .await;
    assert!(sessions().is_empty());

    // 2. First review starts for A while B v1 is already pending_report.
    let first = trace
        .wait(&h, "first review", |s| {
            first_review.entered() && pending(s, &a) && pending(s, &b)
        })
        .await;
    let (a_p, b_p) = (by_source(&first, &a), by_source(&first, &b));
    let (a1_asset, b1_asset) =
        (a_p.staged[0].id.clone(), b_p.staged[0].id.clone());
    assert!(first.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(
        (a_p.revision, a_p.received, a_p.report.as_deref()),
        (1, 1, Some(WORK_REPLY))
    );
    assert_eq!(
        (b_p.revision, b_p.received, b_p.report.as_deref()),
        (1, 1, Some(OLD_REPLY))
    );
    assert_eq!(
        b_p.staged[0].sha256,
        format!("{:x}", Sha256::digest(HTML.as_bytes()))
    );
    assert!(
        h.open_asset(&a, &a1_asset).is_err()
            && h.open_asset(&b, &b1_asset).is_err()
    );
    assert!(guard(&a_rep).is_ok() && guard(&b1_rep).is_ok());
    assert_eq!(sessions(), [a_rep.as_str()]);

    // 3. Revise only B while A's first review is held and B v1 waits.
    let edit = trace.submit(&h, EDIT);
    let mid = trace
        .wait(&h, "B v2 started", |s| {
            has_reply(s, &edit, EDIT_ACK)
                && done_msg(s, &edit)
                && pair.revised.entered()
                && by_source(s, &b).received == 2
        })
        .await;
    let (ma, mb) = (by_source(&mid, &a), by_source(&mid, &b));
    assert!(
        mid.messages.iter().all(|m| m.assets.is_empty())
            && sessions().len() == 1
    );
    assert_eq!(
        (ma.status.as_str(), ma.revision, ma.received),
        ("pending_report", 1, 1)
    );
    assert_eq!(
        (mb.status.as_str(), mb.revision, mb.received),
        ("running", 2, 2)
    );
    assert!(
        guard(&a_rep).is_ok()
            && guard(&b1_rep).is_err()
            && guard(&format!("work/{b_id}/2")).is_ok()
    );

    // 4. First A review is superseded by Main's EDIT turn; waiting B v1 is
    // skipped (0 calls to report/<B>/1), then A v1 and B v2 settle serially.
    first_review.release.notify_one();
    trace
        .wait(&h, "first A review exited", |_| {
            first_review.accepted.lock().unwrap().is_some()
                && reviews.lock().unwrap()[0].3.is_cancelled()
        })
        .await;
    assert_eq!(
        (*first_review.accepted.lock().unwrap(), sessions().len()),
        (Some(true), 1)
    );
    pair.revised.release.notify_one();
    trace
        .wait(&h, "both done", |s| {
            no_old_guide(s, &b);
            by_source(s, &a).status == "done"
                && by_source(s, &b).status == "done"
        })
        .await;
    let q = trace.submit(&h, QUESTION);
    let end = trace
        .wait(&h, "main fence", |s| {
            has_reply(s, &q, SHORT) && done_msg(s, &q)
        })
        .await;

    // 5. Verify serial sessions, work runs, receipts, isolation, and bytes.
    assert_eq!(
        sessions(),
        [a_rep.as_str(), a_rep.as_str(), b2_rep.as_str()]
    );
    let rec = reviews.lock().unwrap();
    assert!(rec.iter().all(|c| !c.2
        && c.0 != b1_rep
        && c.1.contains(WORK_REPLY)
        && !c.1.contains(OLD_REPLY)));
    assert!(rec[..2].iter().all(|c| c.1.contains("fts5.md")
        && !c.1.contains("shenzhen.html")
        && !c.1.contains(b_id.as_str())));
    assert!(
        rec[2].1.contains("shenzhen.html")
            && rec[2].1.contains(EDIT)
            && !rec[2].1.contains("fts5.md")
            && !rec[2].1.contains(a_id.as_str())
    );
    drop(rec);
    let ws = works.lock().unwrap();
    assert!(
        ws.len() == 3
            && ws.contains(&format!("work/{a_id}/1"))
            && ws.contains(&format!("work/{b_id}/1"))
            && ws.contains(&format!("work/{b_id}/2"))
    );
    drop(ws);
    no_old_guide(&end, &b);
    assert_eq!(
        end.messages.iter().map(|m| m.assets.len()).sum::<usize>(),
        2
    );
    assert_eq!(
        end.messages.iter().filter(|m| m.origin == "report").count(),
        2
    );
    for (m, tid, rev, recv) in [
        (&a, a_id, "1", "1"),
        (&b, b_id, "1", "2"),
        (&edit, b_id, "2", "2"),
    ] {
        let r = h.input_get(m).unwrap();
        assert_eq!((r.intake, r.links.len()), ("accepted", 1));
        let l = &r.links[0];
        assert_eq!(
            (&l.task_id, l.revision.as_str(), l.received.as_str()),
            (tid, rev, recv)
        );
    }
    let md = trace.open(&h, &a, RESEARCH, "fts5.md", MD);
    let html = trace.open(
        &h,
        &edit,
        EDIT,
        "shenzhen.html",
        &HTML.replace("去盐田吃海鲜。", "去盐田吃海鲜粥。"),
    );
    assert!(md == a1_asset && md != html && html != b1_asset);
    for (s, id) in [
        (&b, &md),
        (&edit, &md),
        (&q, &md),
        (&a, &html),
        (&b, &html),
        (&q, &html),
    ] {
        assert!(h.open_asset(s, id).is_err());
    }
    for s in [&a, &b, &edit] {
        assert!(h.open_asset(s, &b1_asset).is_err());
    }
    assert!(
        guard(&a_rep).is_err()
            && guard(&b1_rep).is_err()
            && guard(&b2_rep).is_err()
    );
    drop(h);
    drop(release);
}
