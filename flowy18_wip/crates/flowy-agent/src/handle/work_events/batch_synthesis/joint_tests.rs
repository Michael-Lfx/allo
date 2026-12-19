//! Check dispatched file obligations separately from the original request.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use flowy_agent_core::{
    AcceptanceQueue, QuestionResultRecord, ReceiptState, RequiredDeliverable,
    SessionRecord,
};
use serde_json::json;

use crate::handle::router_tests::common::{
    MockReply, PromptGate, RecordedRequest, RouterMockServer, is_router_req,
    wait_until,
};
use crate::handle::work::receipt_matches_submission;
use crate::handle::work_events::{
    WorkEvent, WorkEventKind, push_worker_work_event,
    schedule_router_inbox_flush, verify_submission_deliverables,
};
use crate::handle::{AgentHandle, ChatLine, ChildWorkState, lock, now_ms};

const WAIT: Duration = Duration::from_secs(20);
const REQUEST: &str = "请分别发布 east.csv、south.csv 和 detail.csv 三份报表。";
const PAIR: [&str; 2] = ["east.csv", "south.csv"];
const EXTRA: &str = "detail.csv";
const PAIR_BRIEF: &str = "prepare regional tables";
const EXTRA_BRIEF: &str = "prepare supplementary detail";
const PAIR_BODY: &str = "两份区域报表已发布";
const EXTRA_BODY: &str = "明细表已发布";
const PROGRESS: &str = "明细表仍在处理";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Third {
    Omitted,
    Pending,
    Delivered,
    Cancelled,
    RequiredByFirst,
}

impl Third {
    const fn separate(self) -> bool {
        matches!(self, Self::Pending | Self::Delivered | Self::Cancelled)
    }
}

fn dispatch(brief: &str, files: &[&str]) -> MockReply {
    MockReply::ToolCalls(vec![(
        format!("call-{}", files.len()),
        "dispatch_work".into(),
        json!({"brief":brief, "mode":"read_write", "expected_files":files,
            "request_id":format!("request-{}", files.len())}),
    )])
}

fn publish(
    req: &RecordedRequest,
    files: &[&str],
    step: usize,
    body: &str,
) -> MockReply {
    let Some(name) = files.get(step / 2) else {
        return MockReply::Text(body.into());
    };
    let (tool, args) = if step.is_multiple_of(2) {
        let path = Path::new(req.turn_output_dir().unwrap()).join(name);
        (
            "write_file",
            json!({"path":path, "content":format!("table\n{name}\n")}),
        )
    } else {
        (
            "publish_file",
            json!({"path":name, "display_name":name, "delivery_key":name}),
        )
    };
    MockReply::ToolCalls(vec![(
        format!("file-{}-{step}", files.len()),
        tool.into(),
        args,
    )])
}

fn reports(gate: &Arc<PromptGate>, third: Third) -> RouterMockServer {
    let dispatches = AtomicUsize::new(0);
    let pair = AtomicUsize::new(0);
    let extra = AtomicUsize::new(0);
    RouterMockServer::start(
        Arc::clone(gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == REQUEST {
                    match dispatches.fetch_add(1, Ordering::SeqCst) {
                        0 if third == Third::RequiredByFirst => {
                            return dispatch(
                                PAIR_BRIEF,
                                &[PAIR[0], PAIR[1], EXTRA],
                            );
                        }
                        0 => return dispatch(PAIR_BRIEF, &PAIR),
                        1 if third.separate() => {
                            return dispatch(EXTRA_BRIEF, &[EXTRA]);
                        }
                        _ => {}
                    }
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    let status = if req.last_user.contains("active_running=1") {
                        PROGRESS
                    } else {
                        EXTRA_BODY
                    };
                    return MockReply::Text(format!("{PAIR_BODY}，{status}。"));
                }
                return MockReply::Text("已收到请求。".into());
            }
            match req.last_user.as_str() {
                PAIR_BRIEF => publish(
                    req,
                    &PAIR,
                    pair.fetch_add(1, Ordering::SeqCst),
                    PAIR_BODY,
                ),
                EXTRA_BRIEF => {
                    if third == Third::Pending && req.last_tool_result.is_none()
                    {
                        g.enter_and_wait(EXTRA_BRIEF);
                    }
                    publish(
                        req,
                        &[EXTRA],
                        extra.fetch_add(1, Ordering::SeqCst),
                        EXTRA_BODY,
                    )
                }
                _ => MockReply::Text("意外请求".into()),
            }
        }),
    )
}

fn session(handle: &AgentHandle, id: &str) -> SessionRecord {
    lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .session(id)
        .unwrap()
}

fn settle(handle: &AgentHandle) {
    wait_until(
        WAIT,
        || !handle.has_busy_session() && !handle.has_active_claim(),
        "turn settlement",
    );
}

fn claim(handle: &AgentHandle, router: &str, id: &str) {
    let run = handle.run_accepted_once().unwrap().unwrap();
    assert_eq!(run.receipt_id, id);
    wait_until(
        WAIT,
        || !handle.has_busy_session(),
        "claimed worker finished",
    );
    let state = session(handle, router);
    let saved = state
        .question_results
        .iter()
        .find(|r| r.receipt_id.as_deref() == Some(id))
        .unwrap();
    assert_eq!(saved.attempt_id.as_deref(), Some(run.attempt_id.as_str()));
    assert!(!saved.is_error);
    assert!(!handle.finish_accepted(true).unwrap());
    settle(handle);
}

fn assistants(handle: &AgentHandle) -> Vec<String> {
    handle
        .chat_history()
        .rows
        .iter()
        .filter_map(|row| {
            if let ChatLine::Assistant { text, .. } = row {
                Some(text.clone())
            } else {
                None
            }
        })
        .collect()
}

fn check_commit(
    handle: &AgentHandle,
    qr: &QuestionResultRecord,
    files: &[&str],
    missing: &[&str],
) {
    let receipt = handle
        .receipt_by_id(qr.receipt_id.as_deref().unwrap())
        .unwrap();
    let sub = qr.submission_id.as_deref().unwrap();
    let worker = session(handle, &qr.worker_id);
    assert_eq!(receipt.state_at(now_ms()), ReceiptState::Completed);
    assert_eq!(receipt.attempts, 1);
    assert!(receipt_matches_submission(&worker, sub, &receipt));
    assert!(qr.attempt_id.is_some());
    assert_eq!(qr.attempt_id, receipt.last_attempt_id);
    assert_eq!(qr.origin_message_id, receipt.origin_message_id);
    assert_eq!(qr.contract_revision, worker.submission_revisions[sub]);
    assert_eq!(qr.contract_revision, worker.current_task_version());
    assert!(qr.delivered_to_chat && !qr.is_error && !qr.legacy_fallback);
    let required = worker
        .work_contract
        .as_ref()
        .map_or(&[][..], |c| c.required_items.as_slice());
    assert_eq!(required, receipt.expected_deliverables);
    let labels = required
        .iter()
        .map(RequiredDeliverable::label)
        .collect::<Vec<_>>();
    let expected = files.iter().chain(missing).copied().collect::<Vec<_>>();
    assert_eq!(labels, expected);

    let store = handle.artifact_store().unwrap();
    let proof = verify_submission_deliverables(
        &worker,
        Some(&store),
        Some(sub),
        None,
        false,
        true,
    );
    assert_eq!(proof.corrupt_or_unreadable_ids.len(), 0);
    assert_eq!(proof.missing_items, missing);
    assert_eq!(proof.matched_artifact_ids, qr.artifact_ids);
    assert_eq!(qr.artifact_ids.len(), files.len());
    if !files.is_empty() {
        assert!(store.has_delivery_marker(&worker.id, sub).unwrap());
    }
    for name in files {
        assert!(qr.artifact_ids.iter().any(|id| {
            let item = store.get(id).unwrap().unwrap();
            item.manifest.receipt.display_name == *name
                && store.read_payload(id).unwrap()
                    == format!("table\n{name}\n").as_bytes()
        }));
    }
}

fn check_reports(
    handle: &AgentHandle,
    server: &RouterMockServer,
    router: &str,
    third: Third,
    batches: usize,
) {
    let state = session(handle, router);
    let receipts = AcceptanceQueue::new(&handle.inner.state.root)
        .all()
        .unwrap();
    assert_eq!(receipts.len(), 1 + usize::from(third.separate()));
    assert_eq!(state.dispatch_requests.len(), receipts.len());
    let children = handle.child_works(router);
    assert_eq!(children.len(), receipts.len());
    assert_eq!(
        state.question_results.len(),
        1 + usize::from(third == Third::Delivered)
    );
    let first = state
        .question_results
        .iter()
        .find(|q| q.body == PAIR_BODY)
        .unwrap();
    let origin = first.origin_message_id.as_deref().unwrap();
    assert!(
        state
            .messages
            .iter()
            .any(|m| m.id == origin && m.text() == REQUEST)
    );
    assert!(
        receipts
            .iter()
            .all(|r| r.origin_message_id.as_deref() == Some(origin))
    );
    let missing: &[&str] = if third == Third::RequiredByFirst {
        &[EXTRA]
    } else {
        &[]
    };
    check_commit(handle, first, &PAIR, missing);
    assert_eq!(first.missing_items, missing);
    let primary = children
        .iter()
        .find(|w| w.work_id == first.worker_id)
        .unwrap();
    assert_eq!(primary.missing_items, missing);
    assert_eq!(
        primary.state,
        if missing.is_empty() {
            ChildWorkState::Delivered
        } else {
            ChildWorkState::Partial
        }
    );
    let requests = server.recorded();
    let calls =
        |brief: &str| requests.iter().filter(|r| r.last_user == brief).count();
    assert_eq!(calls(PAIR_BRIEF), 5);
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.last_user.starts_with("[WorkEventBatch]"))
            .count(),
        batches
    );
    assert!(
        !requests
            .iter()
            .any(|r| r.last_user.starts_with("[GoalContinuation]"))
    );
    let lines = assistants(handle);
    let visible =
        |s: &str| lines.iter().filter(|line| line.contains(s)).count();
    assert_eq!(visible(PAIR_BODY), 1, "{lines:?}");
    assert_eq!(
        visible(EXTRA_BODY),
        usize::from(third == Third::Delivered),
        "{lines:?}"
    );
    assert_eq!(
        visible(PROGRESS),
        usize::from(third == Third::Pending && batches > 0),
        "{lines:?}"
    );
    assert_eq!(
        visible("缺项：detail.csv"),
        usize::from(!missing.is_empty()),
        "{lines:?}"
    );
    let store = handle.artifact_store().unwrap();
    let ids = store.committed_ids().unwrap();
    assert_eq!(ids.len(), 2 + usize::from(third == Third::Delivered));
    // The third line of the fixture is an independent expectation, never a worker obligation by inference.
    let submitted = ids
        .iter()
        .map(|id| {
            store
                .get(id)
                .unwrap()
                .unwrap()
                .manifest
                .receipt
                .display_name
        })
        .collect::<Vec<_>>();
    assert_eq!(
        submitted.iter().filter(|n| n.as_str() == EXTRA).count(),
        usize::from(third == Third::Delivered)
    );
    if !third.separate() {
        assert_eq!(calls(EXTRA_BRIEF), 0);
        return;
    }
    let other = receipts.iter().find(|r| r.text == EXTRA_BRIEF).unwrap();
    let worker_id = other.target_session_id.as_deref().unwrap();
    assert_ne!(worker_id, first.worker_id);
    assert_eq!(other.expected_deliverables.len(), 1);
    assert_eq!(other.expected_deliverables[0].label(), EXTRA);
    let child = children.iter().find(|w| w.work_id == worker_id).unwrap();
    match third {
        Third::Cancelled => {
            assert_eq!(other.state_at(now_ms()), ReceiptState::Cancelled);
            assert_eq!(child.state, ChildWorkState::Stopped);
            assert_eq!(other.attempts, 0);
            assert_eq!(calls(EXTRA_BRIEF), 0);
        }
        Third::Pending if batches == 0 => {
            assert_eq!(other.state_at(now_ms()), ReceiptState::Queued);
            assert_eq!(child.state, ChildWorkState::Queued);
            assert_eq!(calls(EXTRA_BRIEF), 0);
        }
        Third::Pending => {
            assert_eq!(other.state_at(now_ms()), ReceiptState::Running);
            assert_eq!(child.state, ChildWorkState::Running);
            assert_eq!(other.attempts, 1);
            assert_eq!(calls(EXTRA_BRIEF), 1);
            assert!(other.submission_id.is_some());
            assert_eq!(child.delivered_artifact_ids.len(), 0);
        }
        Third::Delivered => {
            let result = state
                .question_results
                .iter()
                .find(|q| q.worker_id == worker_id)
                .unwrap();
            assert_eq!(result.body, EXTRA_BODY);
            assert_eq!(result.missing_items.len(), 0);
            check_commit(handle, result, &[EXTRA], &[]);
            assert_eq!(calls(EXTRA_BRIEF), 3);
            assert_eq!(child.state, ChildWorkState::Delivered);
            assert_eq!(child.missing_items.len(), 0);
        }
        Third::Omitted | Third::RequiredByFirst => {
            panic!("expected a separate dispatch")
        }
    }
}

fn reopen(
    handle: AgentHandle,
    path: &Path,
    server: &RouterMockServer,
    router: &str,
) -> AgentHandle {
    let before = assistants(&handle);
    drop(handle);
    let fresh = AgentHandle::with_config(path.into(), server.config());
    fresh.select_session(router).unwrap();
    assert_eq!(assistants(&fresh), before);
    fresh
}

fn wait_for_inbox(handle: &AgentHandle, router: &str) {
    wait_until(
        WAIT,
        || {
            !handle.inner.is_session_busy_or_active(router)
                && lock(&handle.inner.state.router_inboxes)
                    .get(router)
                    .is_some_and(|inbox| {
                        inbox.events.is_empty()
                            && inbox.in_flight.is_empty()
                            && !inbox.announcement_in_flight
                            && !inbox.flush_scheduled
                    })
        },
        "router inbox settled",
    );
}

// Process-local events are lost on reopen. Repost the exact durable result identities.
fn redeliver(handle: &AgentHandle, router: &str) {
    let engine = lock(&handle.inner.engine).clone().unwrap();
    for result in engine.session(router).unwrap().question_results {
        push_worker_work_event(
            &handle.inner.state,
            router,
            WorkEvent {
                worker_id: result.worker_id,
                submission_id: result.submission_id,
                origin_message_id: result.origin_message_id,
                contract_revision: Some(result.contract_revision),
                result_key: Some(result.result_key),
                kind: WorkEventKind::Completed,
                observed_at_ms: now_ms(),
            },
            Some(&engine),
        );
    }
    schedule_router_inbox_flush(&handle.inner, router);
    wait_for_inbox(handle, router);
}

fn joint(third: Third) {
    let tmp = tempfile::tempdir().unwrap();
    let gate = PromptGate::new();
    let server = reports(&gate, third);
    let handle = AgentHandle::with_config(tmp.path().into(), server.config());
    let router = handle.create_router_session().unwrap();
    handle.select_session(&router).unwrap();
    handle.submit_router_message(&router, 301, REQUEST).unwrap();
    settle(&handle);
    let queued = handle.pending_acceptances();
    assert_eq!(queued.len(), 1 + usize::from(third.separate()));
    assert_eq!(queued[0].text, PAIR_BRIEF);
    if third == Third::Cancelled {
        let work = queued[1].target_session_id.as_deref().unwrap();
        let cancelled = handle.cancel_work(&router, work).unwrap();
        assert_eq!(
            cancelled.cancelled_receipt_ids.as_slice(),
            std::slice::from_ref(&queued[1].id)
        );
    }
    // Caller-driven claims let the direct result reach chat before any announcement.
    for item in queued
        .iter()
        .take(1 + usize::from(third == Third::Delivered))
    {
        claim(&handle, &router, &item.id);
    }
    check_reports(&handle, &server, &router, third, 0);
    let handle = reopen(handle, tmp.path(), &server, &router);
    check_reports(&handle, &server, &router, third, 0);
    if third == Third::RequiredByFirst {
        return;
    }
    handle.set_autonomous_drain(true);
    if third == Third::Pending {
        gate.wait_for_key(EXTRA_BRIEF, WAIT);
    }
    redeliver(&handle, &router);
    let batches =
        usize::from(matches!(third, Third::Delivered | Third::Pending));
    check_reports(&handle, &server, &router, third, batches);
    let (finished, count) = if third == Third::Pending {
        let first = server
            .recorded()
            .into_iter()
            .find(|r| r.last_user.starts_with("[WorkEventBatch]"))
            .unwrap()
            .last_user;
        assert!(
            first.contains("active_running=1") && first.contains(PAIR_BODY)
        );
        assert!(!first.contains(EXTRA_BODY));
        gate.release(EXTRA_BRIEF);
        wait_until(
            WAIT,
            || {
                server.recorded().iter().any(|r| {
                    r.last_user.starts_with("[WorkEventBatch]")
                        && r.last_user.contains(EXTRA_BODY)
                })
            },
            "supplement announced",
        );
        settle(&handle);
        wait_for_inbox(&handle, &router);
        (Third::Delivered, 2)
    } else {
        (third, batches)
    };
    check_reports(&handle, &server, &router, finished, count);
    let handle = reopen(handle, tmp.path(), &server, &router);
    handle.set_autonomous_drain(true);
    schedule_router_inbox_flush(&handle.inner, &router);
    wait_for_inbox(&handle, &router);
    settle(&handle);
    check_reports(&handle, &server, &router, finished, count);
    assert_eq!(handle.pending_acceptances().len(), 0);
}

#[test]
fn sc03c_two_deliveries_do_not_prove_the_omitted_third() {
    joint(Third::Omitted);
}

#[test]
fn sc03c_pending_third_keeps_one_owner_across_replay() {
    joint(Third::Pending);
}

#[test]
fn sc03c_delivered_third_is_present_after_replay() {
    joint(Third::Delivered);
}

#[test]
fn sc03c_cancelled_third_is_not_dispatched_again() {
    joint(Third::Cancelled);
}

#[test]
fn sc03c_formally_required_third_remains_missing() {
    joint(Third::RequiredByFirst);
}

fn answer(request: &'static str, reply: &'static str, gaps: &[&str]) -> String {
    let tmp = tempfile::tempdir().unwrap();
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if !is_router_req(req) {
                return MockReply::Text(reply.into());
            }
            if req.last_user == request && req.last_tool_result.is_none() {
                return dispatch("prepare written answer", &[]);
            }
            MockReply::Text("已收到请求。".into())
        }),
    );
    let handle = AgentHandle::with_config(tmp.path().into(), server.config());
    let router = handle.create_router_session().unwrap();
    handle.select_session(&router).unwrap();
    handle.submit_router_message(&router, 302, request).unwrap();
    settle(&handle);
    let receipt = handle.pending_acceptances().pop().unwrap();
    claim(&handle, &router, &receipt.id);
    let check = |h: &AgentHandle| {
        let current = session(h, &router);
        assert_eq!(current.question_results.len(), 1);
        let result = &current.question_results[0];
        check_commit(h, result, &[], &[]);
        assert_eq!(result.body, reply);
        assert_eq!(result.missing_items, gaps);
        let children = h.child_works(&router);
        assert_eq!(children.len(), 1);
        let child = &children[0];
        assert_eq!(child.work_id, result.worker_id);
        assert!(!child.verified_passed);
        assert_eq!(child.missing_items, gaps);
        assert_eq!(
            child.state,
            if gaps.is_empty() {
                ChildWorkState::Completed
            } else {
                ChildWorkState::Partial
            }
        );
        assert!(assistants(h).iter().any(|line| line.contains(reply)));
        result.body.clone()
    };
    let body = check(&handle);
    let handle = reopen(handle, tmp.path(), &server, &router);
    assert_eq!(check(&handle), body);
    assert!(
        handle
            .artifact_store()
            .unwrap()
            .committed_ids()
            .unwrap()
            .is_empty()
    );
    body
}

#[test]
fn sc03c_arithmetic_check_distinguishes_sum_and_product_without_host_verdict() {
    const ASK: &str = "华东 7、华南 10，按加法计算合计并列出区域汇总。";
    let expected = [7, 10].into_iter().sum::<i32>();
    let correct = answer(ASK, "合计 17，华东 7，华南 10。", &[]);
    let product = answer(ASK, "合计 70，华东 7，华南 10。", &[]);
    let total = |body: &str| {
        body.strip_prefix("合计 ")
            .unwrap()
            .split_once('，')
            .unwrap()
            .0
            .parse::<i32>()
            .unwrap()
    };
    assert_eq!(total(&correct), expected);
    assert_eq!(total(&product), 7 * 10);
    assert_ne!(total(&product), expected);
}

#[test]
fn sc03c_correct_sum_without_declared_breakdown_stays_partial() {
    let _ = answer(
        "华东 7、华南 10，按加法计算合计并列出区域汇总。",
        "合计 17。\n缺项：区域汇总",
        &["区域汇总"],
    );
}

#[test]
fn sc03c_non_arithmetic_answer_needs_independent_evidence() {
    const ASK: &str = "按字母顺序列出松树、冷杉的英文名 pine 和 fir。";
    let listed = answer(ASK, "pine, fir", &[]);
    let mut ordered = ["pine", "fir"];
    ordered.sort_unstable();
    assert_ne!(listed, ordered.join(", "));
    assert_eq!(answer(ASK, "fir, pine", &[]), ordered.join(", "));
}

fn reports_with_data_gap(missing_file: bool) {
    use crate::handle::{ChatHistoryDirection, ChatHistoryWindowRequest};
    const GAP: &str = "区域汇总";
    const BODY: &str = "两份区域报表已发布。\n缺项：区域汇总";
    let request = if missing_file {
        "请发布 east.csv、south.csv 和 detail.csv，另列区域汇总。"
    } else {
        "请发布 east.csv 和 south.csv，另列区域汇总。"
    };
    let files: &[&str] = if missing_file { &[EXTRA] } else { &[] };
    let mut expected = vec![GAP];
    expected.extend_from_slice(files);
    expected.sort_unstable();
    let tmp = tempfile::tempdir().unwrap();
    let step = AtomicUsize::new(0);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user == request && req.last_tool_result.is_none() {
                    let required = [PAIR[0], PAIR[1], EXTRA];
                    return dispatch(
                        PAIR_BRIEF,
                        if missing_file { &required } else { &PAIR },
                    );
                }
                return MockReply::Text("已收到请求。".into());
            }
            publish(req, &PAIR, step.fetch_add(1, Ordering::SeqCst), BODY)
        }),
    );
    let handle = AgentHandle::with_config(tmp.path().into(), server.config());
    let router = handle.create_router_session().unwrap();
    handle.select_session(&router).unwrap();
    handle.set_autonomous_drain(!missing_file);
    handle.submit_router_message(&router, 303, request).unwrap();
    if missing_file {
        // Observe the direct result before the separate goal-recovery path takes over.
        settle(&handle);
        let receipt = handle.pending_acceptances().pop().unwrap();
        claim(&handle, &router, &receipt.id);
    } else {
        wait_until(
            WAIT,
            || !session(&handle, &router).question_results.is_empty(),
            "regional reports committed",
        );
        settle(&handle);
        schedule_router_inbox_flush(&handle.inner, &router);
        wait_for_inbox(&handle, &router);
    }

    let inspect = |h: &AgentHandle| {
        let state = session(h, &router);
        assert_eq!(state.dispatch_requests.len(), 1);
        assert_eq!(state.question_results.len(), 1);
        let result = &state.question_results[0];
        check_commit(h, result, &PAIR, files);
        assert_eq!(result.body, BODY);
        assert!(result.summary_body.is_none());
        let mut reported = result.missing_items.clone();
        reported.sort_unstable();
        assert_eq!(reported, expected);
        let lines = assistants(h);
        assert_eq!(
            lines.iter().filter(|line| line.contains(GAP)).count(),
            1,
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains(PAIR_BODY)
                && line.contains("缺项：区域汇总")
                && line.contains(EXTRA) == missing_file),
            "{lines:?}"
        );
        let children = h.child_works(&router);
        assert_eq!(children.len(), 1);
        let child = &children[0];
        assert_eq!(child.work_id, result.worker_id);
        assert_eq!(child.delivered_artifact_ids, result.artifact_ids);
        assert!(!child.verified_passed);
        assert_eq!(
            child.state,
            if missing_file {
                ChildWorkState::Partial
            } else {
                ChildWorkState::Delivered
            }
        );

        let board = h.session_board_snapshot_inputs(&router, &[]);
        let inspector = h.session_inspector_snapshot(&router, true);
        let worker = h.session_inspector_snapshot(&child.work_id, false);
        // WorkStatus describes the file contract. The child also carries the report's data gap.
        for status in [
            &board.session_contracts[&child.work_id],
            worker.work_status.as_ref().unwrap(),
        ] {
            assert_eq!(status.submission_id, result.submission_id);
            assert_eq!(
                status.contract_revision,
                Some(result.contract_revision)
            );
            assert_eq!(status.delivered_artifact_ids, result.artifact_ids);
            assert_eq!(status.missing_items, files);
        }
        assert_eq!(board.sessions.len(), 1);
        let row = &board.sessions[0];
        for works in [&row.child_works, &inspector.sibling_works] {
            assert_eq!(works.len(), 1);
            let work = &works[0];
            assert_eq!(work.work_id, child.work_id);
            assert_eq!(work.state, child.state);
            assert_eq!(work.contract_revision, Some(result.contract_revision));
            assert_eq!(work.delivered_artifact_ids, result.artifact_ids);
            assert!(!work.verified_passed);
            let mut gaps = work.missing_items.clone();
            gaps.sort_unstable();
            assert_eq!(gaps, expected);
        }
        let full = h.chat_history();
        let window = h.chat_history_window(&ChatHistoryWindowRequest {
            session_id: router.clone(),
            view_instance: 1,
            request_seq: 1,
            direction: ChatHistoryDirection::Latest,
            max_turns: 1,
            max_bytes: 4096,
            known_revision: None,
            known_summary_revision: None,
        });
        for history in [&full, &window.history] {
            assert!(
                history.question_statuses.is_empty(),
                "{:?}",
                history.question_statuses
            );
        }
        for rows in [
            &full.rows,
            &window.history.rows,
            &row.lines,
            &inspector.lines,
        ] {
            let mut replies = rows.iter().filter_map(|line| match line {
                ChatLine::Assistant { text, .. }
                    if text.contains(PAIR_BODY) =>
                {
                    Some(text)
                }
                _ => None,
            });
            let text = replies.next().unwrap();
            assert_eq!(text.matches("缺项：区域汇总").count(), 1, "{text}");
            assert_eq!(text.contains(EXTRA), missing_file, "{text}");
            assert!(replies.next().is_none());
        }

        let mut missing = child.missing_items.clone();
        missing.sort_unstable();
        missing
    };
    let live = inspect(&handle);
    let handle = reopen(handle, tmp.path(), &server, &router);
    if !missing_file {
        handle.set_autonomous_drain(true);
        redeliver(&handle, &router);
        settle(&handle);
    }
    let cold = inspect(&handle);
    let requests = server.recorded();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.last_user == PAIR_BRIEF)
            .count(),
        5
    );
    assert_eq!(
        requests.iter().filter(|r| r.last_user == request).count(),
        2
    );
    assert!(
        !requests
            .iter()
            .any(|r| r.last_user.starts_with("[GoalContinuation]")
                || r.last_user.starts_with("[WorkEventBatch]"))
    );
    assert_eq!(AcceptanceQueue::new(tmp.path()).all().unwrap().len(), 1);
    assert_eq!(live, cold);
    assert_eq!(live, expected);
}

#[test]
fn sc03c_delivered_pair_keeps_data_gap_without_redispatch() {
    reports_with_data_gap(false);
}

#[test]
fn sc03c_missing_file_and_data_gap_stay_distinct() {
    reports_with_data_gap(true);
}
